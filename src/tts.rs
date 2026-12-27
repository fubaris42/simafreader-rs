use crate::config::Settings;
use serde_json::{json, Value};
use std::env;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::Sender;

/// Embedded Python TTS sidecar
pub const WORKER_SOURCE: &str = include_str!("./tts_worker.py");
const MAX_WORKER_LINE_BYTES: usize = 1024 * 1024;

#[derive(Debug)]
pub enum TtsEvent {
    Done { id: u64 },
    Error { id: Option<u64>, message: String },
    Exited,
    Oversized,
}

pub struct TtsWorker {
    python: String,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    tx: Sender<TtsEvent>,
    pub ever_started: bool,
    pub dead: bool,
}

impl TtsWorker {
    pub fn new(python: String, tx: Sender<TtsEvent>) -> Self {
        Self {
            python,
            child: None,
            stdin: None,
            tx,
            ever_started: false,
            dead: false,
        }
    }

    pub fn python(&self) -> &str {
        &self.python
    }

    pub fn alive(&mut self) -> bool {
        if self.dead {
            return false;
        }
        let Some(child) = self.child.as_mut() else {
            return false;
        };
        match child.try_wait() {
            Ok(None) => true,
            _ => {
                self.dead = true;
                false
            }
        }
    }

    pub fn start(&mut self, settings: &Settings) -> bool {
        if self.ever_started {
            return self.alive();
        }
        // The worker source is embedded in the binary (include_str!), so the
        // client install only needs to provide a Python interpreter + deps.
        let spawned = Command::new(&self.python)
            .arg("-c")
            .arg(WORKER_SOURCE)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = spawned else {
            self.dead = true;
            return false;
        };
        self.stdin = child.stdin.take();
        let stdout = child.stdout.take();
        self.child = Some(child);
        self.ever_started = true;

        if let Some(out) = stdout {
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(out);
                let mut buf = Vec::new();
                loop {
                    buf.clear();
                    match reader.read_until(b'\n', &mut buf) {
                        Ok(0) => break,
                        Ok(_) => {
                            if buf.len() > MAX_WORKER_LINE_BYTES {
                                let _ = tx.send(TtsEvent::Oversized);
                                continue;
                            }
                            let Ok(line) = std::str::from_utf8(&buf) else {
                                continue;
                            };
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                                continue;
                            };
                            let ev = val.get("event").and_then(Value::as_str);
                            let id = val.get("id").and_then(Value::as_u64);
                            match ev {
                                Some("done") => {
                                    if let Some(job_id) = id {
                                        let _ = tx.send(TtsEvent::Done { id: job_id });
                                    }
                                }
                                Some("error") => {
                                    let msg = val
                                        .get("message")
                                        .and_then(Value::as_str)
                                        .unwrap_or("Unknown error")
                                        .to_string();
                                    let _ = tx.send(TtsEvent::Error { id, message: msg });
                                }
                                _ => {}
                            }
                        }
                        Err(_) => break,
                    }
                }
                let _ = tx.send(TtsEvent::Exited);
            });
        }

        let _ = self.send(&settings.worker_config_payload());
        true
    }

    pub fn send(&mut self, value: &Value) -> bool {
        if !self.alive() {
            return false;
        }
        let Some(stdin) = self.stdin.as_mut() else {
            return false;
        };
        let Ok(mut line) = serde_json::to_vec(value) else {
            return false;
        };
        line.push(b'\n');
        stdin.write_all(&line).and_then(|_| stdin.flush()).is_ok()
    }

    pub fn send_play(
        &mut self,
        id: u64,
        text: &str,
        next_texts: &[String],
        lookahead_texts: &[String],
        settings: &Settings,
        reason: &str,
    ) -> bool {
        let mut payload = json!({
            "cmd": "play",
            "id": id,
            "text": text,
            "next_texts": next_texts,
            "engine": settings.engine.as_str(),
            "voice": settings.voice,
            "speed": settings.speed,
            "reason": reason,
        });
        if !lookahead_texts.is_empty() {
            payload["lookahead_texts"] = json!(lookahead_texts);
        }
        self.send(&payload)
    }

    pub fn send_stop(&mut self) {
        let _ = self.send(&json!({ "cmd": "stop" }));
    }

    pub fn shutdown(&mut self) {
        self.dead = true;
        drop(self.stdin.take());
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for TtsWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn resolve_python() -> String {
    if let Ok(raw) = env::var("SIMAFREADER_PYTHON") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let resolved = if trimmed.contains('/') {
                Some(PathBuf::from(trimmed))
            } else {
                which(trimmed)
            };
            if let Some(p) = resolved {
                if p.exists() && is_safe_executable(&p) {
                    return trimmed.to_string();
                }
                // Unsafe or missing interpreter: fall through to auto-detection.
                // Missing or unsafe interpreter: fall through to auto-detection.
            } else {
                return trimmed.to_string();
            }
        }
    }
    let mut candidates = Vec::new();
    // Client install via setup_tts.py (preferred when present).
    if let Ok(home) = env::var("HOME") {
        let t = home.trim();
        if !t.is_empty() {
            candidates.push(
                PathBuf::from(t)
                    .join(".local")
                    .join("simafreader")
                    .join("tts")
                    .join("venv")
                    .join("bin")
                    .join("python"),
            );
        }
    }
    if let Ok(cwd) = env::current_dir() {
        candidates.push(cwd.join(".venv/bin/python"));
        candidates.push(cwd.join("../.venv/bin/python"));
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(".venv/bin/python"));
            candidates.push(dir.join("../.venv/bin/python"));
            candidates.push(dir.join("../../.venv/bin/python"));
        }
    }
    for c in candidates {
        if c.exists() && is_safe_executable(&c) {
            return c.to_string_lossy().to_string();
        }
    }
    "python3".to_string()
}

fn is_safe_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let mode = meta.permissions().mode();
    // Reject world-writable files so another local user cannot hijack execution.
    if (mode & 0o002) != 0 {
        return false;
    }
    (mode & 0o111) != 0
}

fn which(bin: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let full = dir.join(bin);
        if full.is_file() {
            return Some(full);
        }
    }
    None
}
