//! Shared UI pieces: navigation keys, bars, pop-ups, formatting helpers.

use chrono::{DateTime, Utc};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

/// Cursor movement shared by every list-like screen. vi/less letters and the usual
/// arrow/paging keys both work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    Up,
    Down,
    PageUp,
    PageDown,
    HalfUp,
    HalfDown,
    Top,
    Bottom,
}

pub fn ctrl(key: &KeyEvent, c: char) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char(c)
}

pub fn nav(key: &KeyEvent) -> Option<Nav> {
    if ctrl(key, 'd') {
        return Some(Nav::HalfDown);
    }
    if ctrl(key, 'u') {
        return Some(Nav::HalfUp);
    }
    if ctrl(key, 'f') {
        return Some(Nav::PageDown);
    }
    if ctrl(key, 'b') {
        return Some(Nav::PageUp);
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return None;
    }
    Some(match key.code {
        KeyCode::Char('j') | KeyCode::Down => Nav::Down,
        KeyCode::Char('k') | KeyCode::Up => Nav::Up,
        KeyCode::PageDown | KeyCode::Char(' ') => Nav::PageDown,
        KeyCode::PageUp | KeyCode::Char('b') => Nav::PageUp,
        KeyCode::Home | KeyCode::Char('g') => Nav::Top,
        KeyCode::End | KeyCode::Char('G') => Nav::Bottom,
        _ => return None,
    })
}

/// New cursor position after a movement, in a list of `len` items with `page` visible rows.
pub fn apply_nav(cursor: usize, len: usize, page: usize, n: Nav) -> usize {
    if len == 0 {
        return 0;
    }
    let page = page.max(1);
    let last = len - 1;
    match n {
        Nav::Up => cursor.saturating_sub(1),
        Nav::Down => (cursor + 1).min(last),
        Nav::PageUp => cursor.saturating_sub(page),
        Nav::PageDown => (cursor + page).min(last),
        Nav::HalfUp => cursor.saturating_sub(page / 2),
        Nav::HalfDown => (cursor + page / 2).min(last),
        Nav::Top => 0,
        Nav::Bottom => last,
    }
}

pub fn is_back(key: &KeyEvent) -> bool {
    matches!(key.code, KeyCode::Char('q') | KeyCode::Esc | KeyCode::Left)
        && !key.modifiers.contains(KeyModifiers::CONTROL)
}

pub fn is_open(key: &KeyEvent) -> bool {
    matches!(key.code, KeyCode::Enter | KeyCode::Right)
}

pub fn is_refresh(key: &KeyEvent) -> bool {
    ctrl(key, 'r') || key.code == KeyCode::Char('$')
}

/// Keeps the cursor visible with a few rows of margin; returns the new scroll offset.
pub fn follow(cursor: usize, scroll: usize, height: usize, len: usize) -> usize {
    if height == 0 {
        return 0;
    }
    let margin = 3.min(height / 4);
    let mut s = scroll;
    if cursor < s + margin {
        s = cursor.saturating_sub(margin);
    }
    if cursor + margin >= s + height {
        s = (cursor + margin + 1).saturating_sub(height);
    }
    s.min(len.saturating_sub(height.min(len)))
}

/// "3h ago", "just now", or a date for old timestamps.
pub fn ago(t: DateTime<Utc>) -> String {
    let a = age(t);
    match a.as_str() {
        "now" => "just now".into(),
        a if a.contains('-') => format!("on {a}"),
        a => format!("{a} ago"),
    }
}

/// Compact age for table columns: "now", "5m", "3h", "2d", "6w", or a date.
pub fn age(t: DateTime<Utc>) -> String {
    let secs = (Utc::now() - t).num_seconds().max(0);
    match secs {
        s if s < 60 => "now".into(),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s if s < 86_400 * 14 => format!("{}d", s / 86_400),
        s if s < 86_400 * 60 => format!("{}w", s / (86_400 * 7)),
        _ => t.format("%Y-%m-%d").to_string(),
    }
}

