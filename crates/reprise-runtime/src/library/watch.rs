//! 资料库目录监听：notify 递归监听各根目录，按扩展名白名单过滤并去抖后回调。
//! 仅发出「有变化」信号，不直接触碰数据库；调用方收到信号后复用增量扫描。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use super::metadata::is_supported_audio;

/// 默认去抖窗口：最后一次相关事件后静默这么久才触发刷新。
pub const DEBOUNCE: Duration = Duration::from_millis(800);

const SIDECAR_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "bmp", "gif", "ttml", "yrc", "lrc", "txt",
];

pub struct LibraryWatcher {
    stop: Arc<AtomicBool>,
    watcher: Option<RecommendedWatcher>,
    thread: Option<JoinHandle<()>>,
}

impl LibraryWatcher {
    /// 监听给定根目录；没有任何可监听根目录时返回 None。
    pub fn spawn(roots: &[PathBuf], on_change: impl Fn() + Send + 'static) -> Option<Self> {
        Self::spawn_with_debounce(roots, DEBOUNCE, on_change)
    }

    pub fn spawn_with_debounce(
        roots: &[PathBuf],
        debounce: Duration,
        on_change: impl Fn() + Send + 'static,
    ) -> Option<Self> {
        let (tx, rx) = std::sync::mpsc::channel::<notify::Result<Event>>();
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            let _ = tx.send(res);
        })
        .ok()?;
        let mut watched_any = false;
        for root in roots {
            if !root.is_dir() {
                continue;
            }
            if watcher.watch(root, RecursiveMode::Recursive).is_ok() {
                watched_any = true;
            }
        }
        if !watched_any {
            return None;
        }

        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let thread = std::thread::spawn(move || {
            let mut deadline: Option<Instant> = None;
            loop {
                if stop_thread.load(Ordering::Relaxed) {
                    break;
                }
                let wait = match deadline {
                    Some(at) => at
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(200)),
                    None => Duration::from_millis(200),
                };
                match rx.recv_timeout(wait) {
                    Ok(Ok(event)) => {
                        if is_relevant_event(&event) {
                            deadline = Some(Instant::now() + debounce);
                        }
                    }
                    Ok(Err(_)) => {}
                    Err(RecvTimeoutError::Timeout) => {
                        if deadline.is_some_and(|at| Instant::now() >= at) {
                            deadline = None;
                            on_change();
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        });

        Some(Self {
            stop,
            watcher: Some(watcher),
            thread: Some(thread),
        })
    }
}

impl Drop for LibraryWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.watcher.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn is_relevant_event(event: &Event) -> bool {
    if matches!(event.kind, EventKind::Access(_) | EventKind::Other) {
        return false;
    }
    event.paths.iter().any(|path| is_relevant_path(path))
}

fn is_relevant_path(path: &Path) -> bool {
    if path.is_dir() {
        return true;
    }
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        // 无扩展名通常是新建/删除/改名目录；保守放行，增量扫描成本低。
        return true;
    };
    let ext = ext.to_ascii_lowercase();
    is_supported_audio(path) || SIDECAR_EXTENSIONS.contains(&ext.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("reprise-watch-{name}-{stamp}"))
    }

    #[test]
    fn watcher_debounces_and_filters_events() {
        let root = temp_dir("filter");
        std::fs::create_dir_all(&root).unwrap();
        let (tx, rx) = mpsc::channel::<()>();
        let watcher =
            LibraryWatcher::spawn_with_debounce(&[root.clone()], Duration::from_millis(150), move || {
                let _ = tx.send(());
            })
            .expect("watcher starts");
        std::thread::sleep(Duration::from_millis(150));

        std::fs::write(root.join("a.mp3"), b"not-really-audio").unwrap();
        rx.recv_timeout(Duration::from_secs(5))
            .expect("relevant event triggers callback");
        std::thread::sleep(Duration::from_millis(250));
        while rx.try_recv().is_ok() {}

        std::fs::write(root.join("note.log"), b"ignored").unwrap();
        assert!(
            rx.recv_timeout(Duration::from_millis(500)).is_err(),
            "irrelevant extension must not trigger callback"
        );

        std::fs::create_dir_all(root.join("sub")).unwrap();
        rx.recv_timeout(Duration::from_secs(5))
            .expect("directory change triggers callback");

        drop(watcher);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn spawn_returns_none_without_existing_roots() {
        let missing = temp_dir("missing");
        let watcher = LibraryWatcher::spawn_with_debounce(
            &[missing],
            Duration::from_millis(50),
            || {},
        );
        assert!(watcher.is_none());
    }
}
