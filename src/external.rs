//! Running other programs with the terminal: `|` pipes and `!` shells.

use anyhow::{Context, Result};
use std::io::{BufRead, Write};
use std::process::{Command, Stdio};

/// A program the main loop should run with the terminal handed over.
#[derive(Debug, Clone, PartialEq)]
pub enum Run {
    /// `sh -c cmd` with `input` on its stdin.
    Pipe { cmd: String, input: String },
    /// An interactive shell, with RCC_* variables describing the PR.
    Shell { env: Vec<(String, String)> },
}

/// Runs it; returns the exit code when the program failed.
pub fn run(r: &Run, wait: bool) -> Result<Option<i32>> {
    let status = match r {
        Run::Pipe { cmd, input } => {
            let mut child = Command::new("sh")
                .args(["-c", cmd])
                .stdin(Stdio::piped())
                .spawn()
                .context("starting sh")?;
            let mut stdin = child.stdin.take().expect("piped stdin");
            let input = input.clone();
            // Write from a thread: a program that doesn't read all its input (head)
            // would otherwise block us forever.
            let writer = std::thread::spawn(move || {
                let _ = stdin.write_all(input.as_bytes());
            });
            let status = child.wait()?;
            let _ = writer.join();
            status
        }
        Run::Shell { env } => {
            let shell = std::env::var("SHELL")
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "/bin/sh".into());
            println!("rcc: starting {shell}; exit to return.");
            Command::new(&shell)
                .envs(env.iter().map(|(k, v)| (k, v)))
                .status()
                .with_context(|| format!("starting {shell}"))?
        }
    };
    if wait && matches!(r, Run::Pipe { .. }) {
        print!("\nrcc: press Enter to return. ");
        let _ = std::io::stdout().flush();
        let _ = std::io::stdin().lock().read_line(&mut String::new());
    }
    Ok(if status.success() {
        None
    } else {
        Some(status.code().unwrap_or(-1))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_feeds_stdin_and_reports_failure() {
        let dir = std::env::temp_dir().join(format!("rcc-pipe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("out");
        let r = Run::Pipe {
            cmd: format!("cat > '{}'", out.display()),
            input: "hello\n".into(),
        };
        assert_eq!(run(&r, false).unwrap(), None);
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "hello\n");

        let big = Run::Pipe {
            cmd: "head -c 1 >/dev/null; exit 3".into(),
            input: "x".repeat(1 << 20),
        };
        assert_eq!(run(&big, false).unwrap(), Some(3));
        let _ = std::fs::remove_dir_all(dir);
    }
}
