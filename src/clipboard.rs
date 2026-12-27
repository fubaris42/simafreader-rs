use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use std::env;
use std::io::{IsTerminal, Write};
use std::process::{Command, Stdio};

const OSC52_MAX_BYTES: usize = 100 * 1024;

/// Copy text using native clipboard tool, falling back to OSC 52 on a TTY.
pub fn copy_text(text: &str) -> Result<&'static str, String> {
    if let Some(tool) = try_native_copy(text) {
        return Ok(tool);
    }
    if text.len() <= OSC52_MAX_BYTES && std::io::stdout().is_terminal() {
        let seq = format!("\x1b]52;c;{}\x07", BASE64.encode(text.as_bytes()));
        let mut out = std::io::stdout().lock();
        out.write_all(seq.as_bytes()).map_err(|e| e.to_string())?;
        let _ = out.flush();
        return Ok("OSC 52");
    }
    Err("no clipboard tool available".to_string())
}

fn try_native_copy(text: &str) -> Option<&'static str> {
    // pbcopy/pbpaste are macOS-only tools; trying them on Linux just wastes
    // spawn() calls that always fail.
    let macos = cfg!(target_os = "macos");
    let wayland = env::var_os("WAYLAND_DISPLAY").is_some();
    let candidates: &[(&str, &[&str])] = if macos {
        &[("pbcopy", &[])]
    } else if wayland {
        &[
            ("wl-copy", &[]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
        ]
    } else {
        &[
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
            ("wl-copy", &[]),
        ]
    };
    for &(bin, args) in candidates {
        let Ok(mut child) = Command::new(bin)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            continue;
        };
        if let Some(mut stdin) = child.stdin.take() {
            if stdin.write_all(text.as_bytes()).is_err() {
                continue;
            }
        }
        if child.wait().map(|s| s.success()).unwrap_or(false) {
            return Some(bin);
        }
    }
    None
}

pub fn paste_text() -> Option<String> {
    let macos = cfg!(target_os = "macos");
    let wayland = env::var_os("WAYLAND_DISPLAY").is_some();
    let candidates: &[(&str, &[&str])] = if macos {
        &[("pbpaste", &[])]
    } else if wayland {
        &[
            ("wl-paste", &["--no-newline"]),
            ("xclip", &["-selection", "clipboard", "-o"]),
            ("xsel", &["--clipboard", "--output"]),
        ]
    } else {
        &[
            ("xclip", &["-selection", "clipboard", "-o"]),
            ("xsel", &["--clipboard", "--output"]),
            ("wl-paste", &["--no-newline"]),
        ]
    };
    for &(bin, args) in candidates {
        if let Ok(out) = Command::new(bin).args(args).output() {
            if out.status.success() {
                return Some(String::from_utf8_lossy(&out.stdout).to_string());
            }
        }
    }
    None
}
