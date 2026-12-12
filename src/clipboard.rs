use std::io::{self, IsTerminal, Write};
#[cfg(any(unix, target_os = "windows"))]
use std::process::{Command, Stdio};
#[cfg(any(unix, target_os = "windows"))]
use std::thread;
#[cfg(any(unix, target_os = "windows"))]
use std::time::{Duration, Instant};

/// Maximum raw byte length encoded into a single terminal OSC 52 sequence (~100 KB base64).
pub const MAX_OSC52_BYTES: usize = 74_994;

const DCS_CHUNK_BYTES: usize = 76;

#[cfg(any(unix, target_os = "windows"))]
const CLIPBOARD_CMD_TIMEOUT: Duration = Duration::from_millis(300);

/// Detects whether the process is running inside `tmux` (`TMUX`) or `GNU screen` (`STY`).
pub fn detect_multiplexer_env_with<F: Fn(&str) -> Option<String>>(env_get: F) -> (bool, bool) {
    let in_tmux = env_get("TMUX").is_some_and(|v| !v.trim().is_empty());
    let in_screen = env_get("STY").is_some_and(|v| !v.trim().is_empty());
    (in_tmux, in_screen)
}

#[cfg_attr(test, allow(dead_code))]
pub fn detect_multiplexer_env() -> (bool, bool) {
    detect_multiplexer_env_with(|key| {
        std::env::var_os(key).map(|v| v.to_string_lossy().into_owned())
    })
}

fn chunk_str_max_bytes(s: &str, max_bytes: usize) -> Vec<&str> {
    let mut chunks = Vec::new();
    let mut start = 0usize;
    while start < s.len() {
        let mut end = (start + max_bytes).min(s.len());
        while end > start && !s.is_char_boundary(end) {
            end -= 1;
        }
        if end == start {
            end = s[start..]
                .char_indices()
                .nth(1)
                .map_or(s.len(), |(idx, _)| start + idx);
        }
        chunks.push(&s[start..end]);
        start = end;
    }
    chunks
}

/// Encodes arbitrary bytes using standard RFC 4648 base64.
pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let (chunks, rem) = input.as_chunks::<3>();

    for chunk in chunks {
        let n = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | (chunk[2] as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
    }

    match rem.len() {
        1 => {
            let n = (rem[0] as u32) << 16;
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push('=');
            out.push('=');
        }
        2 => {
            let n = ((rem[0] as u32) << 16) | ((rem[1] as u32) << 8);
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
            out.push('=');
        }
        _ => {}
    }

    out
}

/// Builds a terminal OSC 52 clipboard escape sequence for `text` without multiplexer wrapping.
#[allow(dead_code)]
pub fn build_osc52_sequence(text: &str) -> Option<String> {
    build_osc52_sequence_for_mux(text, false, false)
}

/// Builds a terminal OSC 52 clipboard sequence, wrapping in chunked DCS passthrough frames
/// when running inside `tmux` or `GNU screen`.
pub fn build_osc52_sequence_for_mux(text: &str, in_tmux: bool, in_screen: bool) -> Option<String> {
    if text.is_empty() || text.len() > MAX_OSC52_BYTES {
        return None;
    }
    let b64 = encode_base64(text.as_bytes());
    let osc = format!("\x1b]52;c;{b64}\x07");
    if in_tmux {
        // Keep the entire OSC inside a single tmux passthrough frame: tmux's
        // `tty_cmd_rawstring` invalidates TTY state after each frame, which would
        // emit cursor/attribute escapes between chunks and break an unfinished OSC.
        let mut out = String::with_capacity(osc.len() + 16);
        out.push_str("\x1bPtmux;");
        for ch in osc.chars() {
            if ch == '\x1b' {
                out.push_str("\x1b\x1b");
            } else {
                out.push(ch);
            }
        }
        out.push_str("\x1b\\");
        if osc.len() <= DCS_CHUNK_BYTES {
            out.push_str(&osc);
        }
        Some(out)
    } else if in_screen {
        let chunks = chunk_str_max_bytes(&osc, DCS_CHUNK_BYTES);
        let mut out = String::with_capacity(osc.len() + chunks.len() * 4);
        for chunk in chunks {
            out.push_str("\x1bP");
            out.push_str(chunk);
            out.push_str("\x1b\\");
        }
        Some(out)
    } else {
        Some(osc)
    }
}

