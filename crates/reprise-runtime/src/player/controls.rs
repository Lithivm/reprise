use std::{path::PathBuf, sync::Arc, time::Duration};

use super::{Playback, PlaybackSnapshot};

#[derive(Clone)]
pub struct QueueTrack {
    pub path: PathBuf,
    pub title: String,
}

#[derive(Default)]
pub struct Player {
    queue: Arc<[QueueTrack]>,
    selected: Option<usize>,
    worker: Option<Playback>,
    last: PlaybackSnapshot,
    pending: Option<u64>,
    paused: bool,
    pausing: bool,
    reopen: bool,
}

impl Player {
    pub fn play(&mut self, queue: Arc<[QueueTrack]>, index: usize) {
        if index < queue.len() {
            self.queue = queue;
            self.selected = Some(index);
            self.restart(0);
        }
    }

    pub fn current(&self) -> Option<&QueueTrack> {
        self.selected.and_then(|index| self.queue.get(index))
    }

    pub fn can_step(&self, offset: isize) -> bool {
        self.step_index(offset).is_some()
    }

    pub fn step(&mut self, offset: isize) {
        if let Some(index) = self.step_index(offset) {
            self.selected = Some(index);
            self.restart(0);
        }
    }

    fn step_index(&self, offset: isize) -> Option<usize> {
        self.selected?
            .checked_add_signed(offset)
            .filter(|index| *index < self.queue.len())
    }

    pub fn pause(&mut self) {
        self.reopen = false;
        if let Some(worker) = &self.worker {
            worker.stop();
            self.pausing = true;
            self.pending = None;
        }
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
        self.paused = false;
        self.pausing = false;
        self.pending = None;
        self.last = PlaybackSnapshot::default();
    }

    pub fn seek(&mut self, frame: u64) {
        let frame = self
            .last
            .duration
            .map_or(frame, |duration| frame.min(duration));
        if self.paused {
            self.last.position = frame;
        } else if self.worker.is_some() {
            self.restart(frame);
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
    }

    pub fn update(&mut self, endpoint: &str, shared: bool, volume: u8) {
        if let Some(worker) = &self.worker {
            worker.set_volume(volume);
            let snapshot = worker.snapshot();
            if self.selected.is_some() {
                self.last = snapshot.clone();
            }
            if !snapshot.finished {
                return;
            }
            self.worker = None;
            self.paused = self.selected.is_some() && (self.pausing || snapshot.error.is_some());
            self.pausing = false;
            if std::mem::take(&mut self.reopen) {
                self.resume();
            } else if self.pending.is_none() && !self.paused {
                self.step(1);
            }
        }
        if let Some((frame, path)) = self
            .pending
            .take()
            .and_then(|frame| self.current().map(|track| (frame, track.path.clone())))
        {
            self.last = PlaybackSnapshot {
                position: frame,
                ..Default::default()
            };
            match Playback::start(path, endpoint.to_owned(), shared, frame, volume) {
                Ok(worker) => self.worker = Some(worker),
                Err(error) => {
                    self.last.error = Some(error.to_string());
                    self.paused = true;
                }
            }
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