/// Cuts a string to fit `width` terminal columns.
pub fn truncate(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0;
    for ch in s.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if w + cw + 1 > width {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push('…');
    out
}

pub fn pad(s: &str, width: usize) -> String {
    let t = truncate(s, width);
    let w = t.width();
    format!("{t}{}", " ".repeat(width.saturating_sub(w)))
}

pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(10);
    let mut out = Vec::new();
    for para in text.lines() {
        if para.trim().is_empty() {
            out.push(String::new());
        } else {
            out.extend(
                textwrap::wrap(para, width)
                    .into_iter()
                    .map(|c| c.into_owned()),
            );
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// Colors, switched off entirely when NO_COLOR is set.
#[derive(Clone, Copy)]
pub struct Palette {
    pub color: bool,
}

impl Palette {
    pub fn bar(&self) -> Style {
        if self.color {
            Style::new()
                .bg(Color::Rgb(0x2b, 0x30, 0x3b))
                .fg(Color::Rgb(0xc0, 0xc5, 0xce))
        } else {
            Style::new().add_modifier(Modifier::REVERSED)
        }
    }
    pub fn key(&self) -> Style {
        if self.color {
            Style::new().fg(Color::Yellow).bold()
        } else {
            Style::new().bold()
        }
    }
    pub fn dim(&self) -> Style {
        if self.color {
            Style::new().fg(Color::DarkGray)
        } else {
            Style::new()
        }
    }
    pub fn heading(&self) -> Style {
        if self.color {
            Style::new().fg(Color::Cyan).bold()
        } else {
            Style::new().bold()
        }
    }
    pub fn cursor(&self) -> Style {
        if self.color {
            Style::new().bg(Color::Rgb(0x3a, 0x3f, 0x4b))
        } else {
            Style::new().add_modifier(Modifier::REVERSED)
        }
    }
    pub fn add_bg(&self) -> Style {
        if self.color {
            Style::new().bg(Color::Rgb(0x1e, 0x36, 0x24))
        } else {
            Style::new()
        }
    }
    pub fn del_bg(&self) -> Style {
        if self.color {
            Style::new().bg(Color::Rgb(0x42, 0x1f, 0x24))
        } else {
            Style::new()
        }
    }
    /// Changed words within an added line.
    pub fn add_emph(&self) -> Style {
        if self.color {
            Style::new().bg(Color::Rgb(0x2c, 0x5e, 0x3a))
        } else {
            Style::new().add_modifier(Modifier::UNDERLINED)
        }
    }
    pub fn del_emph(&self) -> Style {
        if self.color {
            Style::new().bg(Color::Rgb(0x7a, 0x2e, 0x37))
        } else {
            Style::new().add_modifier(Modifier::UNDERLINED)
        }
    }
    pub fn add_fg(&self) -> Style {
        if self.color {
            Style::new().fg(Color::Green)
        } else {
            Style::new()
        }
    }
    pub fn del_fg(&self) -> Style {
        if self.color {
            Style::new().fg(Color::Red)
        } else {
            Style::new()
        }
    }
    pub fn error(&self) -> Style {
        if self.color {
            Style::new().fg(Color::Red).bold()
        } else {
            Style::new().bold()
        }
    }
    pub fn ok(&self) -> Style {
        if self.color {
            Style::new().fg(Color::Green)
        } else {
            Style::new()
        }
    }
    pub fn comment(&self) -> Style {
        if self.color {
            Style::new().fg(Color::Rgb(0xe5, 0xc0, 0x7b))
        } else {
            Style::new()
        }
    }
}

/// A full-width bar with text on the left and right.
pub fn bar(f: &mut Frame, area: Rect, left: &str, right: &str, p: Palette) {
    let width = area.width as usize;
    let right = truncate(right, width / 2);
    let left_w = width.saturating_sub(right.width() + 1);
    let text = format!("{} {right}", pad(left, left_w));
    f.render_widget(Paragraph::new(text).style(p.bar()), area);
}

/// The mutt-style hint line: `key:action` pairs.
pub fn hints(f: &mut Frame, area: Rect, items: &[(&str, &str)], p: Palette) {
    let mut spans = vec![Span::raw(" ")];
    for (k, v) in items {
        spans.push(Span::styled(*k, p.key()));
        spans.push(Span::raw(format!(":{v}  ")));
    }
    f.render_widget(Paragraph::new(Line::from(spans)).style(p.bar()), area);
}

pub fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let [v] = Layout::vertical([Constraint::Length(h.min(area.height))])
        .flex(Flex::Center)
        .areas(area);
    let [r] = Layout::horizontal([Constraint::Length(w.min(area.width))])
        .flex(Flex::Center)
        .areas(v);
    r
}

pub fn help_popup(f: &mut Frame, title: &str, entries: &[(&str, &str)], p: Palette) {
    let key_w = entries.iter().map(|(k, _)| k.width()).max().unwrap_or(0);
    let lines: Vec<Line> = entries
        .iter()
        .map(|(k, d)| {
            if k.is_empty() {
                Line::styled(*d, p.heading())
            } else {
                Line::from(vec![
                    Span::styled(pad(k, key_w + 2), p.key()),
                    Span::raw(*d),
                ])
            }
        })
        .collect();
    let h = lines.len() as u16 + 2;
    let w = lines.iter().map(|l| l.width()).max().unwrap_or(20) as u16 + 4;
    let area = centered(f.area(), w.max(30), h);
    f.render_widget(Clear, area);
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(Block::bordered().title(format!(" {title} — any key closes "))),
        area,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nav_clamps() {
        assert_eq!(apply_nav(0, 10, 5, Nav::Up), 0);
        assert_eq!(apply_nav(8, 10, 5, Nav::PageDown), 9);
        assert_eq!(apply_nav(5, 10, 4, Nav::HalfUp), 3);
        assert_eq!(apply_nav(3, 0, 4, Nav::Down), 0);
    }

    #[test]
    fn follow_keeps_cursor_visible() {
        assert_eq!(follow(0, 0, 10, 100), 0);
        let s = follow(50, 0, 10, 100);
        assert!(50 >= s && 50 < s + 10);
        assert_eq!(follow(99, 0, 10, 100), 90);
    }

    #[test]
    fn truncation() {
        assert_eq!(truncate("hello", 10), "hello");
        assert_eq!(truncate("hello world", 6), "hello…");
        assert_eq!(pad("ab", 4), "ab  ");
    }
}
