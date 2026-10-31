use std::io::{self, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

use super::app_listing::AppDetails;

/// Splits an `Exec` string into arguments using the Desktop Entry quoting
/// rules: arguments are separated by unquoted whitespace, and a double-quoted
/// section is one piece of an argument. Inside quotes, a backslash makes the
/// next character literal (so `\"` is a quote). Empty arguments are dropped.
fn split_exec(exec: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_token = false; // Distinguishes "no token yet" from an empty `""`
    let mut in_quotes = false;
    let mut chars = exec.chars();

    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                in_token = true;
            }
            '\\' if in_quotes => {
                if let Some(escaped) = chars.next() {
                    current.push(escaped);
                }
            }
            c if c.is_whitespace() && !in_quotes => {
                if in_token {
                    args.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            c => {
                current.push(c);
                in_token = true;
            }
        }
    }
    if in_token {
        args.push(current);
    }

    args.retain(|arg| !arg.is_empty());
    args
}

/// Replaces anything systemd doesn't allow in a unit name with `_`.
fn sanitize_unit_part(part: &str) -> String {
    part.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// The `systemd-run` arguments that put the app in its own transient scope
/// (cgroup), named per the XDG convention `app-<launcher>-<appid>-<random>.scope`.
/// An empty prefix would launch the app directly instead.
fn systemd_prefix(app: &AppDetails) -> Vec<String> {
    let unit = format!(
        "app-launcher-{}-{}.scope",
        sanitize_unit_part(&app.id),
        std::process::id()
    );
    vec![
        "systemd-run".into(),
        "--user".into(),
        "--scope".into(),
        "--quiet".into(),
        "--collect".into(),
        "--slice=app.slice".into(),
        format!("--unit={unit}"),
        "--".into(),
    ]
}

/// Starts `app` detached from the launcher and returns without waiting for it.
/// `Ok` only means the process was spawned; if the app itself fails later, we
/// won't see it. (Spawning is where a missing `systemd-run`/binary shows up.)
pub fn launch(app: &AppDetails) -> io::Result<()> {
    let mut argv = systemd_prefix(app);
    argv.extend(split_exec(&app.exec));

    let (program, args) = argv
        .split_first()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty command"))?;

    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0) // Own process group, so signals aimed at us don't reach the app
        .spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::split_exec;

    #[test]
    fn splits_on_whitespace() {
        assert_eq!(split_exec("firefox  --new-window"), ["firefox", "--new-window"]);
    }

    #[test]
    fn keeps_quoted_sections_together() {
        assert_eq!(split_exec(r#""/opt/My App/run" --flag"#), ["/opt/My App/run", "--flag"]);
        assert_eq!(split_exec(r#"sh -c "echo hi""#), ["sh", "-c", "echo hi"]);
    }

    #[test]
    fn handles_escapes_inside_quotes() {
        assert_eq!(split_exec(r#"echo "a \"b\" c""#), ["echo", r#"a "b" c"#]);
    }

    #[test]
    fn drops_empty_arguments() {
        assert_eq!(split_exec(r#"app "" --x"#), ["app", "--x"]);
        assert!(split_exec("   ").is_empty());
    }
}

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
