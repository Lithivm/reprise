use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    time::Instant,
};

use gpui::prelude::FluentBuilder;
use gpui::*;
use reprise_runtime::bg_isolation::{IsolationParams, render_isolation};
use reprise_runtime::cover_visual::{
    CoverPalette, CoverVisual, CoverVisualCache, CacheLookup, PALETTE_TRANSITION_MS, mix_palette,
};
use reprise_runtime::lyrics::Lyrics;
use reprise_runtime::player::{
    ASIO_AVAILABLE, DsdMode, Endpoint, OutputError, OutputPath, OutputPreference, PlaybackSnapshot,
    Player, QueueTrack, RepeatMode, SampleKind, asio_endpoint_driver, is_asio_endpoint,
    list_endpoints, open_asio_control_panel,
};

use crate::{RepriseApp, settings::CONFIG_PATH, widgets};

type Endpoints = Result<(Vec<Endpoint>, Option<String>), OutputError>;

#[derive(Clone)]
pub struct PlayerTrackInfo {
    pub subtitle: String,
    pub cover: Option<Arc<Image>>,
    pub cover_path: Option<String>,
}

const FS_LINE_HEIGHT: f32 = 84.0;
/// 全屏版式基准高度：1080p 全屏取 1.0，更高分辨率（4K 高 DPI）等比放大，
/// 避免全屏歌词字体相对显示器显得过细过小。
const FS_BASE_HEIGHT: f32 = 1080.0;
/// 专辑封面最大逻辑尺寸（原 460 再放大 20%）。
const FS_COVER_MAX: f32 = 552.0;
const FS_BG_FADE_SECS: f32 = 0.9;

pub struct FullscreenCoverVisual {
    palette: CoverPalette,
    fields: [Arc<RenderImage>; 2],
}

impl FullscreenCoverVisual {
    fn from_path(key: &str) -> Option<Self> {
        let palette = CoverVisual::from_path(Path::new(key))?.palette;
        let params = IsolationParams::from_seed(fs_seed_from_key(key));
        let render_field = |time| {
            let mut pixels =
                render_isolation(256, 144, time, &palette.colors, &params, 0.0, false, true);
            for pixel in pixels.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
            let buffer = image::RgbaImage::from_raw(256, 144, pixels)?;
            Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
        };
        let fields = [render_field(0.0)?, render_field(4.0)?];
        Some(Self { palette, fields })
    }
}

#[derive(Default)]
struct Spring {
    value: f32,
    velocity: f32,
}

impl Spring {
    fn update(&mut self, dt: f32, target: f32) {
        if dt <= 0.0 {
            return;
        }
        let stiffness = 150.0_f32;
        let damping = 22.0_f32;
        let accel = (target - self.value) * stiffness - self.velocity * damping;
        self.velocity += accel * dt;
        self.value += self.velocity * dt;
    }
}

#[derive(Default)]
pub struct PlayerUi {
    player: Player,
    track_info: HashMap<PathBuf, PlayerTrackInfo>,
    pub(crate) endpoints: Vec<Endpoint>,
    pub(crate) scanning: Option<mpsc::Receiver<Endpoints>>,
    error: Option<String>,
    queue_open: bool,
    queue_scroll: ScrollHandle,
    queue_scroll_selected: Option<usize>,
    last_audible_volume: Option<u8>,
    volume_drag_start: Option<u8>,
    progress_drag: Option<f32>,
    /// seek 期间播放线程会重建输出，保留上次有效输出快照避免监控数据闪空。
    last_output: Option<OutputPath>,
    fullscreen: bool,
    /// 全屏侧栏（歌词/空态/队列）的显隐意图：None=跟随默认（有歌词展开、无歌词收起）。
    fs_side_want: Option<bool>,
    fs_opened: Option<Instant>,
    fs_track: Option<PathBuf>,
    fs_lyrics: Option<Lyrics>,
    fs_spring: Spring,
    fs_last_tick: Option<Instant>,
    fs_bg_key: Option<String>,
    fs_bg_pending: HashSet<String>,
    fs_bg_cache: CoverVisualCache<FullscreenCoverVisual>,
    fs_bg_current: Option<Arc<FullscreenCoverVisual>>,
    fs_bg_previous: Option<Arc<FullscreenCoverVisual>>,
    fs_bg_retired: Vec<Arc<FullscreenCoverVisual>>,
    fs_bg_palette: CoverPalette,
    fs_palette_from: CoverPalette,
    fs_palette_changed: Option<Instant>,
    fs_bg_changed: Option<Instant>,
    fs_anim_elapsed: f32,
    fs_anim_last: Option<Instant>,
    /// 全屏歌词时钟：在音频位置快照之间按帧外推并平滑追赶，
    /// 避免输出缓冲粒度（如 ASIO 大 block）导致逐词扫亮阶梯跳动。
    fs_smooth_ms: f64,
    fs_smooth_at: Option<Instant>,
    fs_smooth_gen: u64,
    fs_energy: f32,
    fs_energy_last: Option<Instant>,
    fs_progress_drag: Option<f32>,
    fs_seek_preview: Option<(u64, u64, u32, f32)>,
    fs_manual_scroll: Option<f32>,
    fs_manual_until: Option<Instant>,
    fs_active_line: Option<usize>,
    fs_active_since: Option<Instant>,
    fs_line_alphas: Vec<f32>,
    fs_line_focus: Vec<f32>,
    fs_rows_cache: Option<(Option<PathBuf>, usize, String, Vec<LyricVisualRow>)>,
    fs_pane_bounds: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    /// ASIO 控制面板后台线程结果（阻塞直到驱动面板关闭）。
    asio_panel: Option<mpsc::Receiver<Result<(), String>>>,
}

impl PlayerUi {
    /// 设置变更后实时下发 EQ（config 与当前一致时引擎不触发交叉淡变）。
    pub(crate) fn set_eq(&mut self, config: reprise_runtime::player::EqConfig) {
        self.player.set_eq(config);
    }
}

impl RepriseApp {
    pub fn enqueue_library_track(
        &mut self,
        track: QueueTrack,
        info: PlayerTrackInfo,
        cx: &mut Context<Self>,
    ) {
        self.player.track_info.insert(track.path.clone(), info);
        self.player.player.enqueue(track);
        self.player.queue_open = true;
        cx.notify();
    }

    pub fn play_next_library_track(
        &mut self,
        track: QueueTrack,
        info: PlayerTrackInfo,
        cx: &mut Context<Self>,
    ) {
        self.player.track_info.insert(track.path.clone(), info);
        self.player.player.enqueue_next(track);
        cx.notify();
    }

    pub fn play_library_track(
        &mut self,
        tracks: &[(QueueTrack, PlayerTrackInfo)],
        index: usize,
        cx: &mut Context<Self>,
    ) {
        self.player.track_info = tracks
            .iter()
            .map(|(track, info)| (track.path.clone(), info.clone()))
            .collect();
        let queue = tracks.iter().map(|(track, _)| track.clone()).collect();
        self.player.error = None;
        self.player.player.play(queue, index);
        cx.notify();
    }

    pub fn player_fullscreen_open(&self) -> bool {
        self.player.fullscreen
    }

    pub fn player_fullscreen_needs_frame(&self) -> bool {
        if !self.player.fullscreen {
            return false;
        }
        if self.player.player.busy() {
            return true;
        }
        if self.player.fs_energy > 0.002 {
            return true;
        }
        if self
            .player
            .fs_manual_until
            .is_some_and(|until| Instant::now() < until)
        {
            return true;
        }
        if self.player.fs_spring.velocity.abs() > 0.5 {
            return true;
        }
        if self
            .player
            .fs_bg_changed
            .is_some_and(|changed| changed.elapsed().as_secs_f32() < FS_BG_FADE_SECS + 0.05)
        {
            return true;
        }
        if self
            .player
            .fs_palette_changed
            .is_some_and(|changed| {
                changed.elapsed().as_secs_f32() * 1000.0 < PALETTE_TRANSITION_MS + 50.0
            })
        {
            return true;
        }
        if self
            .player
            .fs_active_since
            .is_some_and(|since| since.elapsed().as_secs_f32() < 0.3)
        {
            return true;
        }
        self.player
            .fs_opened
            .is_some_and(|opened| opened.elapsed().as_secs_f32() < 0.3)
    }

    fn adjust_lyrics_offset(&mut self, delta: i64, cx: &mut Context<Self>) {
        self.settings.lyrics_offset_ms =
            (self.settings.lyrics_offset_ms + delta).clamp(-5000, 5000);
        let _ = self.settings.save(Path::new(CONFIG_PATH));
        cx.notify();
    }

    fn open_fullscreen_player(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.player.fullscreen = true;
        self.player.fs_track = None;
        self.player.fs_manual_scroll = None;
        self.player.fs_manual_until = None;
        self.player.fs_active_line = None;
        self.player.fs_active_since = None;
        self.player.fs_opened = Some(Instant::now());
        self.player.fs_last_tick = Some(Instant::now());
        self.player.fs_anim_elapsed = 0.0;
        self.player.fs_anim_last = Some(Instant::now());
        self.player.fs_energy = 0.0;
        self.player.fs_energy_last = None;
        self.modal_focus.focus(window, cx);
        cx.notify();
    }

    fn close_fullscreen_player(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.player.fullscreen = false;
        self.player.fs_progress_drag = None;
        self.player.fs_seek_preview = None;
        self.player.fs_manual_scroll = None;
        self.player.fs_manual_until = None;
        self.player.fs_anim_last = None;
        window.blur(cx);
        cx.notify();
    }

    pub fn fs_bg_pending(&self) -> bool {
        !self.player.fs_bg_pending.is_empty()
    }

    pub fn fs_cover_visual_ready(
        &mut self,
        key: String,
        visual: Option<Arc<FullscreenCoverVisual>>,
    ) {
        self.player.fs_bg_pending.remove(&key);
        self.player.fs_bg_cache.insert(key.clone(), visual.clone());
        if self.player.fs_bg_key.as_deref() == Some(key.as_str()) {
            self.fs_set_visual(visual, Instant::now());
        }
    }

    fn fs_displayed_palette(&self, now: Instant) -> CoverPalette {
        let target = &self.player.fs_bg_palette;
        let Some(changed) = self.player.fs_palette_changed else {
            return target.clone();
        };
        let progress = (now.duration_since(changed).as_secs_f32() * 1000.0
            / PALETTE_TRANSITION_MS)
            .clamp(0.0, 1.0);
        if progress >= 1.0 {
            return target.clone();
        }
        let eased = progress * progress * (3.0 - 2.0 * progress);
        mix_palette(&self.player.fs_palette_from, target, eased)
    }

    fn fs_set_visual(&mut self, visual: Option<Arc<FullscreenCoverVisual>>, now: Instant) {
        let current = self.fs_displayed_palette(now);
        self.player.fs_palette_from = current;
        self.player.fs_palette_changed = Some(now);
        self.player.fs_bg_palette = visual
            .as_ref()
            .map(|visual| visual.palette.clone())
            .unwrap_or_default();
        if let Some(previous) = self.player.fs_bg_previous.take() {
            self.player.fs_bg_retired.push(previous);
        }
        self.player.fs_bg_previous = std::mem::replace(&mut self.player.fs_bg_current, visual);
        self.player.fs_bg_changed = Some(now);
    }

    fn fs_request_visual(&mut self, key: String) {
        if !self.player.fs_bg_pending.insert(key.clone()) {
            return;
        }
        let tx = self.events_tx.clone();
        std::thread::spawn(move || {
            let visual = FullscreenCoverVisual::from_path(&key).map(Arc::new);
            let _ = tx.send(crate::UiEvent::FsCoverVisualReady { key, visual });
        });
    }

    fn sync_fullscreen(&mut self) {
        let current = self.player.player.current().cloned();
        let info = current
            .as_ref()
            .and_then(|track| self.player.track_info.get(&track.path).cloned());
        if let Some(track) = &current {
            if self.player.fs_track.as_ref() != Some(&track.path) {
                self.player.fs_track = Some(track.path.clone());
                self.player.fs_progress_drag = None;
                self.player.fs_seek_preview = None;
                self.player.fs_manual_scroll = None;
                self.player.fs_manual_until = None;
                self.player.fs_active_line = None;
                self.player.fs_active_since = None;
                self.player.fs_line_alphas.clear();
                self.player.fs_line_focus.clear();
                self.player.fs_rows_cache = None;
                let artist = info
                    .as_ref()
                    .and_then(|info| info.subtitle.split(" — ").next())
                    .unwrap_or("");
                self.player.fs_lyrics =
                    reprise_runtime::lyrics::load_for_track(&track.path, &track.title, artist);
                self.player.fs_spring = Spring::default();
                let key = info.as_ref().and_then(|info| info.cover_path.clone());
                if self.player.fs_bg_key != key {
                    self.player.fs_bg_key = key.clone();
                    let now = Instant::now();
                    match key {
                        None => self.fs_set_visual(None, now),
                        Some(key) => {
                            match self.player.fs_bg_cache.get(&key) {
                                CacheLookup::Hit(visual) => self.fs_set_visual(visual, now),
                                CacheLookup::Miss => self.fs_request_visual(key),
                            }
                        }
                    }
                }
            }
        }
    }

