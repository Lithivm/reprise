use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
};

use gpui::prelude::FluentBuilder;
use gpui::*;
use reprise_runtime::player::{
    Endpoint, OutputError, OutputMode, OutputReason, Player, QueueTrack, RepeatMode, list_endpoints,
};

use crate::{RepriseApp, settings::CONFIG_PATH, widgets};

type Endpoints = Result<(Vec<Endpoint>, Option<String>), OutputError>;

#[derive(Clone)]
pub struct PlayerTrackInfo {
    pub subtitle: String,
    pub cover: Option<Arc<Image>>,
}

#[derive(Default)]
pub struct PlayerUi {
    player: Player,
    track_info: HashMap<PathBuf, PlayerTrackInfo>,
    endpoints: Vec<Endpoint>,
    scanning: Option<mpsc::Receiver<Endpoints>>,
    error: Option<String>,
    initial_track: Option<(Arc<[QueueTrack]>, usize)>,
    details_open: bool,
    queue_open: bool,
    volume_drag_start: Option<u8>,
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
        self.player.details_open = false;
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
        if self.settings.playback_endpoint_id.is_empty() {
            self.player.initial_track = Some((queue, index));
            self.scan_player_endpoints();
        } else {
            self.player.player.play(queue, index);
        }
        cx.notify();
    }

    fn scan_player_endpoints(&mut self) {
        if self.player.scanning.is_none() {
            let (tx, rx) = mpsc::sync_channel(1);
            std::thread::spawn(move || {
                let _ = tx.send(list_endpoints());
            });
            self.player.scanning = Some(rx);
        }
    }

    fn select_playback_endpoint(&mut self, endpoint: Endpoint) {
        self.settings.playback_endpoint_id = endpoint.id;
        self.settings.playback_endpoint_name = endpoint.name;
        self.save_playback_settings();
        self.player.player.reopen_output();
    }

    fn save_playback_settings(&mut self) {
        self.editing.playback_endpoint_id = self.settings.playback_endpoint_id.clone();
        self.editing.playback_endpoint_name = self.settings.playback_endpoint_name.clone();
        self.editing.playback_shared = self.settings.playback_shared;
        self.editing.playback_volume = self.settings.playback_volume;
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
                let track = self.player.initial_track.take();
                match result {
                    Ok((endpoints, default)) => {
                        if self.settings.playback_endpoint_id.is_empty() {
                            if let Some(endpoint) = endpoints
                                .iter()
                                .find(|endpoint| Some(&endpoint.id) == default.as_ref())
                            {
                                self.select_playback_endpoint(endpoint.clone());
                            }
                        }
                        self.player.endpoints = endpoints;
                        if let Some((queue, index)) = track {
                            if self.settings.playback_endpoint_id.is_empty() {
                                self.player.error = Some(self.t("player_device_missing").into());
                            } else {
                                self.player.player.play(queue, index);
                            }
                        }
                    }
                    Err(error) => self.player.error = Some(error.to_string()),
                }
            }
        }
        self.player.player.update(
            &self.settings.playback_endpoint_id,
            self.settings.playback_shared,
            self.settings.playback_volume,
        );
        self.player.scanning.is_some() || self.player.player.busy()
    }

    pub fn view_player(&self, cx: &mut Context<Self>) -> Div {
        let palette = self.pal();
        let player = &self.player.player;
        let snapshot = player.snapshot();
        let paused = player.paused();
        let busy = player.busy();
        let current = self
            .player
            .initial_track
            .as_ref()
            .map(|(tracks, index)| &tracks[*index])
            .or_else(|| player.current());
        let info = current.and_then(|track| self.player.track_info.get(&track.path));
        let title =
            current.map_or_else(|| self.t("player_idle").into(), |track| track.title.clone());
        let subtitle = self
            .player
            .error
            .as_ref()
            .or(snapshot.error.as_ref())
            .or_else(|| info.map(|info| &info.subtitle));
        let duration = snapshot.duration.filter(|duration| *duration > 0);
        let seekable = duration.filter(|_| busy || paused);
        let progress = duration.map_or(0.0, |duration| {
            (snapshot.position as f32 / duration as f32).min(1.0)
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
        .left_0()
        .right_0();

        let cover = div()
            .size(px(30.0))
            .flex_shrink_0()
            .rounded_sm()
            .overflow_hidden()
            .border_1()
            .border_color(rgb(palette.control_border()))
            .bg(rgb(palette.card))
            .flex()
            .items_center()
            .justify_center();
        let cover = match info.and_then(|info| info.cover.as_ref()) {
            Some(image) => cover.child(img(image.clone()).size_full().object_fit(ObjectFit::Cover)),
            None => cover.child(crate::icons::icon("musical-note", palette.muted, 17.0)),
        };
        let now_playing = div()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .gap_2()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .bg(rgb(palette.card_hover))
            .px(px(5.0))
            .pb(px(3.0))
            .child(cover)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .min_w_0()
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
                    }),
            )
            .child(track_bar);
        let button =
            |id,
             glyph,
             label,
             size,
             active,
             disabled,
             cx: &mut Context<Self>,
             handler: fn(&mut Self, &mut Window, &mut Context<Self>)| {
                let color = if active {
                    palette.focus_accent()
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
                let button = widgets::attach_tooltip(button, label, palette);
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
            };
        let repeat = player.repeat();
        let transport = div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .child(button(
                "player-shuffle",
                "player-shuffle",
                self.t("player_shuffle"),
                15.0,
                player.shuffle_enabled(),
                false,
                cx,
                |this, _, cx| {
                    this.player.player.toggle_shuffle();
                    cx.notify();
                },
            ))
            .child(button(
                "player-prev",
                "player-previous",
                self.t("player_previous"),
                19.0,
                false,
                !player.can_step(-1),
                cx,
                |this, _, cx| {
                    this.player.player.step(-1);
                    cx.notify();
                },
            ))
            .child(button(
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
            .child(button(
                "player-next",
                "player-next",
                self.t("player_next"),
                19.0,
                false,
                !player.can_step(1),
                cx,
                |this, _, cx| {
                    this.player.player.step(1);
                    cx.notify();
                },
            ))
            .child(button(
                "player-repeat",
                if repeat == RepeatMode::One {
                    "player-repeat-one"
                } else {
                    "player-repeat"
                },
                self.t(match repeat {
                    RepeatMode::Off => "player_repeat_off",
                    RepeatMode::All => "player_repeat_all",
                    RepeatMode::One => "player_repeat_one",
                }),
                15.0,
                repeat != RepeatMode::Off,
                false,
                cx,
                |this, _, cx| {
                    this.player.player.cycle_repeat();
                    cx.notify();
                },
            ));
        let volume = player_slider(
            "player-volume-slider",
            f32::from(self.settings.playback_volume) / 100.0,
            true,
            true,
            palette,
            cx,
            |this, fraction| {
                this.settings.playback_volume = (fraction * 100.0).round() as u8;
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
            .child(button(
                "player-details",
                "player-volume",
                self.t("player_details"),
                16.0,
                self.player.details_open,
                false,
                cx,
                |this, _, cx| {
                    this.player.details_open = !this.player.details_open;
                    this.player.queue_open = false;
                    if this.player.details_open {
                        this.scan_player_endpoints();
                    }
                    cx.notify();
                },
            ))
            .child(volume)
            .child(drag_space())
            .child(button(
                "player-queue",
                "queue-list",
                self.t("player_queue"),
                17.0,
                self.player.queue_open,
                false,
                cx,
                |this, _, cx| {
                    this.player.queue_open = !this.player.queue_open;
                    this.player.details_open = false;
                    cx.notify();
                },
            ))
            .child(drag_space())
    }

    pub fn view_player_panel(&self, cx: &mut Context<Self>) -> Option<Div> {
        let panel = if self.player.queue_open {
            self.view_playback_queue(cx)
        } else if self.player.details_open {
            self.view_player_details(cx)
        } else {
            return None;
        };
        let palette = self.pal();
        Some(
            div()
                .absolute()
                .top(px(crate::TITLEBAR_HEIGHT + 4.0))
                .right(px(8.0))
                .w(px(420.0))
                .max_w(relative(0.95))
                .occlude()
                .rounded_md()
                .border_1()
                .border_color(rgb(palette.border))
                .bg(rgb(palette.card))
                .shadow_lg()
                .child(panel),
        )
    }

    fn view_playback_queue(&self, cx: &mut Context<Self>) -> Div {
        let palette = self.pal();
        let tracks = self.player.player.queue();
        let selected = self.player.player.selected();
        let mut rows = widgets::scroll("player-queue-list").max_h(px(180.0));
        for (index, track) in tracks.iter().enumerate() {
            let up = widgets::icon_button(
                ("player-queue-up", index),
                "chevron-up",
                self.t("player_queue_up"),
                palette,
                false,
                index == 0,
                cx,
                move |this, _, cx| {
                    this.player
                        .player
                        .move_track(index, index.saturating_sub(1));
                    cx.notify();
                },
            );
            let down = widgets::icon_button(
                ("player-queue-down", index),
                "chevron-down",
                self.t("player_queue_down"),
                palette,
                false,
                index + 1 == tracks.len(),
                cx,
                move |this, _, cx| {
                    this.player.player.move_track(index, index + 1);
                    cx.notify();
                },
            );
            let remove = widgets::icon_button(
                ("player-queue-remove", index),
                "x-mark",
                self.t("player_queue_remove"),
                palette,
                false,
                false,
                cx,
                move |this, _, cx| {
                    this.player.player.remove(index);
                    cx.notify();
                },
            );
            let play = widgets::icon_button(
                ("player-queue-play", index),
                "player-play",
                self.t("player_play"),
                palette,
                selected == Some(index),
                false,
                cx,
                move |this, _, cx| {
                    this.activate_queue_track(index);
                    cx.notify();
                },
            );
            rows = rows.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px(px(4.0))
                    .when(selected == Some(index), |el| {
                        el.bg(rgb(palette.accent_soft))
                    })
                    .child(play)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(track.title.clone()),
                    )
                    .child(up)
                    .child(down)
                    .child(remove),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .px(px(14.0))
            .py(px(7.0))
            .when(tracks.is_empty(), |el| {
                el.child(div().text_sm().child(self.t("player_queue_empty")))
            })
            .child(rows)
    }

    fn activate_queue_track(&mut self, index: usize) {
        if self.settings.playback_endpoint_id.is_empty() {
            self.player.initial_track = Some((self.player.player.queue().to_vec().into(), index));
            self.scan_player_endpoints();
        } else {
            self.player.player.select(index);
        }
    }

    fn view_player_details(&self, cx: &mut Context<Self>) -> Div {
        let palette = self.pal();
        let paused = self.player.player.paused();
        let busy = self.player.player.busy();
        let snapshot = self.player.player.snapshot();
        let path = snapshot.output.as_ref();
        let rate = path.map(|path| path.source.signal.rate).unwrap_or(0);
        let diagnostics = path.map(|path| {
            let mode = match path.mode {
                OutputMode::Exclusive => self.t("player_exclusive"),
                OutputMode::Shared => self.t("player_shared"),
            };
            let mut format = format!("{mode} · {rate} Hz");
            if let Some(mix_rate) = path.shared_mix_rate.filter(|mix_rate| *mix_rate != rate) {
                format.push_str(&format!(" → {mix_rate} Hz"));
            }
            if let Some(reason) = path.fallback {
                format.push_str(&format!(" · {reason}"));
            }
            if snapshot.active && path.bit_perfect(snapshot.volume) {
                format.push_str(" · bit-perfect");
            }
            for reason in path.reasons(snapshot.volume) {
                let key = match reason {
                    OutputReason::SharedMode => continue,
                    OutputReason::LossySource => "player_lossy",
                    OutputReason::VolumeApplied => "player_volume_applied",
                    OutputReason::Resampled => "player_resampled",
                    OutputReason::SampleFormatConverted => "player_sample_converted",
                    OutputReason::BitDepthConverted => "player_bits_converted",
                    OutputReason::ChannelMapped => "player_channels_mapped",
                };
                format.push_str(" · ");
                format.push_str(self.t(key));
            }
            format
        });
        let button =
            |id,
             label: SharedString,
             disabled,
             cx: &mut Context<Self>,
             handler: fn(&mut Self, &mut Window, &mut Context<Self>)| {
                widgets::text_button(
                    id,
                    None,
                    label,
                    palette,
                    widgets::ButtonKind::Secondary,
                    disabled,
                    cx,
                    handler,
                )
            };
        let mut controls = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(button(
                "player-stop",
                self.t("player_stop").into(),
                !busy && !paused,
                cx,
                |this, _, cx| {
                    this.player.player.stop();
                    cx.notify();
                },
            ))
            .child(button(
                "player-back",
                "−5 s".into(),
                rate == 0 || (!busy && !paused),
                cx,
                |this, _, cx| {
                    let snapshot = this.player.player.snapshot();
                    if let Some(output) = &snapshot.output {
                        this.player.player.seek(
                            snapshot
                                .position
                                .saturating_sub(u64::from(output.source.signal.rate) * 5),
                        );
                    }
                    cx.notify();
                },
            ))
            .child(button(
                "player-forward",
                "+5 s".into(),
                rate == 0 || (!busy && !paused),
                cx,
                |this, _, cx| {
                    let snapshot = this.player.player.snapshot();
                    if let Some(output) = &snapshot.output {
                        this.player.player.seek(
                            snapshot
                                .position
                                .saturating_add(u64::from(output.source.signal.rate) * 5),
                        );
                    }
                    cx.notify();
                },
            ))
            .child(button(
                "player-devices",
                self.t("player_devices").into(),
                self.player.scanning.is_some(),
                cx,
                |this, _, cx| {
                    this.scan_player_endpoints();
                    cx.notify();
                },
            ))
            .child(button(
                "player-shared",
                self.t(if self.settings.playback_shared {
                    "player_shared_allowed"
                } else {
                    "player_exclusive_only"
                })
                .into(),
                false,
                cx,
                |this, _, cx| {
                    this.settings.playback_shared = !this.settings.playback_shared;
                    this.save_playback_settings();
                    cx.notify();
                },
            ));
        let mut endpoints = div().flex().flex_wrap().gap_2();
        for endpoint in &self.player.endpoints {
            let endpoint = endpoint.clone();
            endpoints = endpoints.child(widgets::text_button(
                SharedString::from(format!("player-device-{}", endpoint.id)),
                None,
                endpoint.name.clone(),
                palette,
                if endpoint.id == self.settings.playback_endpoint_id {
                    widgets::ButtonKind::Primary
                } else {
                    widgets::ButtonKind::Secondary
                },
                false,
                cx,
                move |this, _, cx| {
                    this.select_playback_endpoint(endpoint.clone());
                    cx.notify();
                },
            ));
        }
        controls = controls
            .child(button(
                "player-volume-down",
                "−".into(),
                self.settings.playback_volume == 0,
                cx,
                |this, _, cx| {
                    this.settings.playback_volume = this.settings.playback_volume.saturating_sub(5);
                    this.save_playback_settings();
                    cx.notify();
                },
            ))
            .child(format!("{}%", self.settings.playback_volume))
            .child(button(
                "player-volume-up",
                "+".into(),
                self.settings.playback_volume == 100,
                cx,
                |this, _, cx| {
                    this.settings.playback_volume = (this.settings.playback_volume + 5).min(100);
                    this.save_playback_settings();
                    cx.notify();
                },
            ));
        let mut footer = div()
            .flex()
            .flex_col()
            .gap_2()
            .flex_shrink_0()
            .px(px(16.0))
            .py(px(8.0))
            .border_t_1()
            .border_color(rgb(palette.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().truncate().child(
                            self.player
                                .player
                                .current()
                                .map_or("", |track| track.title.as_str())
                                .to_owned(),
                        ),
                    )
                    .child(self.settings.playback_endpoint_name.clone()),
            );
        if let Some(diagnostics) = diagnostics {
            footer = footer.child(format!(
                "{diagnostics} · {} {}",
                self.t("player_underruns"),
                snapshot.underruns
            ));
        }
        if let Some(error) = self.player.error.as_ref().or(snapshot.error.as_ref()) {
            footer = footer.child(div().text_sm().child(error.clone()));
        }
        footer.child(controls).child(endpoints)
    }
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
    let move_slider = {
        let apply = apply.clone();
        cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
            if this.player.volume_drag_start.is_some() {
                if event.pressed_button == Some(MouseButton::Left) && window.is_window_active() {
                    apply(this, measure.get(), event.position.x);
                } else {
                    this.finish_volume_drag();
                }
                cx.notify();
            }
        })
    };
    let release_slider = {
        let track = bounds.clone();
        let apply = apply.clone();
        cx.listener(move |this, event: &MouseUpEvent, _, cx| {
            if this.player.volume_drag_start.is_some() && event.button == MouseButton::Left {
                apply(this, track.get(), event.position.x);
                this.finish_volume_drag();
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
                }),
        )
        .child(
            canvas(
                move |bounds, _, _| measure.set(bounds),
                move |_, _, window, _| {
                    if thumb {
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture {
                                move_slider(event, window, cx);
                            }
                        });
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture {
                                release_slider(event, window, cx);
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
                if enabled {
                    if thumb {
                        this.player.volume_drag_start = Some(this.settings.playback_volume);
                    }
                    apply(this, bounds.get(), event.position.x);
                    cx.stop_propagation();
                    cx.notify();
                }
            }),
        )
}

impl RepriseApp {
    fn finish_volume_drag(&mut self) {
        if self.player.volume_drag_start.take() != Some(self.settings.playback_volume) {
            self.save_playback_settings();
        }
    }
}