/// Encodes `text` as UTF-16LE prefixed with a BOM so Windows/WSL `clip.exe` preserves Unicode paths.
#[allow(dead_code)]
pub fn encode_utf16le_with_bom(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + text.len() * 2);
    out.extend_from_slice(&[0xFF, 0xFE]);
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

#[cfg(any(unix, target_os = "windows"))]
fn run_clipboard_cmd(program: &str, args: &[&str], payload: &[u8]) -> bool {
    let Ok(mut child) = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };

    let Some(mut stdin) = child.stdin.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return false;
    };

    // Write stdin on a worker thread so a stalled helper cannot block the UI thread
    // when the payload exceeds the OS pipe buffer before the timeout loop runs.
    let bytes = payload.to_vec();
    let writer = thread::spawn(move || stdin.write_all(&bytes).is_ok());

    let deadline = Instant::now() + CLIPBOARD_CMD_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let write_ok = writer.join().unwrap_or(false);
                return write_ok && status.success();
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = writer.join();
                    return false;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = writer.join();
                return false;
            }
        }
    }
}

fn try_native_clipboard(text: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        run_clipboard_cmd("pbcopy", &[], text.as_bytes())
    }

    #[cfg(target_os = "windows")]
    {
        let utf16 = encode_utf16le_with_bom(text);
        run_clipboard_cmd("clip.exe", &[], &utf16)
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if std::env::var_os("WAYLAND_DISPLAY").is_some()
            && run_clipboard_cmd("wl-copy", &[], text.as_bytes())
        {
            return true;
        }
        if std::env::var_os("DISPLAY").is_some()
            && (run_clipboard_cmd("xclip", &["-selection", "clipboard"], text.as_bytes())
                || run_clipboard_cmd("xsel", &["--clipboard", "--input"], text.as_bytes()))
        {
            return true;
        }
        if std::env::var_os("WSL_DISTRO_NAME").is_some() {
            let utf16 = encode_utf16le_with_bom(text);
            if run_clipboard_cmd("clip.exe", &[], &utf16) {
                return true;
            }
        }
        run_clipboard_cmd("termux-clipboard-set", &[], text.as_bytes())
    }

    #[cfg(not(any(unix, target_os = "windows")))]
    {
        let _ = text;
        false
    }
}

#[cfg(unix)]
#[cfg_attr(test, allow(dead_code))]
fn try_tmux_clipboard(text: &str) -> bool {
    run_clipboard_cmd("tmux", &["load-buffer", "-w", "-"], text.as_bytes())
}

