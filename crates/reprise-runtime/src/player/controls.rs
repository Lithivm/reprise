use std::{path::PathBuf, time::Duration};

use super::{Playback, PlaybackSnapshot};

#[derive(Default)]
pub struct Player {
    path: Option<PathBuf>,
    worker: Option<Playback>,
    last: PlaybackSnapshot,
    pending: Option<u64>,
    paused: bool,
    pausing: bool,
    reopen: bool,
}

impl Player {
    pub fn play(&mut self, path: PathBuf) {
        self.path = Some(path);
        self.restart(0);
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
        }
    }

    pub fn stop(&mut self) {
        self.pause();
        self.path = None;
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
            if self.path.is_some() {
                self.last = snapshot.clone();
            }
            if !snapshot.finished {
                return;
            }
            self.worker = None;
            self.paused = self.path.is_some() && (self.pausing || snapshot.error.is_some());
            self.pausing = false;
            if std::mem::take(&mut self.reopen) {
                self.resume();
            }
        }
        if let (Some(frame), Some(path)) = (self.pending.take(), self.path.as_ref()) {
            self.last = PlaybackSnapshot {
                position: frame,
                ..Default::default()
            };
            match Playback::start(path.clone(), endpoint.to_owned(), shared, frame, volume) {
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
