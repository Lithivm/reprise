use std::{
    path::Path,
    sync::{Arc, mpsc},
};

use gpui::prelude::FluentBuilder;
use gpui::*;
use reprise_runtime::player::{
    Endpoint, OutputError, OutputMode, OutputReason, Player, QueueTrack, RepeatMode, list_endpoints,
};

use crate::{RepriseApp, settings::CONFIG_PATH, widgets};

type Endpoints = Result<(Vec<Endpoint>, Option<String>), OutputError>;

#[derive(Default)]
pub struct PlayerUi {
    player: Player,
    title: String,
    cover: Option<Arc<Image>>,
    endpoints: Vec<Endpoint>,
    scanning: Option<mpsc::Receiver<Endpoints>>,
    error: Option<String>,
    initial_track: Option<(Arc<[QueueTrack]>, usize)>,
    details_open: bool,
    queue_open: bool,
}

impl RepriseApp {
    pub fn enqueue_library_track(&mut self, track: QueueTrack, cx: &mut Context<Self>) {
        self.player.player.enqueue(track);
        self.player.queue_open = true;
        cx.notify();
    }

    pub fn play_library_track(
        &mut self,
        queue: Arc<[QueueTrack]>,
        index: usize,
        cover: Option<Arc<Image>>,
        cx: &mut Context<Self>,
    ) {
        self.player.title = queue[index].title.clone();
        self.player.cover = cover;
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
        if let Some(track) = self.player.player.current() {
            self.player.title.clone_from(&track.title);
        }
        self.player.scanning.is_some() || self.player.player.busy()
    }