    pub fn view_fullscreen_player(
        &mut self,
        viewport_width: f32,
        viewport_height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if !self.player.fullscreen
            || self.player.fs_bg_changed.is_some_and(|changed| {
                changed.elapsed().as_secs_f32() >= FS_BG_FADE_SECS
            })
        {
            if let Some(previous) = self.player.fs_bg_previous.take() {
                self.player.fs_bg_retired.push(previous);
            }
        }
        for visual in self.player.fs_bg_retired.drain(..) {
            let is_visible = [
                self.player.fs_bg_current.as_ref(),
                self.player.fs_bg_previous.as_ref(),
            ]
            .into_iter()
            .flatten()
            .any(|active| Arc::ptr_eq(active, &visual));
            if !is_visible {
                for field in &visual.fields {
                    let _ = window.drop_image(Arc::clone(field));
                }
            }
        }
        if !self.player.fullscreen {
            return None;
        }
        self.sync_fullscreen();
        let pal = self.pal();
        let ui = (viewport_height / FS_BASE_HEIGHT).clamp(1.0, 3.0);
        // 歌词行缩放（参考 AMLL 字号公式 max(5vh, 2.5vw)：宽或高谁富余听谁，
        // 宽屏/小窗不再被高度主导钳小）；真机实测取 AMLL 公式 ×1.4（2.0×0.7），
        // 下限 0.7 对应 AMLL 的绝对下限。
        let lyric_ui =
            (viewport_height.max(viewport_width * 0.5) / FS_BASE_HEIGHT).clamp(0.7, 3.0) * 1.4;
        let snapshot = self.player.player.snapshot();
        let current = self.player.player.current().cloned();
        let info = current
            .as_ref()
            .and_then(|track| self.player.track_info.get(&track.path).cloned());
        let title = current.as_ref().map_or_else(
            || self.t("player_idle").to_owned(),
            |track| track.title.clone(),
        );
        let subtitle = info
            .as_ref()
            .map(|info| info.subtitle.clone())
            .unwrap_or_default();
        let cover = info.as_ref().and_then(|info| info.cover.clone());
        if self.player.fs_seek_preview.is_some_and(|(generation, _, _, _)| {
            !self.player.player.busy()
                || snapshot.error.is_some()
                || (snapshot.generation != generation && snapshot.duration.is_some())
        }) {
            self.player.fs_seek_preview = None;
        }
        let seek_preview = self.player.fs_seek_preview;
        let duration = seek_preview
            .map(|(_, duration, _, _)| duration)
            .or(snapshot.duration)
            .filter(|duration| *duration > 0);
        let progress = duration.map_or(0.0, |duration| {
            (snapshot.position as f32 / duration as f32).clamp(0.0, 1.0)
        });
        let now = Instant::now();
        let playing = self.player.player.busy();
        if playing {
            let dt = self
                .player
                .fs_anim_last
                .map(|last| now.duration_since(last).as_secs_f32().min(0.1))
                .unwrap_or(0.0);
            self.player.fs_anim_elapsed += dt;
            self.player.fs_anim_last = Some(now);
        } else {
            self.player.fs_anim_last = None;
        }
        let elapsed = self.player.fs_anim_elapsed;
        let energy_dt = self
            .player
            .fs_energy_last
            .map(|last| now.duration_since(last).as_secs_f32().min(0.25))
            .unwrap_or(0.0);
        self.player.fs_energy_last = Some(now);
        let target_energy = if playing {
            snapshot.output_energy.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let energy_alpha = 1.0 - (-energy_dt / 0.12).exp();
        self.player.fs_energy += (target_energy - self.player.fs_energy) * energy_alpha;
        let energy = self.player.fs_energy.clamp(0.0, 1.0);
        let palette = self.fs_displayed_palette(now);
        let colors = palette.colors;
        let top_color = mix_rgb(colors[0], colors[1], 0.5);
        let bottom_color = mix_rgb(colors[2], colors[3], 0.5);
        let mut background = div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .bg(linear_gradient(
                180.0,
                linear_color_stop(rgb(pack_rgb(top_color)), 0.0),
                linear_color_stop(rgb(pack_rgb(bottom_color)), 1.0),
            ));
        let fade = self.player.fs_bg_changed.map_or(1.0, |changed| {
            (now.duration_since(changed).as_secs_f32() / FS_BG_FADE_SECS).min(1.0)
        });
        let fade = fade * fade * (3.0 - 2.0 * fade);
        let previous_opacity = if self.player.fs_bg_current.is_some() {
            1.0
        } else {
            1.0 - fade
        };
        for (visual, opacity) in [
            (self.player.fs_bg_previous.as_ref(), previous_opacity),
            (self.player.fs_bg_current.as_ref(), fade),
        ] {
            let Some(visual) = visual.filter(|_| opacity > 0.0) else {
                continue;
            };
            let blend = 0.5 - 0.5 * (elapsed * 0.55).cos();
            for (index, field) in visual.fields.iter().enumerate() {
                let angle = elapsed * (0.48 + index as f32 * 0.10) + index as f32 * 2.4;
                let zoom = 1.62 + 0.24 * angle.sin() + 0.36 * energy;
                // 位移与缩放联动，避免放大到下限附近时露出画布边缘。
                let pan = ((zoom - 1.0) * 0.45).min(0.28);
                let left = viewport_width * ((1.0 - zoom) * 0.5 + pan * angle.cos());
                let top = viewport_height * ((1.0 - zoom) * 0.5 + pan * angle.sin());
                let layer_opacity = if index == 0 { opacity } else { opacity * blend };
                background = background.child(
                    img(Arc::clone(field))
                        .absolute()
                        .left(px(left))
                        .top(px(top))
                        .w(px(viewport_width * zoom))
                        .h(px(viewport_height * zoom))
                        .object_fit(ObjectFit::Fill)
                        .opacity(layer_opacity),
                );
            }
        }
        let overlay_alpha = (palette.overlay_alpha().clamp(0.0, 1.0) * 255.0).round() as u32;
        background = background.child(div().absolute().inset_0().bg(rgba(overlay_alpha << 24)));
        background = background.child(div().absolute().inset_0().bg(linear_gradient(
            180.0,
            linear_color_stop(rgba(0x00000000), 0.0),
            linear_color_stop(rgba(0x0000005a), 1.0),
        )));
        background = background.child(div().absolute().inset_0().bg(linear_gradient(
            0.0,
            linear_color_stop(rgba(0x00000038), 0.0),
            linear_color_stop(rgba(0x00000000), 1.0),
        )));

        let fs_ctrl = |name: &'static str, size: f32| {
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(36.0))
                .flex_shrink_0()
                .cursor_pointer()
                .hover(move |s| s.opacity(0.7))
                .child(crate::icons::icon(name, pal.fg, size))
        };
        let minimize = widgets::click(
            widgets::attach_tooltip(
                div().id(("fullscreen-minimize", 0u32)).child(fs_ctrl("window-minimize", 16.0)),
                self.t("minimize"),
                pal,
            ),
            cx,
            |_this, window, _cx| window.minimize_window(),
        );
        // 最大化交给平台 NC 区域（同主窗口标题栏），客户区按钮只能单向 SW_MAXIMIZE。
        let maximize = widgets::attach_tooltip(
            div()
                .id(("fullscreen-maximize", 0u32))
                .window_control_area(WindowControlArea::Max)
                .child(fs_ctrl(
                    if window.is_maximized() {
                        "window-restore"
                    } else {
                        "window-maximize"
                    },
                    16.0,
                )),
            self.t("maximize"),
            pal,
        );
        let close = widgets::click(
            widgets::attach_tooltip(
                div().id(("fullscreen-close", 0u32)).child(fs_ctrl("x-mark", 18.0)),
                self.t("close"),
                pal,
            ),
            cx,
            |this, window, cx| this.close_fullscreen_player(window, cx),
        );
        let busy = self.player.player.busy();
        let paused = self.player.player.paused();
        let can_prev = self.player.player.can_step(-1);
        let can_next = self.player.player.can_step(1);
        let toggle_icon = if busy { "player-pause" } else { "player-play" };
        let toggle_label = self.t(if busy {
            "player_pause"
        } else {
            "player_resume"
        });
        let control_palette = fullscreen_palette();
        let control_button = |id: (&'static str, u32),
                              icon_name: &'static str,
                              tooltip: String,
                              size: f32,
                              icon_size: f32,
                              disabled: bool,
                              cx: &mut Context<Self>,
                              handler: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let fg = if disabled { control_palette.muted } else { 0xffffffff };
            let btn = div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .size(px(size))
                .rounded_full()
                .border_1()
                .border_color(rgba(if disabled { 0xffffff22 } else { 0xffffff44 }))
                .bg(rgba(if disabled { 0xffffff12 } else { 0xffffff22 }))
                .child(crate::icons::icon(icon_name, fg, icon_size));
            let btn = widgets::attach_tooltip(btn, tooltip, pal);
            if disabled {
                btn
            } else {
                widgets::click(
                    btn.hover(move |style| style.bg(rgba(0xffffff38))),
                    cx,
                    handler,
                )
            }
        };
        let (shuffle_button, repeat_button) = self.playback_mode_buttons(true, ui, cx);
        let controls = div()
            .flex()
            .items_center()
            .gap(px(16.0 * ui))
            .child(shuffle_button)
            .child(control_button(
                ("fullscreen-prev", 0u32),
                "player-previous",
                self.t("player_previous").to_owned(),
                38.0 * ui,
                16.0 * ui,
                !can_prev,
                cx,
                |this, _, cx| {
                    this.player.player.step(-1);
                    cx.notify();
                },
            ))
            .child(control_button(
                ("fullscreen-toggle", 0u32),
                toggle_icon,
                toggle_label.to_owned(),
                52.0 * ui,
                22.0 * ui,
                !busy && !paused && current.is_none(),
                cx,
                |this, _, cx| {
                    if this.player.player.busy() {
                        this.player.player.pause();
                    } else {
                        this.player.player.resume();
                    }
                    cx.notify();
                },
            ))
            .child(control_button(
                ("fullscreen-next", 0u32),
                "player-next",
                self.t("player_next").to_owned(),
                38.0 * ui,
                16.0 * ui,
                !can_next,
                cx,
                |this, _, cx| {
                    this.player.player.step(1);
                    cx.notify();
                },
            ))
            .child(repeat_button);
        let lyrics_available = self
            .player
            .fs_lyrics
            .as_ref()
            .is_some_and(|lyrics| !lyrics.lines.is_empty());
        let lyrics_opt = self
            .player
            .fs_lyrics
            .clone()
            .filter(|_| lyrics_available);
        // 侧栏显隐：用户意图优先，默认有歌词展开、无歌词收起；队列打开时侧栏永远显示队列。
        let side_shown = !self.player.queue_open
            && self.player.fs_side_want.unwrap_or(lyrics_available);
        let has_side_content = side_shown || self.player.queue_open;
        let compact = has_side_content && (viewport_width < 900.0 || viewport_width < viewport_height);
        let inset = if compact || !has_side_content { 24.0 * ui } else { 48.0 * ui };
        let top_inset = if compact || !has_side_content { 56.0 } else { inset };
        let inner_width = viewport_width - inset * 2.0;
        let inner_height = viewport_height - top_inset - inset;
        let column_gap = 32.0 * ui;
        let left_width = (inner_width - column_gap) * 0.45;
        let offset_height = if self.settings.lyrics_offset_ms != 0 { 20.0 * ui } else { 0.0 };
        let cover_size = if compact {
            56.0 * ui
        } else {
            let available_width = if has_side_content { left_width } else { inner_width };
            available_width
                .min(inner_height - 222.0 * ui - offset_height)
                .clamp(1.0, FS_COVER_MAX * ui)
        };
        let shown_progress = self.player.fs_progress_drag
            .or(seek_preview.map(|(_, _, _, fraction)| fraction))
            .unwrap_or(progress);
        let rate = seek_preview
            .map(|(_, _, rate, _)| rate)
            .or_else(|| snapshot.output.as_ref().map(|output| output.source.signal.rate))
            .or_else(|| self.player.last_output.as_ref().map(|output| output.source.signal.rate))
            .unwrap_or(44_100)
            .max(1);
        let progress_bar = fullscreen_progress_slider(
            shown_progress,
            duration,
            ui,
            cx,
            |this, fraction| {
                this.player.fs_progress_drag = Some(fraction);
            },
            move |this, fraction| {
                if let Some(duration) = duration {
                    let generation = this.player.player.snapshot().generation;
                    this.player
                        .player
                        .seek((duration as f64 * f64::from(fraction)).round() as u64);
                    if this.player.player.busy() {
                        this.player.fs_seek_preview = Some((generation, duration, rate, fraction));
                    }
                }
            },
        );
        let target_position_ms = snapshot.position as f64 * 1000.0 / f64::from(rate);
        let smooth_now = Instant::now();
        if self.player.fs_smooth_gen != snapshot.generation {
            self.player.fs_smooth_gen = snapshot.generation;
            self.player.fs_smooth_ms = target_position_ms;
            self.player.fs_smooth_at = Some(smooth_now);
        } else {
            let dt_ms = self
                .player
                .fs_smooth_at
                .map(|at| smooth_now.duration_since(at).as_secs_f64() * 1000.0)
                .unwrap_or(0.0);
            self.player.fs_smooth_at = Some(smooth_now);
            if playing && !snapshot.finished && snapshot.error.is_none() {
                let predicted = self.player.fs_smooth_ms + dt_ms;
                let error = target_position_ms - predicted;
                if error.abs() > 250.0 || dt_ms <= 0.0 {
                    self.player.fs_smooth_ms = target_position_ms;
                } else {
                    let gain = (dt_ms / 1000.0 * 8.0).clamp(0.0, 0.4);
                    self.player.fs_smooth_ms = (predicted + error * gain)
                        .clamp(target_position_ms - 60.0, target_position_ms + 80.0);
                }
            } else {
                self.player.fs_smooth_ms = target_position_ms;
            }
        }
        let base_position_ms = self.player.fs_smooth_ms.max(0.0).round() as u64;
        let duration_ms = duration.map(|frames| frames.saturating_mul(1000) / u64::from(rate));
        let displayed_ms = duration_ms
            .filter(|_| self.player.fs_progress_drag.is_some() || seek_preview.is_some())
            .map_or(base_position_ms, |total| (total as f64 * f64::from(shown_progress)).round() as u64);
        let time_labels = div()
            .w_full()
            .h(px(16.0 * ui))
            .flex()
            .justify_between()
            .text_size(px(12.0 * ui))
            .text_color(rgba(0xffffff99))
            .child(fmt_player_clock(displayed_ms))
            .child(duration_ms.map_or_else(
                || "–:––".to_owned(),
                |total| format!("−{}", fmt_player_clock(total.saturating_sub(displayed_ms))),
            ));
        let view_buttons = div()
            .flex()
            .gap(px(8.0 * ui))
            .child(
                player_icon_button(
                    "fullscreen-lyrics-toggle", "document-text", self.t("player_lyrics"),
                    16.0 * ui, side_shown, false, control_palette, cx,
                    |this, _, cx| {
                        if this.player.queue_open {
                            this.player.queue_open = false;
                            this.player.fs_side_want = Some(true);
                        } else {
                            let shown = this.player.fs_side_want.unwrap_or_else(|| {
                                this.player
                                    .fs_lyrics
                                    .as_ref()
                                    .is_some_and(|lyrics| !lyrics.lines.is_empty())
                            });
                            this.player.fs_side_want = Some(!shown);
                        }
                        cx.notify();
                    },
                )
                .w(px(26.0 * ui))
                .h(px(30.0 * ui)),
            )
            .child(
                player_icon_button(
                    "fullscreen-queue-toggle", "queue-list", self.t("player_queue"),
                    17.0 * ui, self.player.queue_open, false, control_palette, cx, Self::toggle_playback_queue,
                )
                .w(px(26.0 * ui))
                .h(px(30.0 * ui)),
            );
        let transport = div()
            .w(px(if compact { inner_width } else { cover_size }))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.0 * ui))
            .child(div().w_full().child(progress_bar).child(time_labels))
            .child(controls)
            .child(view_buttons)
            .when(self.settings.lyrics_offset_ms != 0, |el| {
                el.child(
                    div()
                        .h(px(12.0 * ui))
                        .text_size(px(12.0 * ui))
                        .text_color(rgba(0xffffff99))
                        .child(format!("歌词偏移 {:+.0} ms", self.settings.lyrics_offset_ms)),
                )
            });
        let cover_element = match cover {
            Some(image) => div()
                .size(px(cover_size))
                .flex_shrink_0()
                .rounded_lg()
                .overflow_hidden()
                .shadow_lg()
                .child(img(image).size_full().object_fit(ObjectFit::Cover)),
            None => div()
                .size(px(cover_size))
                .flex_shrink_0()
                .rounded_lg()
                .bg(rgb(pal.card))
                .flex()
                .items_center()
                .justify_center()
                .child(crate::icons::icon("musical-note", pal.muted, cover_size * 0.22)),
        };
        let metadata = div()
            .min_w_0()
            .w_full()
            .when(!compact, |el| el.w(px(cover_size)))
            .flex()
            .flex_col()
            .justify_center()
            .when(!compact, |el| el.items_center())
            .child(
                div()
                    .max_w_full()
                    .text_size(px(if compact { 18.0 } else { 22.0 } * ui))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0xf5f5f7))
                    .truncate()
                    .child(title.clone()),
            )
            .child(
                div()
                    .max_w_full()
                    .text_size(px(14.0 * ui))
                    .text_color(rgba(0xffffffaa))
                    .truncate()
                    .child(subtitle.clone()),
            );

        let position_ms = (base_position_ms as i64 + self.settings.lyrics_offset_ms).max(0) as u64;
        let pane_height = if compact {
            inner_height - 56.0 * ui - 134.0 * ui - offset_height - 32.0 * ui
        } else {
            inner_height
        }
        .max(1.0);
        let right_width = if compact {
            inner_width
        } else {
            inner_width - left_width - column_gap
        };
        let max_chars = (right_width / (18.0 * ui)).clamp(10.0, 80.0) as usize;
        let bottom_text = if lyrics_opt.is_some() {
            let mut bottom_parts = Vec::new();
            if !title.trim().is_empty() && title != self.t("player_idle") {
                bottom_parts.push(title.clone());
            }
            if !subtitle.trim().is_empty() {
                bottom_parts.push(subtitle.clone());
            }
            bottom_parts.join(" · ")
        } else {
            String::new()
        };
        let compute_rows = |lyrics: &Option<Lyrics>| {
            let mut rows = lyrics
                .as_ref()
                .map(|lyrics| wrap_lyric_lines(lyrics, max_chars))
                .unwrap_or_default();
            if let Some(lyrics) = lyrics {
                if !bottom_text.is_empty() && !rows.is_empty() {
                    rows.push(LyricVisualRow {
                        source: lyrics.lines.len(),
                        start: 0,
                        end: bottom_text.len(),
                        text: bottom_text.clone(),
                        secondaries: Vec::new(),
                    });
                }
            }
            rows
        };
        let cache_hit = self.player.fs_rows_cache.as_ref().is_some_and(
            |(track, chars, bottom, _)| {
                *track == self.player.fs_track && *chars == max_chars && *bottom == bottom_text
            },
        );
        let rows = if cache_hit {
            self.player
                .fs_rows_cache
                .as_ref()
                .map(|(_, _, _, rows)| rows.clone())
                .unwrap_or_default()
        } else {
            let rows = compute_rows(&lyrics_opt);
            self.player.fs_rows_cache = Some((
                self.player.fs_track.clone(),
                max_chars,
                bottom_text.clone(),
                rows.clone(),
            ));
            rows
        };
        let active_line = lyrics_opt
            .as_ref()
            .and_then(|lyrics| lyrics.active_line(position_ms));
        let display_active = active_line.or_else(|| {
            lyrics_opt
                .as_ref()
                .filter(|lyrics| lyrics.timed && !rows.is_empty())
                .map(|_| 0)
        });
        let interlude = lyrics_opt
            .as_ref()
            .and_then(|lyrics| lyrics.interlude_at_with_lead(position_ms, 2_500));
        let interlude_active = lyrics_opt
            .as_ref()
            .and_then(|lyrics| lyrics.interlude_at(position_ms));
        let near_end = duration_ms
            .is_some_and(|end| end > 0 && position_ms + 2_000 >= end);
        let highlight = if near_end || interlude_active.is_some() {
            None
        } else {
            display_active
        };
        let now = Instant::now();
        let dt = self
            .player
            .fs_last_tick
            .map(|last| now.duration_since(last).as_secs_f32())
            .unwrap_or(0.0)
            .clamp(0.0, 0.05);
        self.player.fs_last_tick = Some(now);
        if self.player.fs_active_line != display_active {
            self.player.fs_active_line = display_active;
            self.player.fs_active_since = Some(now);
        }
        let focus = if display_active.is_some() && self.player.fs_active_line == display_active {
            let elapsed = self
                .player
                .fs_active_since
                .map(|since| now.duration_since(since).as_secs_f32())
                .unwrap_or(0.0);
            let t = (elapsed / 0.22).clamp(0.0, 1.0);
            1.0 - (1.0 - t) * (1.0 - t)
        } else {
            0.0
        };
        let line_count = lyrics_opt.as_ref().map_or(0, |lyrics| lyrics.lines.len());
        if self.player.fs_line_alphas.len() != line_count {
            self.player.fs_line_alphas = vec![0.5; line_count];
        }
        if self.player.fs_line_focus.len() != line_count {
            self.player.fs_line_focus = vec![0.0; line_count];
        }
        let smoothing = 1.0 - (-dt * 14.0).exp();
        for (index, alpha) in self.player.fs_line_alphas.iter_mut().enumerate() {
            let target = if let Some(active) = display_active {
                if index == active {
                    1.0
                } else {
                    let distance = index.abs_diff(active) as f32;
                    let future = lyrics_opt
                        .as_ref()
                        .and_then(|lyrics| lyrics.lines.get(index))
                        .and_then(|line| line.start_ms)
                        .is_some_and(|start| start > position_ms);
                    if future {
                        (0.48 - (distance - 1.0) * 0.09).clamp(0.16, 0.48)
                    } else {
                        (0.62 - (distance - 1.0) * 0.10).clamp(0.15, 0.62)
                    }
                }
            } else if lyrics_opt.as_ref().is_some_and(|lyrics| !lyrics.timed) {
                0.85
            } else {
                0.35
            };
            *alpha += (target - *alpha) * smoothing;
        }
        for (index, value) in self.player.fs_line_focus.iter_mut().enumerate() {
            let target = if display_active == Some(index) { 1.0 } else { 0.0 };
            *value += (target - *value) * smoothing;
        }
        let line_focus = self.player.fs_line_focus.clone();
        let row_heights = lyric_row_heights(&rows, &line_focus, lyric_ui);
        let row_tops = lyric_row_tops(&row_heights);
        let first_center = row_tops
            .first()
            .zip(row_heights.first())
            .map(|(top, height)| top + height * 0.5)
            .unwrap_or(FS_LINE_HEIGHT * lyric_ui * 0.5);
        let last_center = row_tops
            .last()
            .zip(row_heights.last())
            .map(|(top, height)| top + height * 0.5)
            .unwrap_or(FS_LINE_HEIGHT * lyric_ui * 0.5);
        let min_scroll = first_center - pane_height * 0.5 - 4.0;
        let max_scroll = (last_center - pane_height * 0.5 + 4.0).max(min_scroll);
        let target_scroll = if near_end && !rows.is_empty() {
            last_center - pane_height * 0.5
        } else if let Some((prev, next, _, _)) = interlude {
            let prev_last = rows
                .iter()
                .rposition(|row| row.source == prev)
                .map(|index| row_tops[index] + row_heights[index] * 0.5)
                .unwrap_or(first_center);
            let next_first = rows
                .iter()
                .position(|row| row.source == next)
                .map(|index| row_tops[index] + row_heights[index] * 0.5)
                .unwrap_or(prev_last);
            (prev_last + next_first) * 0.5 - pane_height * 0.5
        } else if let Some(line) = display_active {
            let first = rows.iter().position(|row| row.source == line).unwrap_or(0);
            let last = rows.iter().rposition(|row| row.source == line).unwrap_or(first);
            let top = row_tops.get(first).copied().unwrap_or(0.0);
            let bottom = row_tops
                .get(last)
                .zip(row_heights.get(last))
                .map(|(top, height)| top + height)
                .unwrap_or(top);
            (top + bottom) * 0.5 - pane_height * 0.5
        } else {
            0.0
        }
        .clamp(min_scroll, max_scroll);
        let manual_active = self
            .player
            .fs_manual_until
            .is_some_and(|until| now < until);
        if manual_active {
            let value = self.player.fs_manual_scroll.unwrap_or(self.player.fs_spring.value);
            self.player.fs_spring.value = value;
            self.player.fs_spring.velocity = 0.0;
        } else {
            self.player.fs_manual_scroll = None;
            self.player.fs_manual_until = None;
            self.player.fs_spring.update(dt, target_scroll);
        }
        let scroll = self.player.fs_spring.value;
        let line_alphas = self.player.fs_line_alphas.clone();
        let lyrics_pane = if let Some(lyrics) = lyrics_opt {
            let bounds = self.player.fs_pane_bounds.clone();
            let click_rows = rows.clone();
            let click_focus = line_focus.clone();
            let click_lyrics = lyrics.clone();
            let click_bounds = bounds.clone();
            div()
                .id("fullscreen-lyrics-pane")
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        let area = click_bounds.get();
                        if area.size.height <= px(0.0) {
                            return;
                        }
                        let scroll = this.player.fs_spring.value;
                        let local_y =
                            f32::from(event.position.y - area.top()) + scroll;
                        let heights = lyric_row_heights(&click_rows, &click_focus, lyric_ui);
                        let tops = lyric_row_tops(&heights);
                        let Some(row_index) = tops
                            .iter()
                            .zip(&heights)
                            .position(|(top, height)| local_y >= *top && local_y < *top + *height)
                        else {
                            return;
                        };
                        let Some(row) = click_rows.get(row_index) else {
                            return;
                        };
                        let Some(line) = click_lyrics.lines.get(row.source) else {
                            return;
                        };
                        let Some(start_ms) = line.start_ms else {
                            return;
                        };
                        let rate = this
                            .player
                            .player
                            .snapshot()
                            .output
                            .as_ref()
                            .map(|output| output.source.signal.rate)
                            .unwrap_or(44_100)
                            .max(1);
                        let frame = start_ms.saturating_mul(u64::from(rate)) / 1000;
                        this.player.player.seek(frame);
                        this.player.fs_manual_scroll = None;
                        this.player.fs_manual_until = None;
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .on_scroll(cx.listener(
                    move |this, event: &gpui::ScrollEvent, _, cx| {
                        let delta = event.delta.pixel_delta(px(FS_LINE_HEIGHT * lyric_ui));
                        let dy = f32::from(delta.y);
                        if dy == 0.0 {
                            return;
                        }
                        let current = this
                            .player
                            .fs_manual_scroll
                            .unwrap_or(this.player.fs_spring.value);
                        let next = (current - dy).clamp(min_scroll, max_scroll);
                        this.player.fs_manual_scroll = Some(next);
                        this.player.fs_manual_until =
                            Some(Instant::now() + std::time::Duration::from_secs(3));
                        this.player.fs_spring.value = next;
                        this.player.fs_spring.velocity = 0.0;
                        cx.stop_propagation();
                        cx.notify();
                    },
                ))
                .child(lyrics_canvas(
                    lyrics,
                    rows,
                    highlight,
                    display_active,
                    focus,
                    scroll,
                    position_ms,
                    interlude.map(|(_, _, start, end)| (start, end)),
                    line_alphas,
                    line_focus,
                    bounds,
                    lyric_ui,
                ))
        } else {
            // 无歌词的简约空态：低调图标 + 一行提示（全屏暗色版式）。
            div()
                .id("fullscreen-lyrics-none")
                .relative()
                .flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .items_center()
                .justify_center()
                .text_color(rgba(0xffffff66))
                .child(self.t("player_lyrics_none"))
        };
        let side_content = if self.player.queue_open {
            self.view_playback_queue(lyric_ui, cx)
        } else {
            div().flex().flex_col().h_full().child(lyrics_pane)
        };
        let layout = div()
            .relative()
            .size_full()
            .flex()
            .px(px(inset))
            .pt(px(top_inset))
            .pb(px(inset));
        let layout = if compact {
            layout
                .flex_col()
                .gap(px(16.0 * ui))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_shrink_0()
                        .gap(px(12.0 * ui))
                        .child(cover_element)
                        .child(metadata.flex_1()),
                )
                .child(div().flex_1().min_h_0().w_full().overflow_hidden().child(side_content))
                .child(transport)
        } else {
            let info = div()
                .w(px(if has_side_content { left_width } else { cover_size }))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(12.0 * ui))
                .child(cover_element)
                .child(metadata)
                .child(transport);
            if has_side_content {
                layout.items_center().gap(px(column_gap)).child(info).child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .child(side_content),
                )
            } else {
                layout.items_center().justify_center().child(info)
            }
        };

        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .track_focus(&self.modal_focus)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        this.close_fullscreen_player(window, cx);
                        cx.stop_propagation();
                    } else if event.keystroke.key == "[" {
                        this.adjust_lyrics_offset(-50, cx);
                        cx.stop_propagation();
                    } else if event.keystroke.key == "]" {
                        this.adjust_lyrics_offset(50, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(background)
                .child(layout)
                // 顶部拖拽条：全屏页覆盖原生标题栏，需显式给 Windows 标题栏拖拽区。
                // 避开右上角窗口按钮区，否则窗口控件的 NC 命中会被拖拽区抢先。
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right(px(132.0))
                        .h(px(56.0))
                        .window_control_area(WindowControlArea::Drag),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(12.0))
                        .right(px(16.0))
                        .flex()
                        .items_center()
                        .child(minimize)
                        .child(maximize)
                        .child(close),
                ),
        )
    }

    pub fn restore_playback_mode(&mut self) {
        self.player
            .player
            .restore_mode(self.settings.playback_shuffle, self.settings.playback_repeat);
    }

    pub fn scan_player_endpoints(&mut self) {
        if self.player.scanning.is_none() {
            let (tx, rx) = mpsc::sync_channel(1);
            std::thread::spawn(move || {
                let _ = tx.send(list_endpoints());
            });
            self.player.scanning = Some(rx);
        }
    }

    pub(crate) fn select_playback_endpoint(&mut self, endpoint: Endpoint) {
        self.settings.playback_endpoint_id = endpoint.id;
        self.settings.playback_endpoint_name = endpoint.name;
        self.save_playback_settings();
        self.player.player.reopen_output();
    }

    fn set_dsd_mode(&mut self, mode: &str) {
        let mode = if mode == "native" && ASIO_AVAILABLE {
            "native"
        } else {
            "dop"
        };
        if self.settings.dsd_mode == mode {
            return;
        }
        self.settings.dsd_mode = mode.to_owned();
        self.player
            .player
            .set_dsd_mode(DsdMode::from_setting(mode));
        self.save_playback_settings();
        self.player.player.reopen_output();
    }

    fn open_asio_panel(&mut self, _: &mut Window, _: &mut Context<Self>) {
        let Some(driver) = asio_endpoint_driver(&self.settings.playback_endpoint_id)
            .map(str::to_owned)
        else {
            return;
        };
        if self.player.asio_panel.is_some() {
            return;
        }
        self.player.player.stop();
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let _ = tx.send(open_asio_control_panel(&driver));
        });
        self.player.asio_panel = Some(rx);
    }

    fn save_playback_settings(&mut self) {
        self.player.error = self
            .settings
            .save(Path::new(CONFIG_PATH))
            .err()
            .map(|error| error.to_string());
    }

    pub fn update_player(&mut self) -> bool {
        if let Some(scan) = &self.player.scanning {
            let result = match scan.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(Err(OutputError::Driver(None))),
            };
            if let Some(result) = result {
                self.player.scanning = None;
                match result {
                    Ok((endpoints, _)) => {
                        self.player.endpoints = endpoints;
                    }
                    Err(error) => self.player.error = Some(error.to_string()),
                }
            }
        }
        if let Some(panel) = &self.player.asio_panel {
            match panel.try_recv() {
                Ok(result) => {
                    self.player.asio_panel = None;
                    if let Err(error) = result {
                        self.player.error = Some(error);
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => self.player.asio_panel = None,
            }
        }
        self.player
            .player
            .set_replaygain(self.settings.replaygain_settings());
        self.player
            .player
            .set_dsd_mode(DsdMode::from_setting(&self.settings.dsd_mode));
        self.player
            .player
            .set_downmix(self.settings.downmix_multichannel);
        // 无缝衔接只影响是否重开流，不动样本，与总开关（DSP 旁路）无关；
        // 与 fade 的互斥由引擎侧 fade>0 判定（总开关关时 fade 强制 0）。
        self.player
            .player
            .set_gapless(self.settings.processing_gapless);
        self.player
            .player
            .set_fade_ms(if self.settings.processing_enabled {
                self.settings.processing_fade_ms
            } else {
                0
            });
        self.player.set_eq(if self.settings.processing_enabled {
                self.settings.eq_config()
            } else {
                reprise_runtime::player::EqConfig::flat_16()
            });
        self.player.player.update_output(
            &self.settings.playback_endpoint_id,
            self.settings.playback_output,
            self.settings.playback_volume,
        );
        if self.player.player.busy() || self.player.player.paused() {
            if let Some(output) = self.player.player.snapshot().output.clone() {
                self.player.last_output = Some(output);
            }
        } else {
            self.player.last_output = None;
            self.player.progress_drag = None;
        }
        self.player.scanning.is_some()
            || self.player.asio_panel.is_some()
            || self.player.player.busy()
    }

    pub fn sidebar_player_state(&self) -> (PlaybackSnapshot, Option<String>, bool) {
        let mut snapshot = self.player.player.snapshot().clone();
        if snapshot.output.is_none() {
            snapshot.output = self.player.last_output.clone();
        }
        let visible = self.player.player.busy()
            || self.player.player.paused()
            || snapshot.active;
        let error = snapshot.error.clone().or_else(|| self.player.error.clone());
        (snapshot, error, visible)
    }

    pub fn view_player(&self, cx: &mut Context<Self>) -> Div {
        let palette = self.pal();
        let player = &self.player.player;
        let snapshot = player.snapshot();
        let paused = player.paused();
        let busy = player.busy();
        let current = player.current();
        let info = current.and_then(|track| self.player.track_info.get(&track.path));
        let has_playback = current.is_some() || busy || paused;
        let title = if has_playback {
            current.map_or_else(|| self.t("player_idle").into(), |track| track.title.clone())
        } else {
            "".into()
        };
        let subtitle = self
            .player
            .error
            .as_ref()
            .or(snapshot.error.as_ref())
            .or_else(|| info.map(|info| &info.subtitle));
        let duration = snapshot.duration.filter(|duration| *duration > 0);
        let seekable = duration.filter(|_| busy || paused);
        let progress = self.player.progress_drag.unwrap_or_else(|| {
            duration.map_or(0.0, |duration| {
                (snapshot.position as f32 / duration as f32).min(1.0)
            })
        });
        let track_bar = player_slider(
            "player-progress",
            progress,
            false,
            seekable.is_some(),
            palette,
            cx,
            move |this, fraction| {
                if let Some(duration) = seekable {
                    this.player
                        .player
                        .seek((duration as f64 * f64::from(fraction)).round() as u64);
                }
            },
        )
        .absolute()
        .bottom_0()
        // 顶栏进度条横跨除封面外的整行（右侧时间信息列下方也覆盖）。
        .left(px(f32::from(crate::TITLEBAR_HEIGHT)))
        .right_0();

        let cover = div()
            .id("player-cover-fullscreen")
            .group("player-cover")
            .relative()
            .size(px(crate::TITLEBAR_HEIGHT))
            .flex_shrink_0()
            .overflow_hidden()
            .bg(rgb(palette.card))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer();
        let cover = match info.and_then(|info| info.cover.as_ref()) {
            Some(image) => cover.child(img(image.clone()).size_full().object_fit(ObjectFit::Cover)),
            None => cover.child(crate::icons::icon("musical-note", palette.muted, 17.0)),
        };
        let cover = cover.child(
            div()
                .absolute()
                .inset_0()
                .invisible()
                .group_hover("player-cover", |style| style.visible())
                .bg(rgba(0x00000099))
                .flex()
                .items_center()
                .justify_center()
                .child(crate::icons::icon("arrows-pointing-out", 0xffffff, 18.0)),
        );
        let cover = widgets::click(cover, cx, |this, window, cx| {
            this.open_fullscreen_player(window, cx);
        });
        let output = snapshot.output.as_ref().or(self.player.last_output.as_ref());
        let sample_rate = output
            .map(|output| output.source.signal.rate)
            .unwrap_or(0);
        let sample_text = if sample_rate > 0 {
            let khz = sample_rate as f32 / 1000.0;
            if (khz - khz.round()).abs() < 0.05 {
                format!("{:.0}kHz", khz)
            } else {
                format!("{:.1}kHz", khz)
            }
        } else {
            String::new()
        };
        let time_text = if let Some(duration) = snapshot.duration {
            let rate = sample_rate.max(1);
            let position = self.player.progress_drag.map_or(snapshot.position, |fraction| {
                (duration as f64 * f64::from(fraction)).round() as u64
            });
            let position_ms = position.saturating_mul(1000) / u64::from(rate);
            let duration_ms = duration.saturating_mul(1000) / u64::from(rate);
            format!(
                "{}/{}",
                fmt_player_time(position_ms),
                fmt_player_time(duration_ms)
            )
        } else {
            "0m00s/0m00s".to_owned()
        };
        let now_playing = div()
            .relative()
            .flex()
            .items_center()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .bg(rgb(palette.card_hover))
            .child(cover)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .text_center()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.0))
                            .line_height(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .when_some(subtitle, |el, subtitle| {
                        el.child(
                            div()
                                .truncate()
                                .text_size(px(11.0))
                                .line_height(px(13.0))
                                .text_color(rgb(palette.muted))
                                .child(subtitle.clone()),
                        )
                    })
            )
            .child(track_bar);
        let now_playing = now_playing.when(has_playback, |el| {
            el.child(
                div()
                    .flex()
                    .flex_col()
                    .items_end()
                    .justify_center()
                    .gap_1()
                    .flex_shrink_0()
                    .pr(px(10.0))
                    .text_size(px(11.0))
                    .line_height(px(13.0))
                    .text_color(rgb(palette.muted))
                    .when(!sample_text.is_empty(), |el| {
                        el.child(div().child(sample_text.clone()))
                    })
                    .child(div().child(time_text.clone())),
            )
        });
        let (shuffle_button, repeat_button) = self.playback_mode_buttons(false, 1.0, cx);
        let transport = div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .child(shuffle_button)
            .child(player_icon_button(
                "player-prev",
                "player-previous",
                self.t("player_previous"),
                19.0,
                false,
                !player.can_step(-1),
                palette,
                cx,
                |this, _, cx| {
                    this.player.player.step(-1);
                    cx.notify();
                },
            ))
            .child(player_icon_button(
                "player-toggle",
                if busy { "player-pause" } else { "player-play" },
                self.t(if busy {
                    "player_pause"
                } else {
                    "player_resume"
                }),
                24.0,
                false,
                !busy && !paused && player.current().is_none(),
                palette,
                cx,
                |this, _, cx| {
                    if this.player.player.busy() {
                        this.player.player.pause();
                    } else {
                        this.player.player.resume();
                    }
                    cx.notify();
                },
            ))
            .child(player_icon_button(
                "player-next",
                "player-next",
                self.t("player_next"),
                19.0,
                false,
                !player.can_step(1),
                palette,
                cx,
                |this, _, cx| {
                    this.player.player.step(1);
                    cx.notify();
                },
            ))
            .child(repeat_button);
        let volume = player_slider(
            "player-volume-slider",
            f32::from(self.settings.playback_volume) / 100.0,
            true,
            true,
            palette,
            cx,
            |this, fraction| {
                this.set_playback_volume((fraction * 100.0).round() as u8);
            },
        )
        .w(px(65.0));
        let drag_space = || {
            div()
                .w(px(8.0))
                .h_full()
                .flex_shrink_0()
                .window_control_area(WindowControlArea::Drag)
        };
        div()
            .relative()
            .flex()
            .items_center()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(drag_space())
            .child(transport)
            .child(drag_space())
            .child(now_playing)
            .child(drag_space())
            .child(player_icon_button(
                "player-mute",
                match self.settings.playback_volume {
                    0 => "player-volume-muted",
                    1..=33 => "player-volume-low",
                    34..=65 => "player-volume-medium",
                    _ => "player-volume-high",
                },
                self.t(if self.settings.playback_volume == 0 {
                    "player_unmute"
                } else {
                    "player_mute"
                }),
                20.0,
                false,
                false,
                palette,
                cx,
                |this, _, cx| {
                    let volume = if this.settings.playback_volume == 0 {
                        this.player.last_audible_volume.unwrap_or(50)
                    } else {
                        0
                    };
                    this.set_playback_volume(volume);
                    this.save_playback_settings();
                    cx.notify();
                },
            ))
            .child(volume)
            .child(drag_space())
            .child(player_icon_button(
                "player-queue",
                "queue-list",
                self.t("player_queue"),
                17.0,
                self.player.queue_open,
                false,
                palette,
                cx,
                Self::toggle_playback_queue,
            ))
            .child(drag_space())
            .when(!has_playback, |el| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(13.0))
                        .line_height(px(15.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(self.t("player_idle")),
                )
            })
    }

    pub fn view_player_panel(
        &mut self,
        viewport_width: f32,
        viewport_height: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if !self.player.queue_open || self.player.fullscreen {
            return None;
        }
        let pal = self.pal();
        let panel_height = (viewport_height * 0.6).clamp(260.0, 560.0);
        let panel_width = (viewport_height * 0.5)
            .clamp(260.0, 400.0)
            .min((viewport_width - 240.0).max(260.0));
        let body = self.view_playback_queue(1.0, cx);
        Some(
            div()
                .absolute()
                .top(px(crate::TITLEBAR_HEIGHT + 4.0))
                .right(px(8.0))
                .w(px(panel_width))
                .h(px(panel_height))
                .occlude()
                .rounded_xl()
                .overflow_hidden()
                .border_1()
                .border_color(rgb(pal.border))
                .bg(rgb(pal.card))
                .shadow_lg()
                .child(body),
        )
    }

    fn toggle_playback_queue(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.player.queue_open = !self.player.queue_open;
        self.player.queue_scroll_selected = None;
        cx.notify();
    }

    fn playback_mode_buttons(
        &self,
        fullscreen: bool,
        scale: f32,
        cx: &mut Context<Self>,
    ) -> (Stateful<Div>, Stateful<Div>) {
        let palette = if fullscreen {
            fullscreen_palette()
        } else {
            self.pal()
        };
        let shuffle = self.player.player.shuffle_enabled();
        let repeat = self.player.player.repeat();
        (
            player_icon_button(
                if fullscreen { "fullscreen-shuffle" } else { "player-shuffle" },
                "player-shuffle",
                self.t("player_shuffle"),
                15.0 * scale,
                shuffle,
                false,
                palette,
                cx,
                |this, _, cx| {
                    this.player.player.toggle_shuffle();
                    this.settings.playback_shuffle = this.player.player.shuffle_enabled();
                    this.settings.playback_repeat = this.player.player.repeat();
                    this.save_playback_settings();
                    cx.notify();
                },
            )
            .w(px(26.0 * scale))
            .h(px(30.0 * scale))
            .when(fullscreen && shuffle, |button| button.bg(rgba(0xffffff33))),
            player_icon_button(
                if fullscreen { "fullscreen-repeat" } else { "player-repeat" },
                if repeat == RepeatMode::One { "player-repeat-one" } else { "player-repeat" },
                self.t(match repeat {
                    RepeatMode::Off => "player_repeat_off",
                    RepeatMode::All => "player_repeat_all",
                    RepeatMode::One => "player_repeat_one",
                }),
                15.0 * scale,
                repeat != RepeatMode::Off,
                false,
                palette,
                cx,
                |this, _, cx| {
                    this.player.player.cycle_repeat();
                    this.settings.playback_shuffle = this.player.player.shuffle_enabled();
                    this.settings.playback_repeat = this.player.player.repeat();
                    this.save_playback_settings();
                    cx.notify();
                },
            )
            .w(px(26.0 * scale))
            .h(px(30.0 * scale))
            .when(fullscreen && repeat != RepeatMode::Off, |button| {
                button.bg(rgba(0xffffff33))
            }),
        )
    }

    /// `scale`：全屏下传 lyric_ui（参考 AMLL NowPlaylistCard 随视口缩放），非全屏 1.0
    fn view_playback_queue(&mut self, scale: f32, cx: &mut Context<Self>) -> Div {
        let s = scale;
        let palette = self.pal();
        let tracks = self.player.player.queue();
        let selected = self.player.player.selected();
        let order = self.player.player.play_order();
        let shuffle = self.player.player.shuffle_enabled();
        let selected_display = selected.and_then(|selected| {
            order
                .iter()
                .position(|index| *index == selected)
        });
        if self.player.queue_scroll_selected != selected_display {
            if let Some(index) = selected_display {
                self.player.queue_scroll.scroll_to_item(index);
            }
            self.player.queue_scroll_selected = selected_display;
        }
        let mut rows = widgets::scroll("player-queue-list")
            .track_scroll(&self.player.queue_scroll)
            .flex_1()
            .min_h_0()
            .w_full()
            .px(px(8.0 * s));
        for (display_index, &index) in order.iter().enumerate() {
            let Some(track) = tracks.get(index) else {
                continue;
            };
            let current = selected == Some(index);
            let info = self.player.track_info.get(&track.path);
            let subtitle = info.map(|info| info.subtitle.clone()).unwrap_or_default();
            let cover = match info.and_then(|info| info.cover.clone()) {
                Some(image) => div()
                    .size(px(42.0 * s))
                    .flex_shrink_0()
                    .rounded_md()
                    .overflow_hidden()
                    .child(img(image).size_full().object_fit(ObjectFit::Cover)),
                None => widgets::cover(palette, "musical-note", 42.0 * s),
            };
            let group: SharedString = format!("player-queue-row-{display_index}").into();
            let group_hover = group.clone();
            let up = widgets::click(
                div()
                    .id(("player-queue-up", index))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(24.0 * s))
                    .rounded_md()
                    .hover(move |style| style.bg(rgb(palette.card_hover)))
                    .child(crate::icons::icon(
                        "chevron-up",
                        if index == 0 { palette.muted } else { palette.fg },
                        14.0 * s,
                    )),
                cx,
                move |this, _, cx| {
                    if index > 0 {
                        this.player.player.move_track(index, index - 1);
                    }
                    cx.notify();
                },
            );
            let down = widgets::click(
                div()
                    .id(("player-queue-down", index))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(24.0 * s))
                    .rounded_md()
                    .hover(move |style| style.bg(rgb(palette.card_hover)))
                    .child(crate::icons::icon(
                        "chevron-down",
                        if index + 1 == tracks.len() {
                            palette.muted
                        } else {
                            palette.fg
                        },
                        14.0 * s,
                    )),
                cx,
                move |this, _, cx| {
                    if index + 1 < this.player.player.queue().len() {
                        this.player.player.move_track(index, index + 1);
                    }
                    cx.notify();
                },
            );
            let remove = widgets::click(
                div()
                    .id(("player-queue-remove", index))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(24.0 * s))
                    .rounded_md()
                    .hover(move |style| style.bg(rgb(palette.card_hover)))
                    .child(crate::icons::icon("x-mark", palette.muted, 14.0 * s)),
                cx,
                move |this, _, cx| {
                    this.player.player.remove(index);
                    cx.notify();
                },
            );
            let mut actions = div()
                .flex()
                .items_center()
                .gap_1()
                .flex_shrink_0()
                .invisible()
                .group_hover(group_hover, |style| style.visible());
            if !shuffle {
                actions = actions.child(up).child(down);
            }
            actions = actions.child(remove);
            let row_group = group.clone();
            let mut row = div()
                .id(("player-queue-row", index))
                .group(row_group)
                .relative()
                .w_full()
                .h(px(56.0 * s))
                .flex()
                .items_center()
                .gap(px(12.0 * s))
                .px(px(8.0 * s))
                .rounded_md()
                .cursor_pointer()
                .when(current, |el| el.bg(rgb(palette.card_hover)))
                .hover(move |style| style.bg(rgb(palette.card_hover)))
                .child(
                    div().relative().child(cover).when(current, |el| {
                        el.child(div()
                            .absolute().inset_0().rounded_md()
                            .bg(rgba(palette.overlay))
                            .flex().items_center().justify_center()
                            .child(crate::icons::icon("player-play", palette.fg, 15.0 * s)))
                    }),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(14.0 * s))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(palette.fg))
                                .child(track.title.clone()),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.0 * s))
                                .text_color(rgb(palette.muted))
                                .child(subtitle),
                        ),
                )
                .child(actions);
            row = row.on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if event.click_count() >= 2 {
                    this.activate_queue_track(index);
                    cx.notify();
                }
            }));
            rows = rows.child(row);
        }
        div()
            .flex()
            .flex_col()
            .w_full()
            .h_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px(px(16.0 * s))
                    .py(px(12.0 * s))
                    .flex_shrink_0()
                    .child(
                        div()
                            .text_size(px(20.0 * s))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.fg))
                            .child(self.t("player_queue")),
                    )
                    .child(
                        player_icon_button(
                            "player-queue-close", "x-mark", self.t("close"),
                            16.0 * s, false, false, palette, cx, Self::toggle_playback_queue,
                        ),
                    ),
            )
            .when(tracks.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .text_size(px(14.0 * s))
                        .text_color(rgb(palette.muted))
                        .child(self.t("player_queue_empty")),
                )
            })
            .when(!tracks.is_empty(), |el| el.child(rows))
    }

    fn activate_queue_track(&mut self, index: usize) {
        self.player.player.select(index);
    }

    /// 输出设备选项（设备 × 独占/共享 + ASIO + 系统默认）与当前选中 key，
    /// 播放栏下拉与资料库页设备菜单共用。
    pub(crate) fn playback_output_options(&self) -> (Vec<(String, String)>, String) {
        let selected_id = &self.settings.playback_endpoint_id;
        let label = |mode: OutputPreference, name: &str| {
            let mode_label = self.t(match mode {
                OutputPreference::Exclusive => "player_wasapi_exclusive",
                OutputPreference::Shared => "player_wasapi_shared",
                OutputPreference::ExclusiveWithFallback => "player_wasapi_auto",
            });
            format!("{mode_label}: {name}")
        };
        let mut options = Vec::new();
        let mut current = if selected_id.is_empty()
            && self.settings.playback_output == OutputPreference::Shared
        {
            "shared:".to_owned()
        } else if is_asio_endpoint(selected_id) {
            format!("asio:{selected_id}")
        } else {
            label(
                self.settings.playback_output,
                if selected_id.is_empty() {
                    self.t("player_system_default")
                } else {
                    &self.settings.playback_endpoint_name
                },
            )
        };
        for endpoint in &self.player.endpoints {
            if is_asio_endpoint(&endpoint.id) {
                let key = format!("asio:{}", endpoint.id);
                if selected_id == &endpoint.id {
                    current.clone_from(&key);
                }
                options.push((key, format!("{}: {}", self.t("player_asio"), endpoint.name)));
                continue;
            }
            for (key, mode) in [
                ("exclusive", OutputPreference::Exclusive),
                ("shared", OutputPreference::Shared),
            ] {
                let key = format!("{key}:{}", endpoint.id);
                if &endpoint.id == selected_id && mode == self.settings.playback_output {
                    current.clone_from(&key);
                }
                options.push((key, label(mode, &endpoint.name)));
            }
        }
        options.push((
            "shared:".to_owned(),
            label(OutputPreference::Shared, self.t("player_system_default")),
        ));
        (options, current)
    }

    /// 应用 "mode:endpoint_id" 形式的输出选择 key（播放栏/资料库菜单共用）。
    pub(crate) fn apply_playback_output_key(&mut self, key: &str) {
        let Some((mode, endpoint_id)) = key.split_once(':') else {
            return;
        };
        if mode == "asio" {
            if let Some(endpoint) = self
                .player
                .endpoints
                .iter()
                .find(|endpoint| endpoint.id == endpoint_id)
                .cloned()
            {
                self.select_playback_endpoint(endpoint);
            }
            return;
        }
        let mode = match mode {
            "exclusive" => OutputPreference::Exclusive,
            "shared" => OutputPreference::Shared,
            _ => return,
        };
        if endpoint_id.is_empty() && mode == OutputPreference::Shared {
            self.settings.playback_output = mode;
            self.select_playback_endpoint(Endpoint {
                id: String::new(),
                name: String::new(),
            });
            return;
        }
        if let Some(endpoint) = self
            .player
            .endpoints
            .iter()
            .find(|endpoint| endpoint.id == endpoint_id)
            .cloned()
        {
            self.settings.playback_output = mode;
            self.select_playback_endpoint(endpoint);
        }
    }

    pub fn view_playback_settings(&mut self, cx: &mut Context<Self>) -> Div {
        let palette = self.pal();
        let (options, current) = self.playback_output_options();

        let mut panel = widgets::panel(palette)
            .flex()
            .flex_col()
            .gap_2()
            .p(px(16.0))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.t("player_devices")),
            );
        if self.player.endpoints.is_empty() {
            let scanning = self.player.scanning.is_some();
            let status = self.t(if scanning {
                "player_scanning_outputs"
            } else {
                "player_device_missing"
            });
            if scanning {
                panel = panel.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_sm()
                        .text_color(rgb(palette.muted))
                        .child(widgets::spinner(palette.muted, 14.0))
                        .child(status),
                );
            } else {
                panel = panel
                    .child(div().text_sm().text_color(rgb(palette.muted)).child(status));
            }
        }
        panel = panel.child(widgets::dropdown_owned(
                cx,
                palette,
                "playback-output",
                &current,
                options,
                |this, _, _, key| {
                    this.apply_playback_output_key(key);
                },
        ));
        if !ASIO_AVAILABLE {
            panel = panel.child(
                div()
                    .text_sm()
                    .text_color(rgb(palette.muted))
                    .child(self.t("player_asio_unavailable")),
            );
        }
        if let Some(error) =
            self.player
                .error
                .as_ref()
                .or(self.player.player.snapshot().error.as_ref())
        {
            panel = panel.child(
                div()
                    .text_sm()
                    .text_color(rgb(palette.danger))
                    .child(error.clone()),
            );
        }
        let driver =
            asio_endpoint_driver(&self.settings.playback_endpoint_id).map(str::to_owned);
        let busy = self.player.asio_panel.is_some();
        let dsd = widgets::panel(palette)
            .flex()
            .relative()
            .flex_col()
            .gap_2()
            .p(px(16.0))
            .child(
                div()
                    .flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.t("dsd_title")),
                    )
                    .when_some(driver, |row, _driver| {
                        row.child(widgets::text_button(
                            "settings-asio-panel",
                            Some("cog-6-tooth"),
                            self.t("player_asio_panel"),
                            palette,
                            widgets::ButtonKind::Secondary,
                            busy,
                            cx,
                            Self::open_asio_panel,
                        ))
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(self.t("dsd_mode"))
                    .child(widgets::text_button(
                        "dsd-mode-dop",
                        None,
                        self.t("dsd_mode_dop"),
                        palette,
                        if self.settings.dsd_mode == "dop" {
                            widgets::ButtonKind::Selected
                        } else {
                            widgets::ButtonKind::Secondary
                        },
                        false,
                        cx,
                        |this, _, cx| {
                            this.set_dsd_mode("dop");
                            cx.notify();
                        },
                    ))
                    .child(widgets::text_button(
                        "dsd-mode-native",
                        None,
                        self.t("dsd_mode_native"),
                        palette,
                        if self.settings.dsd_mode == "native" {
                            widgets::ButtonKind::Selected
                        } else {
                            widgets::ButtonKind::Secondary
                        },
                        !ASIO_AVAILABLE,
                        cx,
                        |this, _, cx| {
                            this.set_dsd_mode("native");
                            cx.notify();
                        },
                    )),
            )
            .child(
                div()
                    .text_sm()
                    .child(format!(
                        "{}: {}",
                        self.t("dsd_fallback"),
                        self.t("dsd_fallback_error")
                    )),
            );
        let snapshot = self.player.player.snapshot();
        let current = snapshot
            .output
            .as_ref()
            .or(self.player.last_output.as_ref())
            .and_then(|output| {
            if output.source.dop {
                let rate = output.source.signal.rate;
                let dsd_rate = rate * 16;
                let base = if dsd_rate % 48_000 == 0 { 48_000 } else { 44_100 };
                return Some(format!(
                    "DoP DSD{} / {:.1} kHz",
                    dsd_rate / base,
                    rate as f64 / 1000.0
                ));
            }
            matches!(output.source.samples, SampleKind::Dsd).then(|| {
                let rate = output.source.signal.rate * 8;
                let base = if rate % 48_000 == 0 { 48_000 } else { 44_100 };
                format!(
                    "Native DSD{} / {:.1} kHz",
                    rate / base,
                    rate as f64 / 1000.0
                )
            })
        });
        let dsd = match current {
            Some(path) => dsd.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .child(format!("{}: {}", self.t("dsd_current"), path)),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(palette.muted))
                            .child(self.t("dsd_direct_path")),
                    ),
            ),
            None => dsd.child(
                div()
                    .text_sm()
                    .text_color(rgb(palette.muted))
                    .child(format!(
                        "{}: {}",
                        self.t("dsd_current"),
                        self.t("dsd_idle")
                    )),
            ),
        };
        let dsd = dsd.child(
            div()
                .flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_3()
                .pr(px(118.0))
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(palette.muted))
                        .child(self.t("player_asio_legal")),
                ),
        );
        // 100px logo 绝对定位到 DSD 卡片右下角，不参与底部文案行的高度计算。
        panel.child(dsd.child(
            div()
                .absolute()
                .bottom(px(8.0))
                .right(px(12.0))
                .child(crate::branding::asio_logo(100.0)),
        ))
    }
}

