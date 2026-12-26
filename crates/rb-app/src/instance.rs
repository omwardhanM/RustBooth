use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use eframe::egui;

/// Linux single-instance guard that forwards relaunch requests (`SHOW`) to the active window.
pub struct SingleInstance {
    state: Arc<InstanceState>,
}

struct InstanceState {
    show_requested: AtomicBool,
    shutting_down: AtomicBool,
    repaint_ctx: Mutex<Option<egui::Context>>,
    path: Option<PathBuf>,
}

impl SingleInstance {
    /// Acquires the single-instance socket for the current user session.
    /// Returns `None` if an existing instance is already running and was signaled to focus.
    pub fn acquire() -> Option<Self> {
        Self::acquire_at(default_instance_path())
    }

    fn acquire_at(path: PathBuf) -> Option<Self> {
        match UnixStream::connect(&path) {
            Ok(mut stream) => {
                let _ = stream.write_all(b"SHOW\n");
                let _ = stream.flush();
                return None;
            }
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::ConnectionRefused | ErrorKind::NotFound
                ) =>
            {
                remove_if_exists(&path);
            }
            Err(_) => return Some(disabled_instance()),
        }

        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }

        let listener = match UnixListener::bind(&path) {
            Ok(l) => l,
            Err(err) if err.kind() == ErrorKind::AddrInUse => {
                if let Ok(mut stream) = UnixStream::connect(&path) {
                    let _ = stream.write_all(b"SHOW\n");
                    let _ = stream.flush();
                    return None;
                }
                return Some(disabled_instance());
            }
            Err(_) => return Some(disabled_instance()),
        };

        let state = Arc::new(InstanceState {
            show_requested: AtomicBool::new(false),
            shutting_down: AtomicBool::new(false),
            repaint_ctx: Mutex::new(None),
            path: Some(path),
        });
        let thread_state = Arc::clone(&state);

        std::thread::spawn(move || {
            for incoming in listener.incoming() {
                if thread_state.shutting_down.load(Ordering::SeqCst) {
                    break;
                }
                if let Ok(stream) = incoming {
                    handle_client_stream(stream, &thread_state);
                }
            }
        });

        Some(Self { state })
    }

    /// Attaches the `egui::Context` woken immediately when a secondary launch sends `SHOW`.
    pub fn set_repaint_ctx(&self, ctx: egui::Context) {
        if let Ok(mut guard) = self.state.repaint_ctx.lock() {
            *guard = Some(ctx);
        }
    }

    /// Consumes a pending "show window" request triggered by a secondary launch attempt.
    pub fn take_show_requested(&self) -> bool {
        self.state.show_requested.swap(false, Ordering::SeqCst)
    }

    /// Removes the socket endpoint immediately on exit so rapid relaunches start cleanly.
    pub fn shutdown(&self) {
        self.state.shutting_down.store(true, Ordering::SeqCst);
        if let Some(ref path) = self.state.path {
            let _ = fs::remove_file(path);
        }
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn default_instance_path() -> PathBuf {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("io.github.omwardhanm.rustbooth.instance.sock")
}

fn disabled_instance() -> SingleInstance {
    SingleInstance {
        state: Arc::new(InstanceState {
            show_requested: AtomicBool::new(false),
            shutting_down: AtomicBool::new(false),
            repaint_ctx: Mutex::new(None),
            path: None,
        }),
    }
}

fn handle_client_stream(mut stream: impl Read, state: &InstanceState) {
    if state.shutting_down.load(Ordering::SeqCst) {
        return;
    }
    let mut buf = [0u8; 16];
    let n = stream.read(&mut buf).unwrap_or(0);
    if n == 0 || buf[..n].windows(4).any(|w| w == b"SHOW") {
        state.show_requested.store(true, Ordering::SeqCst);
        if let Ok(guard) = state.repaint_ctx.lock() {
            if let Some(ctx) = guard.as_ref() {
                ctx.request_repaint();
            }
        }
    }
}

fn remove_if_exists(path: &Path) {
    if path.exists() {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::SingleInstance;
    use std::fs;
    use std::time::{Duration, Instant};

    #[test]
    fn single_instance_signals_existing_and_releases_on_drop() {
        let dir =
            std::env::temp_dir().join(format!("rustbooth_instance_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let endpoint = dir.join("instance.sock");

        let primary =
            SingleInstance::acquire_at(endpoint.clone()).expect("first instance acquires socket");
        assert!(!primary.take_show_requested());

        assert!(SingleInstance::acquire_at(endpoint.clone()).is_none());

        let deadline = Instant::now() + Duration::from_secs(2);
        while !primary.take_show_requested() {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for SHOW signal"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        drop(primary);

        let next = SingleInstance::acquire_at(endpoint)
            .expect("socket should be available again after drop");
        drop(next);

        let _ = fs::remove_dir_all(&dir);
    }
}