    pub fn view_player(&self, cx: &mut Context<Self>) -> Div {
        let palette = self.pal();
        let player = &self.player.player;
        let snapshot = player.snapshot();
        let paused = player.paused();
        let busy = player.busy();
        let rate = snapshot
            .output
            .as_ref()
            .map(|path| path.source.signal.rate)
            .unwrap_or(0);
        let title = if self.player.title.is_empty() {
            self.t("player_idle").to_owned()
        } else {
            self.player.title.clone()
        };
        let seekable = snapshot
            .duration
            .filter(|duration| *duration > 0 && (busy || paused));
        let progress = snapshot
            .duration
            .filter(|duration| *duration > 0)
            .map_or(0.0, |duration| {
                (snapshot.position as f32 / duration as f32).min(1.0)
            });
        let bounds = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
        let measure = bounds.clone();
        let track_bar = div()
            .id("player-progress")
            .relative()
            .flex_1()
            .min_w_0()
            .h(px(14.0))
            .flex()
            .items_center()
            .when(seekable.is_some(), |el| el.cursor_pointer())
            .child(
                div()
                    .w_full()
                    .h(px(3.0))
                    .rounded_full()
                    .bg(rgb(palette.border))
                    .child(
                        div()
                            .w(relative(progress))
                            .h_full()
                            .rounded_full()
                            .bg(rgb(palette.focus_accent())),
                    ),
            )
            .child(
                canvas(move |bounds, _, _| measure.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    if let Some(duration) = seekable {
                        let track = bounds.get();
                        let width = f32::from(track.size.width);
                        if width > 0.0 {
                            let fraction = (f32::from(event.position.x - track.origin.x) / width)
                                .clamp(0.0, 1.0);
                            this.player
                                .player
                                .seek((duration as f64 * f64::from(fraction)).round() as u64);
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }
                }),
            );
        let time = |frames| {
            if rate == 0 {
                return "–:––".to_owned();
            }
            let seconds: u64 = frames / u64::from(rate);
            format!("{}:{:02}", seconds / 60, seconds % 60)
        };
        let cover = div()
            .size(px(32.0))
            .flex_shrink_0()
            .rounded_md()
            .overflow_hidden()
            .bg(rgb(palette.card_hover))
            .flex()
            .items_center()
            .justify_center();
        let cover = match &self.player.cover {
            Some(image) => cover.child(img(image.clone()).size_full().object_fit(ObjectFit::Cover)),
            None => cover.child(crate::icons::icon("musical-note", palette.muted, 17.0)),
        };
        let now_playing = div()
            .flex()
            .items_center()
            .gap_2()
            .flex_1()
            .min_w_0()
            .rounded_lg()
            .bg(rgb(palette.card))
            .px(px(9.0))
            .py(px(5.0))
            .child(cover)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().text_sm().child(title))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .text_color(rgb(palette.muted))
                            .child(time(snapshot.position))
                            .child(track_bar)
                            .child(snapshot.duration.map_or_else(|| "–:––".to_owned(), time)),
                    ),
            );
        let transport = div()
            .flex()
            .items_center()
            .gap_1()
            .flex_shrink_0()
            .child(widgets::icon_button(
                "player-prev",
                "player-previous",
                self.t("player_previous"),
                palette,
                false,
                !player.can_step(-1),
                cx,
                |this, _, cx| {
                    this.player.player.step(-1);
                    cx.notify();
                },
            ))
            .child(widgets::icon_button(
                "player-toggle",
                if busy { "player-pause" } else { "player-play" },
                self.t(if busy {
                    "player_pause"
                } else {
                    "player_resume"
                }),
                palette,
                true,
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
            .child(widgets::icon_button(
                "player-next",
                "player-next",
                self.t("player_next"),
                palette,
                false,
                !player.can_step(1),
                cx,
                |this, _, cx| {
                    this.player.player.step(1);
                    cx.notify();
                },
            ));
        let details = widgets::icon_button(
            "player-details",
            "player-volume",
            self.t("player_details"),
            palette,
            self.player.details_open,
            false,
            cx,
            |this, _, cx| {
                this.player.details_open = !this.player.details_open;
                if this.player.details_open {
                    this.scan_player_endpoints();
                }
                cx.notify();
            },
        );
        let queue = widgets::icon_button(
            "player-queue",
            "queue-list",
            self.t("player_queue"),
            palette,
            self.player.queue_open,
            false,
            cx,
            |this, _, cx| {
                this.player.queue_open = !this.player.queue_open;
                cx.notify();
            },
        );
        let mut header = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(palette.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px(px(14.0))
                    .py(px(6.0))
                    .child(transport)
                    .child(now_playing)
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(palette.muted))
                                    .child(format!("{}%", self.settings.playback_volume)),
                            )
                            .child(details)
                            .child(queue),
                    ),
            );
        if self.player.details_open {
            header = header.child(self.view_player_details(cx));
        } else if let Some(error) = self.player.error.as_ref().or(snapshot.error.as_ref()) {
            header = header.child(
                div()
                    .px(px(14.0))
                    .pb(px(5.0))
                    .text_sm()
                    .child(error.clone()),
            );
        }
        if self.player.queue_open {
            header = header.child(self.view_playback_queue(cx));
        }
        header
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
        let repeat = match self.player.player.repeat() {
            RepeatMode::Off => "player_repeat_off",
            RepeatMode::All => "player_repeat_all",
            RepeatMode::One => "player_repeat_one",
        };
        let shuffle = widgets::text_button(
            "player-shuffle",
            None,
            self.t("player_shuffle"),
            palette,
            widgets::ButtonKind::Secondary,
            tracks.len() < 2,
            cx,
            |this, _, cx| {
                this.player.player.shuffle_remaining();
                cx.notify();
            },
        );
        let repeat = widgets::text_button(
            "player-repeat",
            None,
            self.t(repeat),
            palette,
            widgets::ButtonKind::Secondary,
            false,
            cx,
            |this, _, cx| {
                this.player.player.cycle_repeat();
                cx.notify();
            },
        );
        div()
            .flex()
            .flex_col()
            .gap_2()
            .px(px(14.0))
            .pb(px(7.0))
            .child(div().flex().gap_2().child(shuffle).child(repeat))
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
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(self.player.title.clone()),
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