#[derive(Clone)]
struct LyricSecondaryRow {
    text: String,
    size: f32,
}

impl LyricSecondaryRow {
    fn advance(&self, scale: f32) -> f32 {
        (if self.size >= 15.0 { 20.0 } else { 18.0 }) * scale
    }
}

#[derive(Clone)]
struct LyricVisualRow {
    source: usize,
    start: usize,
    end: usize,
    text: String,
    secondaries: Vec<LyricSecondaryRow>,
}

fn wrap_plain_text(text: &str, max_chars: usize) -> Vec<String> {
    let text = text.trim();
    if text.is_empty() {
        return Vec::new();
    }
    let max_chars = max_chars.max(4);
    let total_chars = text.chars().count();
    if total_chars <= max_chars {
        return vec![text.to_owned()];
    }
    let row_count = (total_chars + max_chars - 1) / max_chars;
    let target = ((total_chars as f32) / row_count as f32).ceil() as usize;
    let mut rows = Vec::with_capacity(row_count);
    let mut remaining = text;
    while !remaining.is_empty() {
        let chars = remaining.chars().count();
        if chars <= target {
            let piece = remaining.trim();
            if !piece.is_empty() {
                rows.push(piece.to_owned());
            }
            break;
        }
        let mut cut = 0usize;
        let mut count = 0usize;
        let mut last_space = None;
        for (offset, ch) in remaining.char_indices() {
            if count >= target {
                break;
            }
            cut = offset + ch.len_utf8();
            count += 1;
            if ch.is_whitespace() {
                last_space = Some(cut);
            }
        }
        if let Some(space) = last_space {
            if space > 0 && space < remaining.len() {
                cut = space;
            }
        }
        let piece = remaining[..cut].trim();
        if !piece.is_empty() {
            rows.push(piece.to_owned());
        }
        remaining = remaining[cut..].trim_start();
    }
    rows
}

