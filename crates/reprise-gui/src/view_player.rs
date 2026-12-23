use std::{
    path::Path,
    sync::{Arc, mpsc},
};

use gpui::*;
use reprise_runtime::player::{
    Endpoint, OutputError, OutputMode, Player, QueueTrack, list_endpoints,
};

use crate::{RepriseApp, settings::CONFIG_PATH, widgets};

type Endpoints = Result<(Vec<Endpoint>, Option<String>), OutputError>;

#[derive(Default)]
pub struct PlayerUi {
    player: Player,
    title: String,
    endpoints: Vec<Endpoint>,
    scanning: Option<mpsc::Receiver<Endpoints>>,
    error: Option<String>,
    initial_track: Option<(Arc<[QueueTrack]>, usize)>,
}

impl RepriseApp {
    pub fn play_library_track(
        &mut self,
        queue: Arc<[QueueTrack]>,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        self.player.title = queue[index].title.clone();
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

    pub fn view_player(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.player.title.is_empty() {
            return None;
        }
        let palette = self.pal();
        let paused = self.player.player.paused();
        let busy = self.player.player.busy();
        let snapshot = self.player.player.snapshot();
        let path = snapshot.output.as_ref();
        let rate = path.map(|path| path.source.signal.rate).unwrap_or(0);
        let position = snapshot.position;
        let diagnostics = path.map(|path| {
            let mode = match path.mode {
                OutputMode::Exclusive => self.t("player_exclusive"),
                OutputMode::Shared => self.t("player_shared"),
            };
            let format = format!("{mode} · {rate} Hz");
            if let Some(reason) = path.fallback {
                return format!("{format} · {reason}");
            }
            if busy && path.bit_perfect(snapshot.volume) {
                return format!("{format} · bit-perfect");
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
                "player-toggle",
                self.t(if paused {
                    "player_resume"
                } else {
                    "player_pause"
                })
                .into(),
                !busy && !paused,
                cx,
                |this, _, cx| {
                    if this.player.player.paused() {
                        this.player.player.resume();
                    } else {
                        this.player.player.pause();
                    }
                    cx.notify();
                },
            ))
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
        controls = controls
            .child(button(
                "player-prev-track",
                self.t("player_previous").into(),
                !self.player.player.can_step(-1),
                cx,
                |this, _, cx| {
                    this.player.player.step(-1);
                    cx.notify();
                },
            ))
            .child(button(
                "player-next-track",
                self.t("player_next").into(),
                !self.player.player.can_step(1),
                cx,
                |this, _, cx| {
                    this.player.player.step(1);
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
        if rate != 0 {
            let seconds = position / u64::from(rate);
            footer = footer.child(format!(
                "{}:{:02} · {} · {} {}",
                seconds / 60,
                seconds % 60,
                diagnostics.unwrap_or_default(),
                self.t("player_underruns"),
                snapshot.underruns
            ));
        }
        if let Some(error) = self.player.error.as_ref().or(snapshot.error.as_ref()) {
            footer = footer.child(div().text_sm().child(error.clone()));
        }
        Some(footer.child(controls).child(endpoints))
    }
}
