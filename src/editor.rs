//! Writing comments in `$VISUAL` / `$EDITOR`, the way `git commit` does.
//!
//! The file has your text at the top and context below a scissors line. Everything from
//! the scissors line down is dropped, so Markdown headings (`# ...`) in your text survive.
//! Saving an empty message cancels.

use anyhow::{Context, Result};
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;

pub const SCISSORS: &str = "# ------------------------ >8 ------------------------";

/// Builds the file the editor opens.
pub fn template(prefill: &str, context: &[String]) -> String {
    let mut s = String::new();
    s.push_str(prefill);
    s.push_str("\n\n");
    s.push_str(SCISSORS);
    s.push_str("\n# Do not modify or remove the line above.\n");
    s.push_str("# Everything below it is ignored. Save an empty message to cancel.\n");
    if !context.is_empty() {
        s.push_str("#\n");
        for line in context {
            if line.is_empty() {
                s.push_str("#\n");
            } else {
                s.push_str(&format!("# {line}\n"));
            }
        }
    }
    s
}

/// The message from an edited file, or None if it was left empty.
pub fn parse(text: &str) -> Option<String> {
    let body: Vec<&str> = text
        .lines()
        .take_while(|l| l.trim_end() != SCISSORS)
        .collect();
    let body = body.join("\n");
    let trimmed = body.trim_matches(|c| c == '\n' || c == '\r').trim_end();
    if trimmed.trim().is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// The editor command: `$VISUAL`, then `$EDITOR`, then `vi`.
pub fn editor_command() -> String {
    ["VISUAL", "EDITOR"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .find(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "vi".into())
}

/// Opens `contents` in the user's editor and returns what they saved.
/// The terminal must already be handed back to normal mode.
pub fn edit(contents: &str) -> Result<String> {
    let path = temp_path();
    write_private(&path, contents)?;
    let editor = editor_command();
    // Through sh, so EDITOR may carry arguments ("code --wait", "emacsclient -t").
    let status = Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("sh")
        .arg(&path)
        .status()
        .with_context(|| format!("could not start editor '{editor}'"));
    let result = match status {
        Ok(s) if s.success() => std::fs::read_to_string(&path).context("reading the edited file"),
        Ok(s) => Err(anyhow::anyhow!("editor '{editor}' exited with {s}")),
        Err(e) => Err(e),
    };
    let _ = std::fs::remove_file(&path);
    result
}

fn temp_path() -> PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("rcc-comment-{}-{n}.md", std::process::id()))
}

/// Creates the file readable only by the user (comments may be unpublished drafts).
fn write_private(path: &PathBuf, contents: &str) -> Result<()> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(path)
        .with_context(|| format!("creating {}", path.display()))?;
    f.write_all(contents.as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_keeps_markdown_headings() {
        let t = template("# Heading\n\nbody", &["Replying to bob".into()]);
        assert!(t.contains("# Replying to bob"));
        assert_eq!(parse(&t).as_deref(), Some("# Heading\n\nbody"));
    }

    #[test]
    fn empty_message_cancels() {
        assert_eq!(parse(&template("", &[])), None);
        assert_eq!(parse("  \n\n"), None);
    }

    #[test]
    fn missing_scissors_uses_everything() {
        assert_eq!(parse("hello\nworld\n").as_deref(), Some("hello\nworld"));
    }

    #[test]
    fn edit_runs_editor_with_arguments() {
        // A fake "editor" that appends to the file: proves EDITOR args and the path work.
        // SAFETY: tests touching VISUAL run in this one test only.
        unsafe {
            std::env::set_var("VISUAL", "sed -i 1s/^/edited/");
        }
        let out = edit(&template("", &[])).unwrap();
        unsafe {
            std::env::remove_var("VISUAL");
        }
        assert_eq!(parse(&out).as_deref(), Some("edited"));
    }
}