fn attach_secondaries(
    rows: &mut Vec<LyricVisualRow>,
    source: usize,
    line: &reprise_runtime::lyrics::LyricLine,
    max_chars: usize,
) {
    let Some(last) = rows.last_mut() else {
        return;
    };
    if last.source != source {
        return;
    }
    let translation_chars = ((max_chars as f32) * 18.0 / 15.0).floor() as usize;
    for text in wrap_plain_text(&line.translation, translation_chars) {
        last.secondaries.push(LyricSecondaryRow { text, size: 15.0 });
    }
    let transliteration_chars = ((max_chars as f32) * 18.0 / 13.0).floor() as usize;
    for text in wrap_plain_text(&line.transliteration, transliteration_chars) {
        last.secondaries.push(LyricSecondaryRow { text, size: 13.0 });
    }
}

fn row_secondaries_height(secondaries: &[LyricSecondaryRow], scale: f32) -> f32 {
    if secondaries.is_empty() {
        return 0.0;
    }
    (44.0 + secondaries.iter().map(|row| row.advance(1.0)).sum::<f32>() + 4.0) * scale
}

fn lyric_row_heights(
    rows: &[LyricVisualRow],
    line_focus: &[f32],
    scale: f32,
) -> Vec<f32> {
    let line_height = FS_LINE_HEIGHT * scale;
    let mut heights = Vec::with_capacity(rows.len());
    for row in rows {
        let focus = line_focus.get(row.source).copied().unwrap_or(0.0).clamp(0.0, 1.0);
        let extra = if row.secondaries.is_empty() || focus <= 0.0 {
            0.0
        } else {
            (row_secondaries_height(&row.secondaries, scale) - line_height).max(0.0) * focus
        };
        heights.push(line_height + extra);
    }
    heights
}

