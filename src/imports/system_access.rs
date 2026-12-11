//! Thin wrappers around external commands (`wl-copy`, `notify-send`) that talk to the rest of the desktop.

use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::imports;
use imports::config::shared as sconf;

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

/// Copies `text_str` to the clipboard and confirms with a desktop notification
/// On failure the error is printed and returned, so the caller can decide what to do about it
pub fn copy_to_clipboard_notified(text_str: &str) -> io::Result<()> {
    match copy_to_clipboard(text_str) {
        Ok(()) => {
            if sconf::ENABLE_COPY_NOTIFICATIONS {
                show_notification("Copied to clipboard", text_str, sconf::COPY_NOTIFICATION_TIMEOUT_MS);
            }
            Ok(())
        }
        Err(err) => {
            eprintln!("Failed to copy to clipboard: {err}");
            Err(err)
        }
    }
}

/// Opens the file manager with `path` highlighted, using the `org.freedesktop.FileManager1` D-Bus interface (via
/// `dbus-send`). That call is waited on (`--print-reply`) so a failure is noticed, in which case the file's folder is
/// opened with `xdg-open` instead (nothing is highlighted then). The fallback isn't waited on.
pub fn show_in_file_manager(path: &Path) -> io::Result<()> {
    let item_arg = format!("array:string:{}", path_to_file_uri(path));
    let dbus_result = Command::new("dbus-send")
        .args(["--session", "--print-reply", "--dest=org.freedesktop.FileManager1"])
        .args([
            "/org/freedesktop/FileManager1",
            "org.freedesktop.FileManager1.ShowItems",
        ])
        .arg(item_arg)
        .arg("string:")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if matches!(dbus_result, Ok(status) if status.success()) {
        return Ok(());
    }

    let folder_path = path.parent().unwrap_or(path);
    Command::new("xdg-open").arg(folder_path).spawn()?;
    Ok(())
}

/// Makes a `file://` URI for an absolute path, percent-encoding everything but unreserved characters and '/'
fn path_to_file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~') {
            uri.push(byte as char);
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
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
        .arg("-a")
        .arg(sconf::LAUNCHER_NAME)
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
