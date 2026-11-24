use std::io::{self, BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use crate::imports;
use imports::config as conf;

/// A long-lived `hunspell -a` process, so the dictionary is only loaded once.
pub(super) struct HunspellProcess {
    child: Child,
    stdin: ChildStdin,
    stdout_reader: BufReader<ChildStdout>, // Kept between queries so buffered bytes aren't lost
    stdout_scratch: String,
}

impl HunspellProcess {
    /// Starts hunspell without waiting for it. It loads its dictionary in the background.
    pub fn spawn() -> io::Result<Self> {
        let mut child = Command::new("hunspell")
            .args(["-a", "-d", conf::spellcheck::LOCALE])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdin = child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let stdout = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
        Ok(Self {
            child,
            stdin,
            stdout_reader: BufReader::new(stdout),
            stdout_scratch: String::with_capacity(192), // Capacity picked from typical usage check
        })
    }

    /// Sends one word and returns hunspell's raw answer. Blocks until the blank line that ends it.
    /// Note: The first answer also includes the `@` banner line, which the parser skips.
    /// Note: The answer is only valid until the next query, as the same buffer is re-used
    pub fn query(&mut self, word: &str) -> io::Result<&str> {
        // In ispell mode a line starting with `*`, `&`, `+` etc. is a command, and `^` says "treat the rest as text"
        writeln!(self.stdin, "^{word}")?;
        self.stdin.flush()?;

        // Read hunpell output into re-usable buffer
        self.stdout_scratch.clear();
        loop {
            let line_start = self.stdout_scratch.len();
            if self.stdout_reader.read_line(&mut self.stdout_scratch)? == 0 {
                // Process exited (e.g. missing dictionary)
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            if self.stdout_scratch[line_start..].trim_end().is_empty() {
                return Ok(&self.stdout_scratch);
            }
        }
    }
}

impl Drop for HunspellProcess {
    fn drop(&mut self) {
        // Reap the child so it doesn't linger as a zombie
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