fn lyric_row_tops(heights: &[f32]) -> Vec<f32> {
    let mut tops = Vec::with_capacity(heights.len());
    let mut y = 0.0;
    for height in heights {
        tops.push(y);
        y += *height;
    }
    tops
}

fn push_trimmed_row(
    rows: &mut Vec<LyricVisualRow>,
    source: usize,
    text: &str,
    mut start: usize,
    mut end: usize,
) {
    while start < end {
        let Some(ch) = text[start..].chars().next() else {
            break;
        };
        if ch.is_whitespace() {
            start += ch.len_utf8();
        } else {
            break;
        }
    }
    while end > start {
        let Some(ch) = text[..end].chars().next_back() else {
            break;
        };
        if ch.is_whitespace() {
            end -= ch.len_utf8();
        } else {
            break;
        }
    }
    if start >= end {
        if !rows.last().is_some_and(|row| row.source == source) {
            rows.push(LyricVisualRow {
                source,
                start,
                end: start,
                text: String::new(),
                secondaries: Vec::new(),
            });
        }
        return;
    }
    rows.push(LyricVisualRow {
        source,
        start,
        end,
        text: text[start..end].to_owned(),
        secondaries: Vec::new(),
    });
}

fn wrap_lyric_lines(lyrics: &Lyrics, max_chars: usize) -> Vec<LyricVisualRow> {
    let max_chars = max_chars.max(4);
    let mut rows = Vec::new();
    let push_row = |rows: &mut Vec<LyricVisualRow>, source, start, end, text: &str| {
        rows.push(LyricVisualRow {
            source,
            start,
            end,
            text: text.to_owned(),
            secondaries: Vec::new(),
        });
    };
    for (source, line) in lyrics.lines.iter().enumerate() {
        let text = &line.text;
        if text.trim().is_empty() {
            push_row(&mut rows, source, 0, text.len(), text);
            attach_secondaries(&mut rows, source, line, max_chars);
            continue;
        }
        if !line.words.is_empty() {
            let mut row_start = 0usize;
            let mut row_end = 0usize;
            let mut chars = 0usize;
            for word in &line.words {
                let word_chars = word.text.chars().count();
                if chars > 0 && chars + word_chars > max_chars {
                    push_trimmed_row(&mut rows, source, text, row_start, row_end);
                    row_start = row_end;
                    chars = 0;
                }
                row_end += word.text.len();
                chars += word_chars;
            }
            if row_end > row_start {
                push_trimmed_row(&mut rows, source, text, row_start, row_end);
            }
            if !rows.last().is_some_and(|row| row.source == source) {
                push_row(&mut rows, source, 0, text.len(), text);
            }
            attach_secondaries(&mut rows, source, line, max_chars);
            continue;
        }
        let total_chars = text.chars().count();
        if total_chars <= max_chars {
            push_trimmed_row(&mut rows, source, text, 0, text.len());
            attach_secondaries(&mut rows, source, line, max_chars);
            continue;
        }
        let row_count = (total_chars + max_chars - 1) / max_chars;
        let target = ((total_chars as f32) / row_count as f32).ceil() as usize;
        let mut start = 0usize;
        let mut remaining_rows = row_count;
        while start < text.len() {
            let remaining_chars = text[start..].chars().count();
            if remaining_rows <= 1 || remaining_chars <= target {
                push_trimmed_row(&mut rows, source, text, start, text.len());
                break;
            }
            let mut cut = start;
            let mut chars = 0usize;
            let mut last_space = None;
            for (offset, ch) in text[start..].char_indices() {
                if chars >= target {
                    break;
                }
                cut = start + offset + ch.len_utf8();
                chars += 1;
                if ch.is_whitespace() {
                    last_space = Some(cut);
                }
            }
            if let Some(space) = last_space {
                if space > start && space < text.len() {
                    cut = space;
                }
            }
            push_trimmed_row(&mut rows, source, text, start, cut);
            let mut next = cut;
            while next < text.len() {
                let Some(ch) = text[next..].chars().next() else {
                    break;
                };
                if ch.is_whitespace() {
                    next += ch.len_utf8();
                } else {
                    break;
                }
            }
            start = next;
            remaining_rows = remaining_rows.saturating_sub(1);
        }
        if !rows.last().is_some_and(|row| row.source == source) {
            push_row(&mut rows, source, 0, text.len(), text);
        }
        attach_secondaries(&mut rows, source, line, max_chars);
    }
    rows
}

