use std::{
    collections::hash_map::RandomState,
    hash::{BuildHasher, Hash, Hasher},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use crate::library::replaygain::ReplayGainSettings;

use super::{
    eq::EqConfig, DsdMode, OutputPreference, Playback, PlaybackSnapshot
};

#[derive(Clone)]
pub struct QueueTrack {
    pub path: PathBuf,
    pub title: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RepeatMode {
    #[default]
    Off,
    All,
    One,
}

#[derive(Clone)]
pub(super) enum QueueOrder {
    Sequential(RepeatMode),
    Shuffle(Arc<[usize]>),
}

impl Default for QueueOrder {
    fn default() -> Self {
        Self::Sequential(RepeatMode::Off)
    }
}

impl QueueOrder {
    fn shuffled(len: usize, selected: Option<usize>) -> Self {
        let mut order: Vec<_> = (0..len).collect();
        let start = usize::from(selected.is_some());
        if let Some(selected) = selected {
            order.swap(0, selected);
        }
        let random = RandomState::new();
        for index in (start + 1..len).rev() {
            let mut hasher = random.build_hasher();
            index.hash(&mut hasher);
            order.swap(
                index,
                start + (hasher.finish() % (index - start + 1) as u64) as usize,
            );
        }
        Self::Shuffle(order.into())
    }

    fn step(&self, index: usize, offset: isize, len: usize) -> Option<usize> {
        match self {
            Self::Sequential(_) => index.checked_add_signed(offset).filter(|next| *next < len),
            Self::Shuffle(order) => {
                let position = order.iter().position(|track| *track == index)?;
                order.get(position.checked_add_signed(offset)?).copied()
            }
        }
    }

    pub(super) fn next(&self, index: usize, len: usize) -> Option<usize> {
        match self {
            Self::Sequential(repeat) => repeat.next(index, len),
            Self::Shuffle(_) => self.step(index, 1, len),
        }
    }
}

pub struct Player {
    queue: Arc<[QueueTrack]>,
    selected: Option<usize>,
    worker: Option<Playback>,
    last: PlaybackSnapshot,
    pending: Option<u64>,
    paused: bool,
    pausing: bool,
    reopen: bool,
    order: QueueOrder,
    generation: u64,
    /// 每次选定曲目（select）自增：GUI 统计页以此识别「新一轨开始播放」。
    tracks_started: u64,
    edited_track: Option<usize>,
    replaygain: ReplayGainSettings,
    dsd_mode: DsdMode,
    /// 多声道源在设备不支持时按 ATSC Lo/Ro 自动下混（默认开）。
    downmix: bool,
    /// 无缝衔接开关（SP-ENG-08）；fade>0 时引擎强制走重协商路径（与 fade 互斥）。
    gapless: bool,
    /// 淡入淡出时长毫秒（0=禁用）。
    fade_ms: u32,
    /// 参数 EQ 配置（实时更新，不重建流）。
    eq: EqConfig,
    /// 原地 seek 未落地期间保持显示的目标帧：(期望 seek_applied 序号, 目标帧)。
    /// seek 请求发出后 worker 快照的 position 仍停在旧值，直接覆盖会让进度条
    /// 先跳回旧位置再跳回目标（闪烁）；落地后（序号达标）恢复快照位置。
    seek_hold: Option<(u64, u64)>,
}

impl Default for Player {
    fn default() -> Self {
        Self {
            queue: Arc::new([]),
            selected: None,
            worker: None,
            last: PlaybackSnapshot::default(),
            pending: None,
            paused: false,
            pausing: false,
            reopen: false,
            order: QueueOrder::default(),
            generation: 0,
            tracks_started: 0,
            edited_track: None,
            replaygain: ReplayGainSettings::default(),
            dsd_mode: DsdMode::default(),
            downmix: true,
            gapless: true,
            fade_ms: 0,
            eq: EqConfig::default(),
            seek_hold: None,
        }
    }
}

impl Player {
    pub fn play(&mut self, queue: Arc<[QueueTrack]>, index: usize) {
        if index < queue.len() {
            self.queue = queue;
            self.selected = Some(index);
            self.refresh_shuffle();
            self.restart(0);
        }
    }

    pub fn current(&self) -> Option<&QueueTrack> {
        self.selected.and_then(|index| self.queue.get(index))
    }

    pub fn queue(&self) -> &[QueueTrack] {
        &self.queue
    }

    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    /// 当前实际播放顺序（乱序时返回洗牌后的索引序列）。
    pub fn play_order(&self) -> Vec<usize> {
        match &self.order {
            QueueOrder::Sequential(_) => (0..self.queue.len()).collect(),
            QueueOrder::Shuffle(order) => order.to_vec(),
        }
    }

    pub fn select(&mut self, index: usize) {
        if index < self.queue.len() {
            self.selected = Some(index);
            self.tracks_started = self.tracks_started.wrapping_add(1);
            self.restart(0);
        }
    }

    pub fn enqueue(&mut self, track: QueueTrack) {
        self.edit_queue(|queue, _| queue.push(track));
    }

    pub fn enqueue_next(&mut self, track: QueueTrack) {
        self.edit_queue(|queue, selected| {
            let index = selected.map_or(queue.len(), |index| (index + 1).min(queue.len()));
            queue.insert(index, track);
        });
    }

    pub fn remove(&mut self, index: usize) {
        if index >= self.queue.len() {
            return;
        }
        self.edit_queue(|queue, selected| {
            queue.remove(index);
            if let Some(current) = *selected {
                *selected = match current.cmp(&index) {
                    std::cmp::Ordering::Less => Some(current),
                    std::cmp::Ordering::Greater => Some(current - 1),
                    std::cmp::Ordering::Equal => None,
                };
            }
        });
    }

    pub fn move_track(&mut self, from: usize, to: usize) {
        if from == to || from >= self.queue.len() || to >= self.queue.len() {
            return;
        }
        self.edit_queue(|queue, selected| {
            let track = queue.remove(from);
            queue.insert(to, track);
            *selected = selected.map(|index| {
                if index == from {
                    to
                } else if from < index && index <= to {
                    index - 1
                } else if to <= index && index < from {
                    index + 1
                } else {
                    index
                }
            });
        });
    }

    pub fn shuffle_enabled(&self) -> bool {
        matches!(self.order, QueueOrder::Shuffle(_))
    }

    pub fn toggle_shuffle(&mut self) {
        self.order = if self.shuffle_enabled() {
            QueueOrder::default()
        } else {
            QueueOrder::shuffled(self.queue.len(), self.selected)
        };
        self.reopen_output();
    }

    fn refresh_shuffle(&mut self) {
        if self.shuffle_enabled() {
            self.order = QueueOrder::shuffled(self.queue.len(), self.selected);
        }
    }

    pub fn restore_mode(&mut self, shuffle: bool, repeat: RepeatMode) {
        self.order = if shuffle {
            QueueOrder::shuffled(self.queue.len(), self.selected)
        } else {
            QueueOrder::Sequential(repeat)
        };
    }

    pub fn repeat(&self) -> RepeatMode {
        match self.order {
            QueueOrder::Sequential(repeat) => repeat,
            QueueOrder::Shuffle(_) => RepeatMode::Off,
        }
    }

    pub fn cycle_repeat(&mut self) {
        self.order = QueueOrder::Sequential(match self.repeat() {
            RepeatMode::Off => RepeatMode::All,
            RepeatMode::All => RepeatMode::One,
            RepeatMode::One => RepeatMode::Off,
        });
        self.reopen_output();
    }

    fn edit_queue(&mut self, edit: impl FnOnce(&mut Vec<QueueTrack>, &mut Option<usize>)) {
        let mut queue = self.queue.to_vec();
        let previous = self.selected;
        let was_selected = self.selected.is_some();
        let position = self.last.position;
        edit(&mut queue, &mut self.selected);
        self.queue = queue.into();
        self.refresh_shuffle();
        if was_selected && self.selected.is_none() {
            self.pause();
            self.last = PlaybackSnapshot::default();
            self.paused = false;
        } else if self.worker.is_some() && !self.pausing {
            self.restart(position);
            self.edited_track = previous;
        }
    }

    pub fn can_step(&self, offset: isize) -> bool {
        offset != 0 && self.selected.is_some() && !self.queue.is_empty()
    }

    pub fn step(&mut self, offset: isize) {
        if let Some(index) = self.cyclic_step_index(offset) {
            self.selected = Some(index);
            self.restart(0);
        }
    }

    /// 手动上一曲/下一曲：按队列循环，首曲的上一曲回到末曲，末曲的下一曲回到首曲。
    fn cyclic_step_index(&self, offset: isize) -> Option<usize> {
        let selected = self.selected?;
        let len = self.queue.len();
        if len == 0 {
            return None;
        }
        match &self.order {
            QueueOrder::Sequential(_) => {
                Some((selected as isize + offset).rem_euclid(len as isize) as usize)
            }
            QueueOrder::Shuffle(order) => {
                let position = order.iter().position(|index| *index == selected)?;
                let next = (position as isize + offset)
                    .rem_euclid(order.len() as isize) as usize;
                order.get(next).copied()
            }
        }
    }

    fn step_index(&self, offset: isize) -> Option<usize> {
        self.order.step(self.selected?, offset, self.queue.len())
    }

    pub fn pause(&mut self) {
        self.reopen = false;
        self.edited_track = None;
        if let Some(worker) = &self.worker {
            worker.stop();
            self.pausing = true;
        }
        self.pending = None;
        self.seek_hold = None;
    }

    pub fn resume(&mut self) {
        if self.paused {
            self.restart(self.last.position);
        } else if !self.busy() && self.current().is_some() {
            self.restart(0);
        }
    }

    pub fn stop(&mut self) {
        self.pause();
        self.queue = Arc::default();
        self.selected = None;
        self.refresh_shuffle();
        self.paused = false;
        self.pausing = false;
        self.pending = None;
        self.seek_hold = None;
        self.last = PlaybackSnapshot::default();
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn seek(&mut self, frame: u64) {
        let frame = self
            .last
            .duration
            .map_or(frame, |duration| frame.min(duration));
        if self.paused {
            self.last.position = frame;
        } else if self.worker.is_some() {
            if self.pending.is_none()
                && self
                    .worker
                    .as_ref()
                    .is_some_and(|worker| worker.seek_to(frame))
            {
                self.last.position = frame;
                self.generation = self.generation.wrapping_add(1);
                self.last.generation = self.generation;
                self.seek_hold = Some((
                    self.worker.as_ref().unwrap().seek_applied() + 1,
                    frame,
                ));
            } else {
                self.restart(frame);
            }
        } else if self.selected.is_some() {
            self.last.position = frame;
            self.pending = Some(frame);
            self.paused = false;
            self.pausing = false;
            self.reopen = false;
            self.generation = self.generation.wrapping_add(1);
        }
    }

    pub fn busy(&self) -> bool {
        self.worker.is_some() || self.pending.is_some()
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    pub fn snapshot(&self) -> &PlaybackSnapshot {
        &self.last
    }

    pub fn reopen_output(&mut self) {
        if self.worker.is_some() && !self.pausing && self.pending.is_none() {
            self.pause();
            self.reopen = true;
        }
    }

    fn restart(&mut self, frame: u64) {
        self.pause();
        self.pausing = false;
        self.paused = false;
        self.pending = Some(frame);
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn set_replaygain(&mut self, settings: ReplayGainSettings) {
        self.replaygain = settings;
        if let Some(worker) = &self.worker {
            worker.set_replaygain(settings);
        }
    }

    pub fn set_dsd_mode(&mut self, mode: DsdMode) {
        self.dsd_mode = mode;
    }

    pub fn set_downmix(&mut self, enabled: bool) {
        self.downmix = enabled;
        if let Some(worker) = &self.worker {
            worker.set_downmix(enabled);
        }
    }

    /// 无缝衔接开关；fade>0 时引擎强制不无缝衔接（与淡入淡出互斥）。
    pub fn set_gapless(&mut self, enabled: bool) {
        self.gapless = enabled;
        if let Some(worker) = &self.worker {
            worker.set_gapless(enabled);
        }
    }

    pub fn set_fade_ms(&mut self, ms: u32) {
        self.fade_ms = ms;
        if let Some(worker) = &self.worker {
            worker.set_fade_ms(ms);
        }
    }

    /// 参数 EQ 配置；worker 在场时实时下发（含交叉淡变）。
    pub fn set_eq(&mut self, config: EqConfig) {
        self.eq = config.clone();
        if let Some(worker) = &self.worker {
            worker.set_eq(config);
        }
    }

    /// 当前 EQ 配置（worker 不在场时也保留，供下次启动携带）。
    pub fn eq(&self) -> &EqConfig {
        &self.eq
    }

    pub fn update(&mut self, endpoint: &str, shared: bool, volume: u8) {
        self.update_output(endpoint, shared.into(), volume);
    }

    pub fn update_output(&mut self, endpoint: &str, preference: OutputPreference, volume: u8) {
        if let Some(worker) = &self.worker {
            worker.set_volume(volume);
            let mut snapshot = worker.snapshot();
            snapshot.generation = self.generation;
            snapshot.tracks_started = self.tracks_started;
            if let Some((seq, frame)) = self.seek_hold {
                if snapshot.seek_applied >= seq {
                    // seek 已落地：恢复快照位置（decoder 实际落点可能与请求帧略有差异）。
                    self.seek_hold = None;
                } else {
                    // 未落地：保持显示目标帧，避免进度条先跳回旧位置。
                    snapshot.position = frame;
                }
            }
            if self.selected.is_some() && self.pending.is_none() {
                self.selected = Some(snapshot.track_index);
                self.last = snapshot.clone();
            }
            if !snapshot.finished {
                return;
            }
            if let Some(edited) = self.edited_track.take().filter(|_| self.selected.is_some()) {
                if snapshot.track_index == edited && snapshot.error.is_none() {
                    self.pending = Some(snapshot.position);
                }
            }
            self.worker = None;
            self.seek_hold = None;
            self.paused = self.selected.is_some()
                && (self.pausing || (snapshot.error.is_some() && !snapshot.decode_error));
            self.pausing = false;
            if std::mem::take(&mut self.reopen) {
                self.resume();
            } else if self.pending.is_none() && !self.paused && self.selected.is_some() {
                let next = if snapshot.decode_error {
                    self.step_index(1)
                } else {
                    self.order.next(snapshot.track_index, self.queue.len())
                };
                if let Some(next) = next {
                    self.select(next);
                }
            }
        }
        if let (Some(frame), Some(index)) = (self.pending.take(), self.selected) {
            self.last = PlaybackSnapshot {
                position: frame,
                generation: self.generation,
                tracks_started: self.tracks_started,
                track_index: index,
                ..Default::default()
            };
            match Playback::start_queue(
                self.queue.clone(),
                index,
                endpoint.to_owned(),
                preference,
                frame,
                volume,
                self.order.clone(),
                self.replaygain,
                self.dsd_mode,
                self.downmix,
                self.gapless,
                self.fade_ms,
            ) {
                Ok(worker) => self.worker = Some(worker),
                Err(error) => {
                    self.last.error = Some(error.to_string());
                    self.paused = true;
                }
            }
        }
    }
}

impl RepeatMode {
    pub(super) fn next(self, index: usize, len: usize) -> Option<usize> {
        match self {
            Self::One => Some(index),
            Self::All => Some((index + 1) % len),
            Self::Off => (index + 1 < len).then_some(index + 1),
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        if let Some(worker) = &self.worker {
            worker.shutdown(Duration::from_millis(750));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(title: &str) -> QueueTrack {
        QueueTrack {
            path: title.into(),
            title: title.into(),
        }
    }

    #[test]
    fn queue_edits_preserve_selected_identity() {
        let mut player = Player::default();
        player.play([track("一"), track("二"), track("三")].into(), 1);
        player.enqueue(track("四"));
        player.move_track(0, 2);
        assert_eq!(player.selected(), Some(0));
        player.move_track(0, 3);
        assert_eq!(player.current().unwrap().title, "二");
        player.remove(0);
        assert_eq!(player.selected(), Some(2));
        assert_eq!(player.current().unwrap().title, "二");
        player.remove(2);
        assert!(player.selected().is_none());
        assert!(!player.busy());
    }

    #[test]
    fn play_next_inserts_after_current_track() {
        let mut player = Player::default();
        player.play([track("一"), track("二")].into(), 0);
        player.enqueue_next(track("插"));
        assert_eq!(
            player
                .queue()
                .iter()
                .map(|track| track.title.as_str())
                .collect::<Vec<_>>(),
            ["一", "插", "二"]
        );
    }

    #[test]
    fn repeat_policies_define_the_end_of_queue() {
        assert_eq!(RepeatMode::Off.next(2, 3), None);
        assert_eq!(RepeatMode::All.next(2, 3), Some(0));
        assert_eq!(RepeatMode::One.next(2, 3), Some(2));
    }

    #[test]
    fn shuffle_is_reversible_and_excludes_repeat() {
        let mut player = Player::default();
        player.play(
            [track("一"), track("二"), track("三"), track("四")].into(),
            1,
        );
        player.cycle_repeat();
        assert_eq!(player.repeat(), RepeatMode::All);

        player.toggle_shuffle();
        assert!(player.shuffle_enabled());
        assert_eq!(player.repeat(), RepeatMode::Off);
        let mut played = vec![1];
        while let Some(next) = player.step_index(1) {
            assert!(!played.contains(&next));
            played.push(next);
            player.step(1);
        }
        assert_eq!(played.len(), 4);
        assert_eq!(player.step_index(-1), Some(played[2]));

        player.toggle_shuffle();
        assert!(!player.shuffle_enabled());
        assert_eq!(
            player
                .queue()
                .iter()
                .map(|track| track.title.as_str())
                .collect::<Vec<_>>(),
            ["一", "二", "三", "四"]
        );
        player.toggle_shuffle();
        player.cycle_repeat();
        assert!(!player.shuffle_enabled());
        assert_eq!(player.repeat(), RepeatMode::All);
    }
}
