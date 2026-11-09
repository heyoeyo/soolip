//! Thin wrappers around external commands (`wl-copy`, `notify-send`) that talk to the rest of the desktop.

use std::io::{self, Write};
use std::process::{Command, Stdio};

/// Puts `text` on the Wayland clipboard using `wl-copy`. The text goes in through
/// stdin (so a leading `-` isn't read as an option). `wl-copy` forks a background
/// process that keeps serving the clipboard contents to whatever pastes them, so
/// they stay available even after the launcher exits; the foreground process we
/// wait for exits right after that fork.
pub fn copy_to_clipboard(text: &str) -> io::Result<()> {
    let mut child = Command::new("wl-copy")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes())?;
    }
    let status = child.wait()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("wl-copy exited with {status}")))
    }
}

/// Reads the current Wayland clipboard text using `wl-paste`. Blocks until `wl-paste` finishes, which depends on
/// the program that owns the clipboard responding. Errors if the clipboard is empty or holds no text.
pub fn paste_from_clipboard() -> io::Result<String> {
    // Note: '--no-newline' stops wl-paste from adding its own trailing newline
    let output = Command::new("wl-paste")
        .arg("--no-newline")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!("wl-paste exited with {}", output.status)));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Starts another copy of this program (with an optional command line argument) and doesn't wait for it.
pub fn spawn_self(arg: Option<&str>) -> io::Result<()> {
    // Note: The child isn't waited on. It keeps running after we exit (and is cleaned up by the system)
    Command::new(std::env::current_exe()?).args(arg).spawn()?;
    Ok(())
}

/// Shows a desktop notification by running `notify-send` (it talks to the
/// notification daemon over D-Bus). Waits for it to hand the notification to the
/// daemon (not for the notification to close), so the launcher can exit right
/// afterwards. If `notify-send` isn't installed the error is only printed. `body`
/// may contain markup in some daemons, so `&`, `<` and `>` are escaped.
pub fn show_notification(title: &str, body: &str, timeout_ms: u32) {
    let body = body.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    match Command::new("notify-send")
        .arg("-t")
        .arg(timeout_ms.to_string())
        .arg("--")
        .arg(title)
        .arg(body)
        .status()
    {
        Ok(status) if status.success() => {}
        Ok(status) => eprintln!("notify-send exited with {status}"),
        Err(err) => eprintln!("Couldn't run notify-send: {err}"),
    }
}