#[derive(Clone, Copy)]
enum WordVisualState {
    Future,
    Current(f32),
    Completed,
}

struct WordPaintItem {
    shape: ShapedLine,
    state: WordVisualState,
    y_offset: f32,
}

struct ShapedSecondary {
    shape: ShapedLine,
    height: f32,
    advance: f32,
}

struct LyricPaintItem {
    row_index: usize,
    row_height: f32,
    active: bool,
    align: TextAlign,
    base: Option<ShapedLine>,
    base_color: u32,
    secondaries: Vec<ShapedSecondary>,
    sweep_x: Option<f32>,
    words: Option<Vec<WordPaintItem>>,
}

fn fullscreen_palette() -> crate::Palette {
    crate::Palette {
        accent: 0xffffff,
        fg: 0xb8b8b8,
        ..crate::Palette::for_theme("dark")
    }
}

fn player_icon_button(
    id: &'static str,
    glyph: &'static str,
    label: &str,
    size: f32,
    active: bool,
    disabled: bool,
    palette: crate::Palette,
    cx: &mut Context<RepriseApp>,
    handler: fn(&mut RepriseApp, &mut Window, &mut Context<RepriseApp>),
) -> Stateful<Div> {
    let color = if active {
        palette.fg
    } else if disabled {
        palette.muted
    } else {
        palette.fg
    };
    let button = div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(26.0))
        .h(px(30.0))
        .flex_shrink_0()
        .rounded_sm()
        .child(crate::icons::icon(glyph, color, size));
    let button = widgets::attach_tooltip(button, label.to_owned(), palette);
    if disabled {
        button
    } else {
        widgets::click(
            button
                .cursor_pointer()
                .hover(move |style| style.bg(rgb(palette.card_hover))),
            cx,
            handler,
        )
    }
}

