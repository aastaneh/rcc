//! Optional defaults from `$XDG_CONFIG_HOME/rcc/config.toml`. Command-line flags win.

use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub profile: Option<String>,
    pub region: Option<String>,
    /// Unchanged lines around each change.
    pub context: Option<usize>,
    pub theme: Option<String>,
    /// false turns syntax highlighting off.
    pub highlight: Option<bool>,
    /// Start the pager in side-by-side mode (when the terminal is wide enough).
    pub split: Option<bool>,
    /// After `|`, wait for Enter before returning (default true).
    pub wait_after_pipe: Option<bool>,
}

pub fn path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("rcc").join("config.toml"))
}

impl Config {
    /// Loads the config file; a missing file is fine, a broken one is an error.
    pub fn load() -> Result<Self> {
        match path() {
            Some(p) if p.exists() => Self::from_file(&p),
            _ => Ok(Self::default()),
        }
    }

    pub fn from_file(p: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?;
        toml::from_str(&text).with_context(|| format!("in {}", p.display()))
    }
}

pub const EXAMPLE: &str = r#"# ~/.config/rcc/config.toml — every setting is optional.
# profile = "default"
# region = "us-east-1"
# context = 3              # unchanged lines around each change
# theme = "base16-ocean.dark"   # see rcc --list-themes
# highlight = true         # syntax highlighting
# split = false            # start the pager side by side
# wait_after_pipe = true   # after |, wait for Enter before returning
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_parses_and_fields_work() {
        assert_eq!(
            toml::from_str::<Config>(EXAMPLE).unwrap(),
            Config::default()
        );
        let c: Config =
            toml::from_str("context = 5\nsplit = true\ntheme = \"InspiredGitHub\"").unwrap();
        assert_eq!(c.context, Some(5));
        assert_eq!(c.split, Some(true));
        assert_eq!(c.theme.as_deref(), Some("InspiredGitHub"));
    }

    #[test]
    fn typos_are_errors() {
        assert!(toml::from_str::<Config>("contxt = 5").is_err());
    }
}
