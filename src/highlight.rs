//! Syntax highlighting with syntect (the engine behind `bat`).
//!
//! Whole files are highlighted, not diff fragments, so multi-line strings and comments
//! keep correct colors.

use ratatui::style::{Color, Modifier, Style};
use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, Theme, ThemeSet};
use syntect::parsing::SyntaxSet;

pub type StyledLine = Vec<(Style, String)>;

/// Files longer than this are shown without highlighting to keep loading fast.
const MAX_LINES: usize = 20_000;

pub const DEFAULT_THEME: &str = "base16-ocean.dark";

pub struct Highlighter {
    syntaxes: SyntaxSet,
    theme: Theme,
}

impl Highlighter {
    pub fn new(theme_name: &str) -> Result<Self, String> {
        let mut themes = ThemeSet::load_defaults().themes;
        let theme = themes.remove(theme_name).ok_or_else(|| {
            format!(
                "unknown theme '{theme_name}'. Available: {}",
                theme_names().join(", ")
            )
        })?;
        Ok(Self {
            syntaxes: SyntaxSet::load_defaults_newlines(),
            theme,
        })
    }

    pub fn highlight(&self, path: &str, lines: &[String]) -> Option<Vec<StyledLine>> {
        if lines.is_empty() || lines.len() > MAX_LINES {
            return None;
        }
        let ext = path.rsplit('/').next()?.rsplit('.').next().unwrap_or("");
        let syntax = self
            .syntaxes
            .find_syntax_by_extension(ext)
            .or_else(|| self.syntaxes.find_syntax_by_first_line(&lines[0]))?;
        let mut h = HighlightLines::new(syntax, &self.theme);
        let mut out = Vec::with_capacity(lines.len());
        for line in lines {
            let with_nl = format!("{line}\n");
            let ranges = h.highlight_line(&with_nl, &self.syntaxes).ok()?;
            out.push(
                ranges
                    .into_iter()
                    .map(|(s, t)| (convert(s), t.trim_end_matches('\n').to_string()))
                    .filter(|(_, t)| !t.is_empty())
                    .collect(),
            );
        }
        Some(out)
    }
}

pub fn theme_names() -> Vec<String> {
    let mut v: Vec<String> = ThemeSet::load_defaults().themes.keys().cloned().collect();
    v.sort();
    v
}

fn convert(s: syntect::highlighting::Style) -> Style {
    let mut style = Style::default().fg(Color::Rgb(s.foreground.r, s.foreground.g, s.foreground.b));
    if s.font_style.contains(FontStyle::BOLD) {
        style = style.add_modifier(Modifier::BOLD);
    }
    if s.font_style.contains(FontStyle::ITALIC) {
        style = style.add_modifier(Modifier::ITALIC);
    }
    style
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_rust() {
        let h = Highlighter::new(DEFAULT_THEME).unwrap();
        let out = h.highlight("x.rs", &["fn main() {}".to_string()]).unwrap();
        let joined: String = out[0].iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(joined, "fn main() {}");
        assert!(out[0].len() > 1, "expected several styled spans");
    }

    #[test]
    fn unknown_theme_errors() {
        assert!(Highlighter::new("nope").is_err());
    }
}