fn fmt_player_clock(ms: u64) -> String {
    let seconds = ms / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn fmt_player_time(ms: u64) -> String {
    let total_seconds = ms / 1000;
    format!("{}m{:02}s", total_seconds / 60, total_seconds % 60)
}

fn lyric_font(weight: FontWeight) -> Font {
    Font {
        family: "Inter".into(),
        fallbacks: Some(FontFallbacks::from_fonts(vec![
            "Microsoft YaHei UI".into(),
            "Microsoft YaHei".into(),
        ])),
        weight,
        ..Default::default()
    }
}

fn shape_lyric_text(
    text: SharedString,
    size: f32,
    weight: FontWeight,
    color: u32,
    window: &mut Window,
) -> ShapedLine {
    let font = lyric_font(weight);
    let run = TextRun {
        len: text.len(),
        font,
        color: rgba(color).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(text, px(size), std::slice::from_ref(&run), None)
}

/// 将扫亮边缘拆成多层前缀裁剪，逼近真实渐变（GPUI 无渐变遮罩）。
/// 第 k 层覆盖到 `edge - feather + feather*k/N`，alpha 取 255/k，
/// 重叠合成后残留不透明度恰好为 `(k-1)/N`，即从右到左线性变亮。
fn sweep_prefixes(edge: f32, feather: f32) -> impl Iterator<Item = (u32, f32)> {
    const STEPS: u32 = 10;
    (1..=STEPS).map(move |k| {
        let boundary = edge - feather + feather * (k as f32 / STEPS as f32);
        (0xffffff00 | (255 / k), boundary)
    })
}

fn lyrics_canvas(
    lyrics: Lyrics,
    rows: Vec<LyricVisualRow>,
    active: Option<usize>,
    // 未来行距离基准：用 display_active（间奏期间仍指向上一句），
    // 避免 highlight=None 时 distance 归零、下一句字号突降到最小档。
    distance_active: Option<usize>,
    focus: f32,
    scroll: f32,
    position_ms: u64,
    interlude: Option<(u64, u64)>,
    line_alphas: Vec<f32>,
    line_focus: Vec<f32>,
    pane_bounds: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    scale: f32,
) -> impl IntoElement {
    let row_heights = lyric_row_heights(&rows, &line_focus, scale);
    let row_tops = lyric_row_tops(&row_heights);
    let paint_tops = row_tops.clone();
    canvas(
        move |bounds, window, _cx| {
            pane_bounds.set(bounds);
            let height = f32::from(bounds.size.height);
            let active_font_size = (24.0 + 10.0 * focus.clamp(0.0, 1.0)) * scale;
            let mut agents: Vec<String> = Vec::new();
            for line in &lyrics.lines {
                if !line.agent.is_empty() && !agents.contains(&line.agent) {
                    agents.push(line.agent.clone());
                }
            }
            let mut items: Vec<LyricPaintItem> = Vec::new();
            for (row_index, row) in rows.iter().enumerate() {
                let row_top = -scroll + row_tops[row_index];
                let row_height = row_heights[row_index];
                if row_top + row_height < 0.0 || row_top > height {
                    continue;
                }
                let Some(line) = lyrics.lines.get(row.source) else {
                    let base = shape_lyric_text(
                        row.text.clone().into(),
                        13.0 * scale,
                        FontWeight::NORMAL,
                        0xffffff66,
                        window,
                    );
                    items.push(LyricPaintItem {
                        row_index,
                        row_height,
                        active: false,
                        align: TextAlign::Left,
                        base: Some(base),
                        base_color: 0xffffff66,
                        secondaries: Vec::new(),
                        sweep_x: None,
                        words: None,
                    });
                    continue;
                };
                let is_active = active == Some(row.source);
                let is_background = line.background;
                let highlight_active = is_active && !is_background;
                let align = if line.agent.is_empty() {
                    TextAlign::Left
                } else {
                    match agents.iter().position(|agent| *agent == line.agent) {
                        Some(1) => TextAlign::Right,
                        _ => TextAlign::Left,
                    }
                };
                let smooth_alpha = line_alphas.get(row.source).copied().unwrap_or(0.5);
                let is_future = !is_active
                    && line
                        .start_ms
                        .is_some_and(|start| start > position_ms);
                let base_color = if is_background {
                    let alpha = (smooth_alpha * 0.55 * 255.0) as u32;
                    0xffffff00 | alpha.min(255)
                } else if is_active {
                    0xffffff66
                } else if active.is_none() && !lyrics.timed {
                    0xffffffcc
                } else {
                    let alpha = (smooth_alpha.clamp(0.08, 1.0) * 255.0) as u32;
                    0xffffff00 | alpha.min(255)
                };
                let future_distance = distance_active
                    .map(|active| row.source.saturating_sub(active))
                    .unwrap_or(0);
                let row_focus = line_focus.get(row.source).copied().unwrap_or(0.0);
                let font_size = if is_background {
                    18.0 * scale
                } else if is_active {
                    active_font_size
                } else if is_future {
                    match future_distance {
                        1 => 21.0 * scale,
                        2 => 19.0 * scale,
                        _ => 17.5 * scale,
                    }
                } else {
                    // 进入间奏时随 line_focus 平滑回落，避免字号从 34 直接跳到 24。
                    (24.0 + 10.0 * row_focus) * scale
                };
                // 字重随 line_focus 连续插值（gpui FontWeight 是 f32），与字号同步平滑过渡
                let weight = if is_future {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight(400.0 + 300.0 * row_focus.clamp(0.0, 1.0))
                };
                let is_last_source_row = rows
                    .get(row_index + 1)
                    .is_none_or(|next| next.source != row.source);
                let mut secondaries = Vec::new();
                if highlight_active && is_last_source_row {
                    for secondary in &row.secondaries {
                        let (height, color) = if secondary.size >= 15.0 {
                            (20.0, 0xffffffaa)
                        } else {
                            (17.0, 0xffffff80)
                        };
                        secondaries.push(ShapedSecondary {
                            shape: shape_lyric_text(
                                secondary.text.clone().into(),
                                secondary.size * scale,
                                FontWeight::NORMAL,
                                color,
                                window,
                            ),
                            height: height * scale,
                            advance: secondary.advance(scale),
                        });
                    }
                }
                let mut word_items = None;
                let mut base = None;
                let mut sweep_x = None;
                if highlight_active && !line.words.is_empty() {
                    let mut built = Vec::new();
                    let mut offset = 0usize;
                    let mut covered = 0usize;
                    let mut valid = true;
                    for word in &line.words {
                        let wstart = offset;
                        let wend = offset + word.text.len();
                        offset = wend;
                        if wend <= row.start || wstart >= row.end {
                            continue;
                        }
                        if wstart < row.start || wend > row.end {
                            valid = false;
                            break;
                        }
                        let local_start = wstart - row.start;
                        let local_end = wend - row.start;
                        if local_end > row.text.len() {
                            valid = false;
                            break;
                        }
                        covered += local_end - local_start;
                        let text = row.text[local_start..local_end].to_owned();
                        let duration = word.end_ms.saturating_sub(word.start_ms);
                        let emphasis = if duration >= 700 { 1.0 } else { 0.55 };
                        let (state, scale, y_offset) = if position_ms >= word.end_ms {
                            (WordVisualState::Completed, 1.0, 0.0)
                        } else if position_ms < word.start_ms {
                            (WordVisualState::Future, 1.0, 0.0)
                        } else {
                            let progress = word.progress(position_ms);
                            let curve = (std::f32::consts::PI * progress).sin();
                            (
                                WordVisualState::Current(progress),
                                1.0 + 0.10 * emphasis * curve,
                                -5.0 * scale * emphasis * curve,
                            )
                        };
                        let shaped = shape_lyric_text(
                            text.into(),
                            active_font_size * scale,
                            weight,
                            0xffffffff,
                            window,
                        );
                        built.push(WordPaintItem {
                            shape: shaped,
                            state,
                            y_offset,
                        });
                    }
                    if valid && covered == row.text.len() && !built.is_empty() {
                        word_items = Some(built);
                    }
                }
                if word_items.is_none() {
                    let text: SharedString = row.text.clone().into();
                    let shaped = shape_lyric_text(text, font_size, weight, base_color, window);
                    if highlight_active {
                        sweep_x = Some(if !line.words.is_empty() {
                            let row_len = row.text.len();
                            let row_start_global = row.start;
                            let row_end_global = row.end;
                            let mut word_start = 0usize;
                            let mut word_end = 0usize;
                            let mut found = false;
                            let state = line.word_progress(position_ms);
                            if let Some((word_index, _)) = state {
                                let mut offset = 0usize;
                                for (index, word) in line.words.iter().enumerate() {
                                    if index == word_index {
                                        word_start = offset;
                                        word_end = offset + word.text.len();
                                        found = true;
                                        break;
                                    }
                                    offset += word.text.len();
                                }
                            }
                            let width = f32::from(shaped.width());
                            if !found {
                                0.0
                            } else if word_end <= row_start_global {
                                0.0
                            } else if word_start >= row_end_global {
                                width
                            } else {
                                let progress = state.map(|(_, progress)| progress).unwrap_or(1.0);
                                let local_start = word_start
                                    .saturating_sub(row_start_global)
                                    .min(row_len);
                                let local_end = word_end
                                    .saturating_sub(row_start_global)
                                    .min(row_len);
                                let xs = f32::from(shaped.x_for_index(local_start));
                                let xe = f32::from(shaped.x_for_index(local_end));
                                xs + (xe - xs) * progress
                            }
                        } else {
                            let progress = line.progress(position_ms);
                            let swept = progress * line.text.len() as f32;
                            let local_f = (swept - row.start as f32)
                                .clamp(0.0, row.text.len() as f32);
                            let mut lo = (local_f.floor() as usize).min(row.text.len());
                            while lo > 0 && !row.text.is_char_boundary(lo) {
                                lo -= 1;
                            }
                            let hi = if lo < row.text.len() {
                                lo + row.text[lo..]
                                    .chars()
                                    .next()
                                    .map_or(0, |ch| ch.len_utf8())
                            } else {
                                lo
                            };
                            let frac = if hi > lo {
                                ((local_f - lo as f32) / (hi - lo) as f32).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            let x_lo = f32::from(shaped.x_for_index(lo));
                            let x_hi = f32::from(shaped.x_for_index(hi));
                            x_lo + (x_hi - x_lo) * frac
                        });
                    }
                    base = Some(shaped);
                }
                items.push(LyricPaintItem {
                    row_index,
                    row_height,
                    active: highlight_active,
                    align,
                    base,
                    base_color,
                    secondaries,
                    sweep_x,
                    words: word_items,
                });
            }
            items
        },
        move |bounds, items, window, cx| {
            let line_height = px(FS_LINE_HEIGHT * scale);
            let content_left = bounds.left() + px(28.0 * scale);
            let content_width = (bounds.size.width - px(56.0 * scale)).max(px(40.0 * scale));
            let width = f32::from(content_width);
            for item in items {
                let y = bounds.top() + px(paint_tops[item.row_index] - scroll);
                let row_height = px(item.row_height);
                if y + row_height <= bounds.top() || y >= bounds.bottom() {
                    continue;
                }
                let has_words = item.words.is_some();
                let main_height = if item.active && (!item.secondaries.is_empty() || has_words) {
                    px(48.0 * scale)
                } else {
                    line_height
                };
                if let Some(words) = &item.words {
                    let total: f32 = words.iter().map(|word| f32::from(word.shape.width())).sum();
                    let mut cursor = match item.align {
                        TextAlign::Left => 0.0,
                        TextAlign::Right => width - total,
                        _ => (width - total) * 0.5,
                    };
                    for word in words {
                        let w = f32::from(word.shape.width());
                        let origin = point(content_left + px(cursor), y + px(word.y_offset));
                        let paint_word = |window: &mut Window,
                                          cx: &mut App,
                                          color: u32,
                                          clip: Option<f32>| {
                            let run = DecorationRun {
                                len: word.shape.len() as u32,
                                color: rgba(color).into(),
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            };
                            let runs = [run];
                            if let Some(clip) = clip {
                                let clip = clip.max(0.0);
                                if clip <= 0.0 {
                                    return;
                                }
                                let mask = Bounds::new(origin, size(px(clip), main_height));
                                window.with_content_mask(
                                    Some(ContentMask { bounds: mask }),
                                    |window| {
                                        let _ = gpui::LineLayout::paint(
                                            &word.shape,
                                            origin,
                                            main_height,
                                            TextAlign::Left,
                                            Some(px(w)),
                                            &runs,
                                            window,
                                            cx,
                                        );
                                    },
                                );
                            } else {
                                let _ = gpui::LineLayout::paint(
                                    &word.shape,
                                    origin,
                                    main_height,
                                    TextAlign::Left,
                                    Some(px(w)),
                                    &runs,
                                    window,
                                    cx,
                                );
                            }
                        };
                        match word.state {
                            WordVisualState::Future => {
                                paint_word(window, cx, item.base_color, None);
                            }
                            WordVisualState::Completed => {
                                paint_word(window, cx, 0xffffffff, None);
                            }
                            WordVisualState::Current(progress) => {
                                paint_word(window, cx, item.base_color, None);
                                let edge = progress * w;
                                let feather = (w * 0.35).clamp(4.0 * scale, 18.0 * scale);
                                for (color, boundary) in sweep_prefixes(edge, feather) {
                                    paint_word(window, cx, color, Some(boundary));
                                }
                            }
                        }
                        cursor += w;
                    }
                } else if let Some(base) = &item.base {
                    let origin = point(content_left, y);
                    let base_width = f32::from(base.width());
                    let text_left = match item.align {
                        TextAlign::Left => 0.0,
                        TextAlign::Right => width - base_width,
                        _ => (width - base_width) * 0.5,
                    };
                    let paint_layout = |window: &mut Window,
                                        cx: &mut App,
                                        color: u32,
                                        clip: Option<f32>| {
                        let run = DecorationRun {
                            len: base.len() as u32,
                            color: rgba(color).into(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let runs = [run];
                        if let Some(clip) = clip {
                            let clip = clip.max(0.0);
                            if clip <= 0.0 {
                                return;
                            }
                            let mask = Bounds::new(origin, size(px(clip), main_height));
                            window.with_content_mask(
                                Some(ContentMask { bounds: mask }),
                                |window| {
                                    let _ = gpui::LineLayout::paint(
                                        base,
                                        origin,
                                        main_height,
                                        item.align,
                                        Some(content_width),
                                        &runs,
                                        window,
                                        cx,
                                    );
                                },
                            );
                        } else {
                            let _ = gpui::LineLayout::paint(
                                base,
                                origin,
                                main_height,
                                item.align,
                                Some(content_width),
                                &runs,
                                window,
                                cx,
                            );
                        }
                    };
                    paint_layout(window, cx, item.base_color, None);
                    if item.active {
                        if let Some(sweep_x) = item.sweep_x {
                            let edge = (text_left + sweep_x).max(0.0);
                            let feather = 20.0_f32 * scale;
                            for (color, boundary) in sweep_prefixes(edge, feather) {
                                paint_layout(window, cx, color, Some(boundary));
                            }
                        }
                    }
                }
                let mut secondary_y = 44.0 * scale;
                for secondary in &item.secondaries {
                    let _ = secondary.shape.paint(
                        point(content_left, y + px(secondary_y)),
                        px(secondary.height),
                        item.align,
                        Some(content_width),
                        window,
                        cx,
                    );
                    secondary_y += secondary.advance;
                }
            }
            if let Some((start, end)) = interlude {
                // 呼吸点提前约 2.2s 淡入（真机实测偏好），淡入拉长更柔和
                let appear_start = start.saturating_sub(2_200);
                if position_ms >= appear_start && position_ms < end {
                    let center_y = bounds.top() + bounds.size.height * 0.5;
                    let smooth = |t: f32| {
                        let t = t.clamp(0.0, 1.0);
                        t * t * (3.0 - 2.0 * t)
                    };
                    let fade_in = smooth((position_ms.saturating_sub(appear_start) as f32) / 2_200.0);
                    let fade_out = smooth((end.saturating_sub(position_ms) as f32) / 350.0);
                    let fade = fade_in * fade_out;
                    let elapsed = position_ms.saturating_sub(appear_start) as f32 / 1000.0;
                    for index in 0..3u64 {
                        let phase = elapsed * 3.6 - index as f32 * 0.7;
                        let breath = (phase.sin() * 0.5 + 0.5).powf(1.4);
                        let alpha = ((0.32 + 0.58 * breath) * fade * 255.0).min(255.0) as u32;
                        let color = (0xffffff00u32) | alpha;
                        let dot = Bounds::new(
                            point(
                                content_left + px((8.0 + index as f32 * 20.0) * scale),
                                center_y - px(4.0 * scale),
                            ),
                            size(px(8.0 * scale), px(8.0 * scale)),
                        );
                        window.paint_quad(fill(dot, rgba(color)).corner_radii(px(4.0 * scale)));
                    }
                }
            }
        },
    )
    .absolute()
    .inset_0()
}

fn fullscreen_progress_slider(
    fraction: f32,
    seekable: Option<u64>,
    scale: f32,
    cx: &mut Context<RepriseApp>,
    preview: impl Fn(&mut RepriseApp, f32) + 'static,
    commit: impl Fn(&mut RepriseApp, f32) + 'static,
) -> Stateful<Div> {
    let bounds = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
    let measure = bounds.clone();
    let enabled = seekable.is_some();
    let preview = std::rc::Rc::new(preview);
    let commit = std::rc::Rc::new(commit);
    let fraction_at = |track: Bounds<Pixels>, x: Pixels| {
        let width = f32::from(track.size.width);
        if width > 0.0 {
            (f32::from(x - track.origin.x) / width).clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    let move_listener = {
        let preview = preview.clone();
        let bounds = bounds.clone();
        cx.listener(move |this: &mut RepriseApp, event: &MouseMoveEvent, window, cx| {
            if this.player.fs_progress_drag.is_some() {
                if event.pressed_button == Some(MouseButton::Left) && window.is_window_active() {
                    let fraction = fraction_at(bounds.get(), event.position.x);
                    preview(this, fraction);
                } else {
                    this.player.fs_progress_drag = None;
                }
                cx.notify();
            }
        })
    };
    let up_listener = {
        let commit = commit.clone();
        cx.listener(move |this: &mut RepriseApp, event: &MouseUpEvent, _, cx| {
            if event.button == MouseButton::Left {
                if let Some(fraction) = this.player.fs_progress_drag.take() {
                    commit(this, fraction);
                    cx.stop_propagation();
                    cx.notify();
                }
            }
        })
    };
    let measure_bounds = bounds;
    div()
        .id("fullscreen-progress")
        .relative()
        .w_full()
        .h(px(20.0 * scale))
        .flex_shrink_0()
        .flex()
        .items_center()
        .when(enabled, |el| el.cursor_pointer())
        .child(
            div()
                .relative()
                .w_full()
                .h(px(4.0 * scale))
                .rounded_full()
                .bg(rgba(0xffffff33))
                .child(
                    div()
                        .w(relative(fraction))
                        .h_full()
                        .rounded_full()
                        .bg(rgb(0xffffffee)),
                ),
        )
        .child(
            canvas(
                move |track, _, _| measure_bounds.set(track),
                move |_, _, window, _| {
                    if enabled {
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture {
                                move_listener(event, window, cx);
                            }
                        });
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture {
                                up_listener(event, window, cx);
                            }
                        });
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                if seekable.is_some() {
                    let fraction = fraction_at(measure.get(), event.position.x);
                    this.player.fs_progress_drag = Some(fraction);
                    preview(this, fraction);
                    cx.stop_propagation();
                    cx.notify();
                }
            }),
        )
}

fn fs_seed_from_key(key: &str) -> u32 {
    let mut hash = 0x811c_9dc5u32;
    for byte in key.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

fn pack_rgb(color: [u8; 3]) -> u32 {
    (u32::from(color[0]) << 16) | (u32::from(color[1]) << 8) | u32::from(color[2])
}

fn mix_rgb(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let mix = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    [mix(a[0], b[0]), mix(a[1], b[1]), mix(a[2], b[2])]
}

fn player_slider(
    id: &'static str,
    fraction: f32,
    thumb: bool,
    enabled: bool,
    palette: crate::Palette,
    cx: &mut Context<RepriseApp>,
    change: impl Fn(&mut RepriseApp, f32) + 'static,
) -> Stateful<Div> {
    let bounds = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
    let measure = bounds.clone();
    let apply = move |this: &mut RepriseApp, track: Bounds<Pixels>, x: Pixels| {
        let width = f32::from(track.size.width);
        if width > 0.0 {
            change(
                this,
                (f32::from(x - track.origin.x) / width).clamp(0.0, 1.0),
            );
        }
    };
    let apply = std::rc::Rc::new(apply);
    let fraction_at = |track: Bounds<Pixels>, x: Pixels| -> Option<f32> {
        let width = f32::from(track.size.width);
        (width > 0.0).then(|| (f32::from(x - track.origin.x) / width).clamp(0.0, 1.0))
    };
    let move_slider = {
        let apply = apply.clone();
        cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
            if thumb && this.player.volume_drag_start.is_some() {
                if event.pressed_button == Some(MouseButton::Left) && window.is_window_active() {
                    apply(this, measure.get(), event.position.x);
                } else {
                    this.finish_volume_drag();
                }
                cx.notify();
            } else if !thumb && this.player.progress_drag.is_some() {
                if event.pressed_button == Some(MouseButton::Left) && window.is_window_active() {
                    this.player.progress_drag = fraction_at(measure.get(), event.position.x);
                } else {
                    this.player.progress_drag = None;
                }
                cx.notify();
            }
        })
    };
    let release_slider = {
        let track = bounds.clone();
        let apply = apply.clone();
        cx.listener(move |this, event: &MouseUpEvent, _, cx| {
            if thumb && this.player.volume_drag_start.is_some() && event.button == MouseButton::Left {
                apply(this, track.get(), event.position.x);
                this.finish_volume_drag();
                cx.stop_propagation();
                cx.notify();
            } else if !thumb && this.player.progress_drag.is_some() && event.button == MouseButton::Left {
                apply(this, track.get(), event.position.x);
                this.player.progress_drag = None;
                cx.stop_propagation();
                cx.notify();
            }
        })
    };
    let measure = bounds.clone();
    div()
        .id(id)
        .relative()
        .h(px(if thumb { 24.0 } else { 7.0 }))
        .flex_shrink_0()
        .flex()
        .items_center()
        .when(!thumb, |el| el.items_end())
        .when(thumb, |el| el.px(px(6.0)).occlude())
        .when(enabled, |el| el.cursor_pointer())
        .child(
            div()
                .relative()
                .w_full()
                .h(px(3.0))
                .bg(rgb(palette.border))
                .child(div().w(relative(fraction)).h_full().bg(rgb(palette.muted)))
                .when(thumb, |el| {
                    el.rounded_full().child(
                        div()
                            .absolute()
                            .left(relative(fraction))
                            .top(px(-4.0))
                            .ml(px(-5.5))
                            .size(px(11.0))
                            .rounded_full()
                            .border_1()
                            .border_color(rgb(palette.muted))
                            .bg(rgb(palette.card_hover)),
                    )
                })
                .child(
                    canvas(
                        move |bounds, _, _| measure.set(bounds),
                        move |_, _, window, _| {
                            window.on_mouse_event(
                                move |event: &MouseMoveEvent, phase, window, cx| {
                                    if phase == DispatchPhase::Capture {
                                        move_slider(event, window, cx);
                                    }
                                },
                            );
                            window.on_mouse_event(
                                move |event: &MouseUpEvent, phase, window, cx| {
                                    if phase == DispatchPhase::Capture {
                                        release_slider(event, window, cx);
                                    }
                                },
                            );
                        },
                    )
                    .absolute()
                    .inset_0(),
                ),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                if enabled {
                    if thumb {
                        this.player.volume_drag_start = Some(this.settings.playback_volume);
                        apply(this, bounds.get(), event.position.x);
                    } else {
                        // 进度条拖动期间只预览位置，松手时才 seek（避免每帧重建播放线程）。
                        this.player.progress_drag = fraction_at(bounds.get(), event.position.x);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
            }),
        )
}

impl RepriseApp {
    fn set_playback_volume(&mut self, volume: u8) {
        if volume == 0 && self.settings.playback_volume > 0 {
            self.player.last_audible_volume = Some(self.settings.playback_volume);
        }
        self.settings.playback_volume = volume;
    }

    fn finish_volume_drag(&mut self) {
        let Some(previous) = self.player.volume_drag_start.take() else {
            return;
        };
        if self.settings.playback_volume == 0 && previous > 0 {
            self.player.last_audible_volume = Some(previous);
        }
        if previous != self.settings.playback_volume {
            self.save_playback_settings();
        }
    }
}