/// Copies `text` to the system clipboard and, when connected to a terminal, emits OSC 52
/// (with tmux/screen DCS passthrough when nested) so remote SSH sessions also update
/// the client clipboard.
#[cfg_attr(test, allow(dead_code))]
pub fn copy_text(text: &str) -> Result<(), String> {
    if text.is_empty() {
        return Err("Nothing to copy".to_string());
    }

    let (in_tmux, in_screen) = detect_multiplexer_env();
    #[cfg(unix)]
    let tmux_ok = in_tmux && try_tmux_clipboard(text);
    #[cfg(not(unix))]
    let tmux_ok = false;

    let native_ok = try_native_clipboard(text);
    let osc_ok = if io::stdout().is_terminal() {
        if let Some(seq) = build_osc52_sequence_for_mux(text, in_tmux, in_screen) {
            let mut out = io::stdout();
            out.write_all(seq.as_bytes())
                .and_then(|()| out.flush())
                .is_ok()
        } else {
            false
        }
    } else {
        false
    };

    if native_ok || tmux_ok || osc_ok {
        Ok(())
    } else {
        Err("Clipboard unavailable in this environment".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_rfc4648_base64_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(
            encode_base64("/tmp/中文/file.txt".as_bytes()),
            "L3RtcC/kuK3mlocvZmlsZS50eHQ="
        );
    }

    #[test]
    fn builds_osc52_and_enforces_size_limit() {
        assert_eq!(build_osc52_sequence(""), None);
        assert_eq!(
            build_osc52_sequence("/tmp/a.txt"),
            Some("\x1b]52;c;L3RtcC9hLnR4dA==\x07".to_string())
        );

        let oversized = "a".repeat(MAX_OSC52_BYTES + 1);
        assert_eq!(build_osc52_sequence(&oversized), None);
    }

    #[test]
    fn encodes_utf16le_with_bom_for_unicode_paths() {
        let bytes = encode_utf16le_with_bom("A中");
        assert_eq!(bytes, vec![0xFF, 0xFE, b'A', 0x00, 0x2D, 0x4E]);
    }

    #[test]
    fn detects_tmux_and_screen_environments() {
        assert_eq!(detect_multiplexer_env_with(|_| None), (false, false));
        assert_eq!(
            detect_multiplexer_env_with(|k| match k {
                "TMUX" => Some("  ".to_string()),
                "STY" => Some(String::new()),
                _ => None,
            }),
            (false, false)
        );
        assert_eq!(
            detect_multiplexer_env_with(|k| (k == "TMUX").then(|| "/tmp/tmux-1000,1,0".to_string())),
            (true, false)
        );
        assert_eq!(
            detect_multiplexer_env_with(|k| (k == "STY").then(|| "1234.pts-0.host".to_string())),
            (false, true)
        );
    }

    #[test]
    fn wraps_osc52_for_tmux_and_screen_with_76_byte_dcs_chunks() {
        let short = "/tmp/a.txt";
        let short_b64 = encode_base64(short.as_bytes());
        let tmux_short = build_osc52_sequence_for_mux(short, true, false).expect("tmux short");
        assert_eq!(
            tmux_short,
            format!("\x1bPtmux;\x1b\x1b]52;c;{short_b64}\x07\x1b\\\x1b]52;c;{short_b64}\x07")
        );

        let long_path = format!("/tmp/{}.bin", "segment/".repeat(200));
        let expected_osc = format!("\x1b]52;c;{}\x07", encode_base64(long_path.as_bytes()));

        let tmux_long = build_osc52_sequence_for_mux(&long_path, true, false).expect("tmux long");
        assert!(tmux_long.starts_with("\x1bPtmux;\x1b\x1b]52;c;"));
        assert!(tmux_long.ends_with("\x07\x1b\\"));
        // Verify tmux emits a single passthrough frame so tmux cannot inject TTY resets mid-OSC.
        assert_eq!(tmux_long.matches("\x1bPtmux;").count(), 1);
        let body = tmux_long
            .strip_prefix("\x1bPtmux;")
            .and_then(|s| s.strip_suffix("\x1b\\"))
            .expect("single tmux DCS frame");
        assert_eq!(body.replace("\x1b\x1b", "\x1b"), expected_osc);

        let screen_long =
            build_osc52_sequence_for_mux(&long_path, false, true).expect("screen long");
        assert!(screen_long.starts_with("\x1bP\x1b]52;c;"));
        let mut unwrapped_screen = String::new();
        let mut rest = screen_long.as_str();
        while !rest.is_empty() {
            let body = rest.strip_prefix("\x1bP").expect("screen DCS frame prefix");
            let end = body.find("\x1b\\").expect("screen DCS frame ST terminator");
            assert!(end <= DCS_CHUNK_BYTES);
            unwrapped_screen.push_str(&body[..end]);
            rest = &body[end + 2..];
        }
        assert_eq!(unwrapped_screen, expected_osc);
    }

    #[cfg(unix)]
    #[test]
    fn clipboard_cmd_timeout_applies_even_when_stdin_pipe_blocks() {
        let large_payload = vec![b'x'; 256 * 1024];
        let start = Instant::now();
        let ok = run_clipboard_cmd("sleep", &["5"], &large_payload);
        let elapsed = start.elapsed();

        assert!(!ok);
        assert!(
            elapsed < Duration::from_secs(2),
            "expected timeout around 300ms, took {elapsed:?}"
        );
    }
}
