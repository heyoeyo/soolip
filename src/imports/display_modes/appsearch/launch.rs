use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::imports;
use imports::config as conf;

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

/// Pushes the `systemd-run` arguments that put the app in its own transient scope (cgroup), named per the
/// XDG convention `app-<launcher>-<appid>-<id>.scope`. (We use our pid as the id, which is fine since the
/// launcher exits right after a launch.) Without these the app is launched directly instead.
fn push_systemd_prefix(argv: &mut Vec<String>, app_id: &str) {
    let unit = format!(
        "app-{}-{}-{}.scope",
        conf::shared::LAUNCHER_NAME,
        sanitize_unit_part(app_id),
        std::process::id()
    );
    argv.extend(
        [
            "systemd-run",
            "--user",
            "--scope",
            "--quiet",
            "--collect",
            "--slice=app.slice",
        ]
        .map(String::from),
    );
    argv.push(format!("--unit={unit}"));
    argv.push("--".into());
}

/// Checks if systemd is being used (for use in launching apps). Always false when disabling systemd use
fn systemd_available() -> bool {
    if !conf::shared::USE_SYSTEMD {
        return false;
    }
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(|dir| Path::new(&dir).join("systemd/private").exists())
        .unwrap_or(false)
}

/// Everything needed to start one app (owned, so a mode can hand it to the launcher to run)
pub struct LaunchRequest {
    pub app_id: String,
    pub display_name: String,
    pub exec: String,
    pub needs_terminal: bool,
}

impl LaunchRequest {
    /// Starts the app detached from the launcher and returns without waiting for it.
    /// `Ok` only means the process was spawned; if the app itself fails later, we
    /// won't see it. (Spawning is where a missing `systemd-run`/binary shows up.)
    /// An `activation_token` (xdg-activation) lets the app take focus, e.g. if it's already open elsewhere
    pub fn run(&self, activation_token: Option<&str>) -> io::Result<()> {
        let use_systemd = systemd_available();
        let mut argv = Vec::with_capacity(if use_systemd { 32 } else { 16 });
        if use_systemd {
            push_systemd_prefix(&mut argv, &self.app_id);
        }
        if self.needs_terminal {
            // Note: terminal apps are only loaded when a terminal is configured, so this is normally `Some`
            let terminal_exec = conf::appsearch::TERMINAL_EXEC
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no terminal command configured"))?;
            argv.extend(split_exec(terminal_exec));
        }
        argv.extend(split_exec(&self.exec));

        let (program, args) = argv
            .split_first()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty command"))?;

        let mut command = Command::new(program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // Detach the app fully: a new session so signals aimed at us don't reach it
        // Safety: setsid is a plain syscall, which is safe to call between fork and exec
        unsafe {
            command.pre_exec(|| rustix::process::setsid().map(|_| ()).map_err(io::Error::from));
        }
        if let Some(token) = activation_token {
            // Note: systemd-run (as a scope) passes its environment on to the app (as does a direct launch). The old
            // startup id variable is for apps that don't know the newer one
            command.env("XDG_ACTIVATION_TOKEN", token);
            command.env("DESKTOP_STARTUP_ID", token);
        }
        command.spawn()?;
        Ok(())
    }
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
