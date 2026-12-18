//! The diff pager: every changed file in one scrollable view, with syntax highlighting,
//! context folding and inline comment threads.

use crate::app::{Action, Ctx, FileEntry, PrState, Prompt, PromptKind};
use crate::compose;
use crate::diff::{self, DiffLine, FileDiff, LineKind};
use crate::external::Run;
use crate::model::Side;
use crate::patch;
use crate::tasks::{Scope, ScreenId};
use crate::threads::{AUTO_FOLD_AT, Thread, ThreadItem, reaction_badges};
use crate::ui::{self, Palette};
use crate::viewed::ViewedStore;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use std::collections::{HashMap, HashSet};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub const HELP: &[(&str, &str)] = &[
    ("", "Diff pager"),
    ("]c [c", "next / previous change"),
    ("]f [f", "next / previous file"),
    ("Tab", "mark this file viewed, go to the next unviewed one"),
    ("v", "toggle viewed on this file"),
    ("z", "toggle full files / context only"),
    (
        "s",
        "toggle side-by-side (needs 120 columns); c comments on the right side",
    ),
    (
        "|",
        "pipe this view's diff to a command (e.g. delta, vim -R -, wl-copy)",
    ),
    (
        "Enter",
        "show hidden lines; fold or unfold a comment thread",
    ),
    ("o", "fold or unfold the comment thread under the cursor"),
    ("/  n N", "search; next / previous match"),
    ("", "Comments (written in $VISUAL / $EDITOR)"),
    ("c", "comment on the diff line under the cursor"),
    ("C", "comment on the whole PR"),
    ("r", "reply to the comment under the cursor"),
    ("e", "edit the comment under the cursor (yours only)"),
    ("d", "delete the comment under the cursor (yours only)"),
    ("+", "react to the comment under the cursor"),
    ("", "Pull request"),
    ("a A", "approve / revoke your approval"),
    ("M", "merge (choose fast-forward, squash or three-way)"),
    ("X", "close without merging"),
];

#[derive(Debug, Clone, PartialEq)]
pub enum RowKind {
    FileHeader,
    Notice(String),
    Line {
        idx: usize,
        line: DiffLine,
        /// Side by side: the removed line shown to the left of this added one.
        pair: Option<usize>,
    },
    Hidden {
        start: usize,
        len: usize,
    },
    CommentHeader {
        thread: usize,
        item: usize,
        id: String,
    },
    CommentBody {
        thread: usize,
        item: usize,
        depth: usize,
        text: String,
        id: String,
    },
    Folded {
        thread: usize,
        depth: usize,
        hidden: usize,
        id: String,
    },
    Blank,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub file: usize,
    pub kind: RowKind,
}

/// What the pager shows: the whole PR (with comments and viewed marks) or one commit.
pub struct View<'a> {
    pub state: &'a PrState,
    /// None until the file list has loaded.
    pub files: Option<&'a [FileEntry]>,
    pub threads: &'a [Thread],
    pub whole: bool,
}

impl<'a> View<'a> {
    pub fn new(state: &'a PrState, scope: &Scope) -> Self {
        match scope {
            None => View {
                state,
                files: state.files.as_deref(),
                threads: state.threads.as_deref().unwrap_or(&[]),
                whole: true,
            },
            Some(c) => View {
                state,
                files: state.commit_files.get(c).map(|v| v.as_slice()),
                threads: &[],
                whole: false,
            },
        }
    }

    fn file(&self, i: usize) -> Option<&'a FileEntry> {
        self.files?.get(i)
    }

    fn is_viewed(&self, viewed: &ViewedStore, i: usize) -> bool {
        self.whole && self.state.is_viewed(viewed, i)
    }

    fn loading(&self) -> bool {
        self.files
            .is_none_or(|f| f.iter().any(|e| e.diff.is_none()))
    }
}

/// What the cursor was on, so it can stay put when rows are rebuilt.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Anchor {
    File(usize),
    Line(usize, usize),
    /// A comment, by id: stays put when threads are reloaded.
    Comment(String),
}

pub struct PagerScreen {
    pub id: ScreenId,
    /// None for all changes, or the commit being shown.
    pub scope: Scope,
    start_file: Option<usize>,
    placed: bool,
    rows: Vec<Row>,
    built: Option<(u64, usize, bool, bool)>,
    /// Side-by-side, once the user has toggled it; until then the configured default.
    split: Option<bool>,
    /// The last command given to `|`, offered again.
    last_pipe: String,
    cursor: usize,
    scroll: usize,
    page: usize,
    full: bool,
    /// Fold state the user chose, by root comment id; other threads use the default.
    folds: HashMap<String, bool>,
    expanded: HashSet<(usize, usize)>,
    anchor: Option<Anchor>,
    search: Option<String>,
    pending: Option<char>,
    /// Put the cursor row at the top of the screen on the next draw (after file jumps).
    pin_top: bool,
    /// Cursor at the last draw; the scroll margin only applies when it has moved.
    drawn_cursor: usize,
    /// Width at the last draw.
    width: usize,
}

impl PagerScreen {
    pub fn new(start_file: Option<usize>) -> Self {
        Self::scoped(None, start_file)
    }

    /// A pager over one commit's changes.
    pub fn scoped(scope: Scope, start_file: Option<usize>) -> Self {
        Self {
            id: super::new_id(),
            scope,
            start_file,
            placed: false,
            rows: vec![],
            built: None,
            split: None,
            last_pipe: String::new(),
            cursor: 0,
            scroll: 0,
            page: 10,
            full: false,
            folds: HashMap::new(),
            expanded: HashSet::new(),
            anchor: None,
            search: None,
            pending: None,
            pin_top: false,
            drawn_cursor: usize::MAX,
            width: 0,
        }
    }

    fn current_file(&self) -> Option<usize> {
        self.rows.get(self.cursor).map(|r| r.file)
    }

    fn anchor_of(&self, i: usize) -> Option<Anchor> {
        let r = self.rows.get(i)?;
        Some(match &r.kind {
            RowKind::Line { idx, .. } => Anchor::Line(r.file, *idx),
            RowKind::Hidden { start, .. } => Anchor::Line(r.file, *start),
            RowKind::CommentHeader { id, .. }
            | RowKind::CommentBody { id, .. }
            | RowKind::Folded { id, .. } => Anchor::Comment(id.clone()),
            _ => Anchor::File(r.file),
        })
    }

    fn find_anchor(&self, a: &Anchor) -> Option<usize> {
        let exact = self.rows.iter().position(|r| match (a, &r.kind) {
            (Anchor::Line(f, i), RowKind::Line { idx, pair, .. }) => {
                r.file == *f && (idx == i || *pair == Some(*i))
            }
            (Anchor::Line(f, i), RowKind::Hidden { start, len }) => {
                r.file == *f && (*start..start + len).contains(i)
            }
            (Anchor::Comment(c), RowKind::CommentHeader { id, .. }) => id == c,
            (Anchor::Comment(c), RowKind::Folded { id, .. }) => id == c,
            (Anchor::File(f), RowKind::FileHeader) => r.file == *f,
            _ => false,
        });
        exact.or_else(|| match a {
            Anchor::Line(f, _) => self.find_anchor(&Anchor::File(*f)),
            _ => None,
        })
    }

    /// The (thread, item) of the comment under the cursor.
    fn comment_at(&self) -> Option<(usize, usize)> {
        match &self.rows.get(self.cursor)?.kind {
            RowKind::CommentHeader { thread, item, .. }
            | RowKind::CommentBody { thread, item, .. } => Some((*thread, *item)),
            RowKind::Folded { thread, .. } => Some((*thread, 0)),
            _ => None,
        }
    }

    /// Marks rows stale, remembering where the cursor is.
    fn invalidate(&mut self) {
        if self.anchor.is_none() {
            self.anchor = self.anchor_of(self.cursor);
        }
        self.built = None;
    }

    fn rebuild_if_needed(&mut self, state: &PrState, width: usize, context: usize, split: bool) {
        let key = (state.version, width, self.full, split);
        if self.built == Some(key) {
            return;
        }
        let anchor = self.anchor.take().or_else(|| self.anchor_of(self.cursor));
        // Where the cursor sits on screen, so rows loading above it don't move the view.
        let offset = self.cursor.saturating_sub(self.scroll);
        let folds = &self.folds;
        let is_folded = |_: usize, t: &Thread| {
            *folds
                .get(&t.root().id)
                .unwrap_or(&(t.items.len() >= AUTO_FOLD_AT))
        };
        let context = if self.full { None } else { Some(context) };
        let view = View::new(state, &self.scope);
        self.rows = build_rows(
            &view,
            context,
            &is_folded,
            &self.expanded,
            width.saturating_sub(gutter_width(&view)),
            split,
        );
        self.built = Some(key);

        if !self.placed && view.files.is_some() {
            self.placed = true;
            if let Some(f) = self.start_file
                && let Some(i) = self.find_anchor(&Anchor::File(f))
            {
                self.cursor = i;
                self.pin_top = true;
            }
        } else if let Some(i) = anchor.and_then(|a| self.find_anchor(&a)) {
            // Same row, new index: not a user move, so keep its place on screen.
            let moved = self.drawn_cursor != self.cursor;
            self.cursor = i;
            self.scroll = i.saturating_sub(offset);
            if !moved {
                self.drawn_cursor = i;
            }
        }
        self.cursor = self.cursor.min(self.rows.len().saturating_sub(1));
    }

    /// Side by side right now: wanted, and the window is wide enough.
    fn is_split(&self, default: bool) -> bool {
        self.split.unwrap_or(default) && self.width >= MIN_SPLIT_WIDTH
    }

    fn jump(&mut self, forward: bool, pred: impl Fn(&[Row], usize) -> bool) -> bool {
        let n = self.rows.len();
        let found = if forward {
            (self.cursor + 1..n).find(|&i| pred(&self.rows, i))
        } else {
            (0..self.cursor).rev().find(|&i| pred(&self.rows, i))
        };
        if let Some(i) = found {
            self.cursor = i;
        }
        found.is_some()
    }

    /// Moves to the next match; returns an error message if there is none.
    fn search_next(&mut self, state: &PrState, forward: bool) -> Option<String> {
        let Some(q) = self.search.clone().filter(|q| !q.is_empty()) else {
            return Some("No search yet: press / first.".into());
        };
        let q = q.to_lowercase();
        let n = self.rows.len();
        if n == 0 {
            return Some("Nothing loaded yet.".into());
        }
        let order: Vec<usize> = if forward {
            (self.cursor + 1..n)
                .chain(0..=self.cursor.min(n.saturating_sub(1)))
                .collect()
        } else {
            (0..self.cursor)
                .rev()
                .chain((self.cursor..n).rev())
                .collect()
        };
        for i in order {
            let row = &self.rows[i];
            if let RowKind::Hidden { start, len } = row.kind {
                // Search inside folded context too, and unfold it on a hit.
                if let Some(d) = file_diff(&View::new(state, &self.scope), row.file) {
                    let hit = (start..start + len)
                        .find(|&j| d.text(&d.lines[j]).to_lowercase().contains(&q));
                    if let Some(j) = hit {
                        self.expanded.insert((row.file, start));
                        self.anchor = Some(Anchor::Line(row.file, j));
                        self.built = None;
                        return None;
                    }
                }
            } else if row_text(&View::new(state, &self.scope), row)
                .is_some_and(|t| t.to_lowercase().contains(&q))
            {
                self.cursor = i;
                return None;
            }
        }
        Some(format!("Not found: {q}"))
    }

    fn toggle_fold(&mut self, state: &PrState) -> bool {
        let Some((thread, _)) = self.comment_at() else {
            return false;
        };
        let Some(t) = View::new(state, &self.scope).threads.get(thread) else {
            return false;
        };
        let root = t.root().id.clone();
        let folded = *self
            .folds
            .get(&root)
            .unwrap_or(&(t.items.len() >= AUTO_FOLD_AT));
        self.folds.insert(root.clone(), !folded);
        self.anchor = Some(Anchor::Comment(root));
        self.built = None;
        true
    }

    /// Handles the comment keys: c C r e d +.
    fn comment_key(&self, c: char, state: &PrState) -> Result<Action, String> {
        if let Some(r) = super::pr_action(c, state) {
            return r;
        }
        let view = View::new(state, &self.scope);
        if !view.whole && matches!(c, 'c' | 'r' | 'e' | 'd' | '+') {
            return Err(
                "Comments are shown in the All changes view (q, then choose All changes).".into(),
            );
        }
        let under = self
            .comment_at()
            .and_then(|(t, i)| Some((view.threads.get(t)?, i)));
        let need = || under.ok_or_else(|| "Move the cursor onto a comment first.".to_string());
        Ok(match c {
            'C' => Action::Edit(compose::general_comment(state)?),
            'c' => {
                match self.rows.get(self.cursor) {
                    Some(Row {
                        file,
                        kind: RowKind::Line { idx, .. },
                    }) => Action::Edit(compose::inline_comment(state, *file, *idx)?),
                    _ => return Err(
                        "Move to a diff line to comment on it, or press C to comment on the PR."
                            .into(),
                    ),
                }
            }
            'r' => {
                let (t, i) = need()?;
                Action::Edit(compose::reply(state, t, i))
            }
            'e' => {
                let (t, i) = need()?;
                Action::Edit(compose::edit(state, &t.items[i])?)
            }
            'd' => {
                let (t, i) = need()?;
                Action::Choose(compose::delete(&t.items[i])?)
            }
            '+' => {
                let (t, i) = need()?;
                Action::Choose(compose::react(&t.items[i]))
            }
            _ => Action::None,
        })
    }

    pub fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx) -> Action {
        let Some(state) = ctx.pr.as_mut() else {
            return Action::Pop;
        };

        if let Some(prefix) = self.pending.take() {
            let forward = prefix == ']';
            match key.code {
                KeyCode::Char('c') => {
                    let found = self.jump(forward, |rows, i| {
                        is_change(&rows[i]) && !(i > 0 && is_change(&rows[i - 1]))
                    });
                    if !found {
                        ctx.info("No more changes.");
                    }
                }
                KeyCode::Char('f') => {
                    if self.jump(forward, |rows, i| rows[i].kind == RowKind::FileHeader) {
                        self.pin_top = true;
                    } else {
                        ctx.info("No more files.");
                    }
                }
                _ => {}
            }
            return Action::None;
        }

        if let Some(n) = ui::nav(&key) {
            self.cursor = ui::apply_nav(self.cursor, self.rows.len(), self.page, n);
            return Action::None;
        }
        if ui::is_back(&key) {
            if self.scope.is_none() {
                state.last_file = self.current_file();
            }
            return Action::Pop;
        }
        match key.code {
            KeyCode::Char(c @ (']' | '[')) => self.pending = Some(c),
            KeyCode::Tab => {
                let view = View::new(state, &self.scope);
                let Some(files) = view.files else {
                    return Action::None;
                };
                let cur = self.current_file().unwrap_or(0);
                let n = files.len();
                let next = if view.whole {
                    if files.get(cur).is_some_and(|f| f.diff.is_some()) {
                        state.set_viewed(ctx.viewed, cur, true);
                    }
                    (1..=n)
                        .map(|k| (cur + k) % n)
                        .find(|&i| !state.is_viewed(ctx.viewed, i))
                } else {
                    // Viewed marks belong to the whole PR; in a commit Tab just moves on.
                    (cur + 1 < n).then_some(cur + 1)
                };
                match next.and_then(|f| self.find_anchor(&Anchor::File(f))) {
                    Some(i) => {
                        self.cursor = i;
                        self.pin_top = true;
                    }
                    None => ctx.info("All files viewed. q returns to the overview."),
                }
            }
            KeyCode::Char('v') if self.scope.is_some() => {
                ctx.fail("Viewed marks apply to the All changes view.");
            }
            KeyCode::Char('v') => {
                if let Some(f) = self.current_file() {
                    let on = !state.is_viewed(ctx.viewed, f);
                    state.set_viewed(ctx.viewed, f, on);
                }
            }
            KeyCode::Char('z') => {
                self.full = !self.full;
                self.invalidate();
                let msg = if self.full {
                    "Showing full files.".to_string()
                } else {
                    format!("Showing {} lines of context.", ctx.settings.context_lines)
                };
                ctx.info(msg);
            }
            KeyCode::Char('s') => {
                let on = !self.split.unwrap_or(ctx.settings.split);
                self.split = Some(on);
                self.invalidate();
                if !on {
                    ctx.info("Unified view.");
                } else if self.width < MIN_SPLIT_WIDTH {
                    ctx.info(format!(
                        "Side by side needs {MIN_SPLIT_WIDTH} columns (this is {}); it starts when the window is wider.",
                        self.width
                    ));
                } else {
                    ctx.info("Side by side.");
                }
            }
            KeyCode::Char('|') => {
                return Action::Prompt(Prompt {
                    kind: PromptKind::Pipe,
                    label: "Pipe diff to: ".into(),
                    input: self.last_pipe.clone(),
                });
            }
            KeyCode::Char('o') => {
                self.toggle_fold(state);
            }
            KeyCode::Enter => {
                if let Some(Row {
                    file,
                    kind: RowKind::Hidden { start, .. },
                }) = self.rows.get(self.cursor)
                {
                    self.expanded.insert((*file, *start));
                    self.anchor = Some(Anchor::Line(*file, *start));
                    self.built = None;
                } else {
                    self.toggle_fold(state);
                }
            }
            KeyCode::Char('/') => {
                return Action::Prompt(Prompt {
                    kind: PromptKind::Search,
                    label: "Search: ".into(),
                    input: String::new(),
                });
            }
            KeyCode::Char(c @ ('c' | 'C' | 'r' | 'e' | 'd' | '+' | 'a' | 'A' | 'M' | 'X')) => {
                match self.comment_key(c, state) {
                    Ok(action) => return action,
                    Err(e) => ctx.fail(e),
                }
            }
            KeyCode::Char(c @ ('n' | 'N')) => {
                if let Some(e) = self.search_next(state, c == 'n') {
                    *ctx.message = Some((e, true));
                }
            }
            _ if ui::is_refresh(&key) => {
                let (repo, id) = (state.repo.clone(), state.pr_id.clone());
                self.invalidate();
                ctx.open_pr(&repo, &id);
            }
            _ => {}
        }
        Action::None
    }

    pub fn on_prompt(&mut self, kind: PromptKind, text: Option<String>, ctx: &mut Ctx) -> Action {
        if kind == PromptKind::Pipe {
            let Some(cmd) = text.filter(|t| !t.trim().is_empty()) else {
                return Action::None;
            };
            self.last_pipe = cmd.clone();
            let Some(state) = ctx.pr.as_ref() else {
                return Action::None;
            };
            return match pipe_input(&View::new(state, &self.scope), ctx.settings.context_lines) {
                Ok(input) => Action::Run(Run::Pipe { cmd, input }),
                Err(e) => {
                    ctx.fail(e);
                    Action::None
                }
            };
        }
        if let Some(t) = text {
            self.search = Some(t);
            let err = ctx
                .pr
                .as_ref()
                .and_then(|state| self.search_next(state, true));
            if let Some(e) = err {
                *ctx.message = Some((e, true));
            }
        }
        Action::None
    }

    pub fn title(&self, pr: Option<&PrState>, viewed: &ViewedStore) -> (String, String) {
        let Some(state) = pr else {
            return (String::new(), String::new());
        };
        let title = match &state.pr {
            Some(p) => format!("#{} {}", p.id, p.title),
            None => format!("#{}", state.pr_id),
        };
        let mut mode = if self.full { "full" } else { "context" }.to_string();
        if self.built.is_some_and(|b| b.3) {
            mode.push_str(" · split");
        }
        let view = View::new(state, &self.scope);
        let scope = match &self.scope {
            None => String::new(),
            Some(c) => match state.commit(c) {
                Some(ci) => format!("commit {} · ", ci.short_id()),
                None => format!("commit {} · ", &c[..c.len().min(7)]),
            },
        };
        let right = match (self.current_file(), view.files) {
            (Some(f), Some(files)) if !files.is_empty() => {
                let mark = if view.is_viewed(viewed, f) {
                    " ✓"
                } else {
                    ""
                };
                format!(
                    "{}/{} {}{mark} · {mode}",
                    f + 1,
                    files.len(),
                    files[f].change.path()
                )
            }
            _ => mode.to_string(),
        };
        (title, format!("{scope}{right}"))
    }

    pub fn hints(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("]c", "next change"),
            ("]f", "next file"),
            ("Tab", "viewed+next"),
            ("s", "split"),
            ("z", "context"),
            ("/", "search"),
            ("c", "comment"),
            ("r", "reply"),
            ("?", "help"),
            ("q", "back"),
        ]
    }

    pub fn render(&mut self, f: &mut Frame, area: Rect, ctx: &mut Ctx) {
        let p = ctx.palette;
        let Some(state) = ctx.pr.as_ref() else { return };
        let width = area.width as usize;
        self.page = area.height as usize;
        self.width = width;
        let split = self.is_split(ctx.settings.split);
        self.rebuild_if_needed(state, width, ctx.settings.context_lines, split);
        if std::mem::take(&mut self.pin_top) {
            self.scroll = self.cursor;
        } else if self.cursor != self.drawn_cursor {
            self.scroll = ui::follow(self.cursor, self.scroll, self.page, self.rows.len());
        } else if self.cursor < self.scroll || self.cursor >= self.scroll + self.page {
            self.scroll = ui::follow(self.cursor, self.cursor, self.page, self.rows.len());
        }
        self.drawn_cursor = self.cursor;

        let view = View::new(state, &self.scope);
        let gutter = gutter_width(&view);
        let lines: Vec<Line> = (self.scroll..self.rows.len().min(self.scroll + self.page))
            .map(|i| {
                render_row(
                    &view,
                    ctx.viewed,
                    &self.rows[i],
                    split,
                    i == self.cursor,
                    width,
                    gutter,
                    p,
                )
            })
            .collect();
        if lines.is_empty() {
            let msg = if view.loading() {
                "  Loading…"
            } else {
                "  No changes."
            };
            f.render_widget(Paragraph::new(Line::styled(msg, p.dim())), area);
        } else {
            f.render_widget(Paragraph::new(lines), area);
        }
    }
}

fn is_change(r: &Row) -> bool {
    matches!(
        r.kind,
        RowKind::Line {
            line: DiffLine {
                kind: LineKind::Add | LineKind::Delete,
                ..
            },
            ..
        }
    )
}

fn file_diff<'a>(v: &View<'a>, file: usize) -> Option<&'a FileDiff> {
    v.file(file)?
        .diff
        .as_ref()?
        .as_ref()
        .ok()
        .map(|d| d.as_ref())
}

fn row_text<'a>(v: &View<'a>, row: &'a Row) -> Option<&'a str> {
    match &row.kind {
        RowKind::Line { line, .. } => Some(file_diff(v, row.file)?.text(line)),
        RowKind::FileHeader => Some(v.file(row.file)?.change.path()),
        RowKind::CommentBody { text, .. } | RowKind::Notice(text) => Some(text),
        RowKind::CommentHeader { thread, item, .. } => {
            Some(&v.threads.get(*thread)?.items.get(*item)?.comment.author)
        }
        _ => None,
    }
}

/// Columns used before the code: cursor marker, two line numbers, separator and sign.
pub fn gutter_width(v: &View) -> usize {
    2 * digits(v) + 6
}

fn digits(v: &View) -> usize {
    let max = v
        .files
        .into_iter()
        .flatten()
        .filter_map(|f| f.diff.as_ref()?.as_ref().ok())
        .map(|d| d.old_lines.len().max(d.new_lines.len()))
        .max()
        .unwrap_or(0);
    max.to_string().len().max(3)
}

/// Builds every pager row. `context` is None for full files. `text_width` is the room
/// left for code and comments after the gutter.
#[allow(clippy::needless_range_loop)] // parallel arrays indexed by diff line
pub fn build_rows(
    v: &View,
    context: Option<usize>,
    is_folded: &dyn Fn(usize, &Thread) -> bool,
    expanded: &HashSet<(usize, usize)>,
    text_width: usize,
    split: bool,
) -> Vec<Row> {
    let Some(files) = v.files else {
        return vec![];
    };
    let threads = v.threads;

    // Which file and line each current inline thread belongs to.
    let mut at_line: HashMap<(usize, Side, u32), Vec<usize>> = HashMap::new();
    let mut in_file: HashMap<usize, Vec<usize>> = HashMap::new();
    for (ti, t) in threads.iter().enumerate() {
        let Some(loc) = t.location.as_ref().filter(|_| !t.outdated) else {
            continue;
        };
        let file = files.iter().position(|f| {
            let blob = match loc.side {
                Side::After => f.change.after.as_ref(),
                Side::Before => f.change.before.as_ref(),
            };
            blob.is_some_and(|b| b.path == loc.path)
        });
        if let Some(fi) = file {
            at_line
                .entry((fi, loc.side, loc.line))
                .or_default()
                .push(ti);
            in_file.entry(fi).or_default().push(ti);
        }
    }

    let mut rows = vec![];
    for (fi, entry) in files.iter().enumerate() {
        rows.push(Row {
            file: fi,
            kind: RowKind::FileHeader,
        });
        let notice = |s: &str| Row {
            file: fi,
            kind: RowKind::Notice(s.to_string()),
        };
        let diff = match &entry.diff {
            None => {
                rows.push(notice("loading…"));
                rows.push(Row {
                    file: fi,
                    kind: RowKind::Blank,
                });
                continue;
            }
            Some(Err(e)) => {
                rows.push(notice(&format!("could not load: {e}")));
                rows.push(Row {
                    file: fi,
                    kind: RowKind::Blank,
                });
                continue;
            }
            Some(Ok(d)) => d,
        };
        if diff.binary {
            rows.push(notice("binary file"));
        } else if diff.lines.is_empty() {
            rows.push(notice("empty file"));
        }

        let mut placed: HashSet<usize> = HashSet::new();
        let anchors: Vec<Vec<usize>> = diff
            .lines
            .iter()
            .map(|l| {
                let mut v = vec![];
                if let Some(n) = l.new {
                    v.extend(
                        at_line
                            .get(&(fi, Side::After, n as u32 + 1))
                            .into_iter()
                            .flatten(),
                    );
                }
                if let Some(o) = l.old {
                    v.extend(
                        at_line
                            .get(&(fi, Side::Before, o as u32 + 1))
                            .into_iter()
                            .flatten(),
                    );
                }
                v.retain(|t| placed.insert(*t));
                v
            })
            .collect();

        let n = diff.lines.len();
        let visible: Vec<bool> = match context {
            None => vec![true; n],
            Some(c) => {
                let mut vis = vec![false; n];
                for i in 0..n {
                    if diff.lines[i].kind != LineKind::Context || !anchors[i].is_empty() {
                        for v in vis
                            .iter_mut()
                            .take((i + c + 1).min(n))
                            .skip(i.saturating_sub(c))
                        {
                            *v = true;
                        }
                    }
                }
                vis
            }
        };

        let mut i = 0;
        while i < n {
            if !visible[i] {
                let start = i;
                while i < n && !visible[i] {
                    i += 1;
                }
                if expanded.contains(&(fi, start)) {
                    for j in start..i {
                        push_line(
                            &mut rows, fi, j, diff, split, &anchors, threads, is_folded, text_width,
                        );
                    }
                } else {
                    rows.push(Row {
                        file: fi,
                        kind: RowKind::Hidden {
                            start,
                            len: i - start,
                        },
                    });
                }
                continue;
            }
            push_line(
                &mut rows, fi, i, diff, split, &anchors, threads, is_folded, text_width,
            );
            i += 1;
        }

        // Threads on lines that aren't in this diff (e.g. past the end of the file).
        let leftover: Vec<usize> = in_file
            .get(&fi)
            .into_iter()
            .flatten()
            .copied()
            .filter(|t| !placed.contains(t))
            .collect();
        for t in leftover {
            push_thread(
                &mut rows,
                fi,
                t,
                &threads[t],
                is_folded(t, &threads[t]),
                text_width,
            );
        }
        rows.push(Row {
            file: fi,
            kind: RowKind::Blank,
        });
    }
    rows
}

#[allow(clippy::too_many_arguments)]
fn push_line(
    rows: &mut Vec<Row>,
    file: usize,
    idx: usize,
    diff: &FileDiff,
    split: bool,
    anchors: &[Vec<usize>],
    threads: &[Thread],
    is_folded: &dyn Fn(usize, &Thread) -> bool,
    width: usize,
) {
    let line = diff.lines[idx];
    let mut push = |idx: usize, pair: Option<usize>, ts: Vec<usize>| {
        rows.push(Row {
            file,
            kind: RowKind::Line {
                idx,
                line: diff.lines[idx],
                pair,
            },
        });
        for t in ts {
            push_thread(rows, file, t, &threads[t], is_folded(t, &threads[t]), width);
        }
    };
    if !split || line.kind == LineKind::Context {
        push(idx, None, anchors[idx].clone());
        return;
    }
    // Side by side, a change block (removed lines, then added ones) is laid out all at
    // once from its first line.
    let starts_block = idx == 0
        || match diff.lines[idx - 1].kind {
            LineKind::Context => true,
            LineKind::Add => line.kind == LineKind::Delete,
            LineKind::Delete => false,
        };
    if !starts_block {
        return;
    }
    for (d, a) in diff::split_rows(&diff.lines, &diff.partner, idx) {
        match (d, a) {
            (Some(d), Some(a)) => {
                let ts = anchors[d].iter().chain(&anchors[a]).copied().collect();
                push(a, Some(d), ts);
            }
            (Some(x), None) | (None, Some(x)) => push(x, None, anchors[x].clone()),
            (None, None) => {}
        }
    }
}

/// The diff of every file in the view as one git-style patch.
pub fn pipe_input(v: &View, context: usize) -> Result<String, String> {
    let files = v.files.ok_or("Nothing loaded yet.")?;
    let mut out = String::new();
    for f in files {
        match &f.diff {
            None => return Err("Still loading; try again in a moment.".into()),
            Some(Err(e)) => return Err(format!("{}: {e}", f.change.path())),
            Some(Ok(d)) => out.push_str(&patch::file_patch(&f.change, d, context)),
        }
    }
    Ok(out)
}

fn push_thread(
    rows: &mut Vec<Row>,
    file: usize,
    ti: usize,
    t: &Thread,
    folded: bool,
    width: usize,
) {
    let shown = if folded { 1 } else { t.items.len() };
    for (ii, item) in t.items.iter().enumerate().take(shown) {
        rows.push(Row {
            file,
            kind: RowKind::CommentHeader {
                thread: ti,
                item: ii,
                id: item.comment.id.clone(),
            },
        });
        for text in comment_body(item, width) {
            rows.push(Row {
                file,
                kind: RowKind::CommentBody {
                    thread: ti,
                    item: ii,
                    depth: item.depth,
                    text,
                    id: item.comment.id.clone(),
                },
            });
        }
    }
    if folded && t.items.len() > 1 {
        rows.push(Row {
            file,
            kind: RowKind::Folded {
                thread: ti,
                depth: 1,
                hidden: t.items.len() - 1,
                id: t.root().id.clone(),
            },
        });
    }
}

fn indent(depth: usize) -> usize {
    depth.min(4) * 2
}

fn comment_body(item: &ThreadItem, width: usize) -> Vec<String> {
    let w = width.saturating_sub(4 + indent(item.depth));
    if item.comment.deleted {
        vec!["(deleted)".into()]
    } else {
        ui::wrap(&item.comment.content, w)
    }
}

fn comment_header(item: &ThreadItem) -> String {
    let c = &item.comment;
    let arrow = if item.depth > 0 { "↳ " } else { "💬 " };
    let badges = reaction_badges(c);
    let badges = if badges.is_empty() {
        String::new()
    } else {
        format!("  {badges}")
    };
    format!("{arrow}{} · {}{badges}", c.author, ui::ago(c.created))
}

/// A whole thread as lines for the overview, each with the index of its comment.
pub fn thread_lines(
    t: &Thread,
    width: usize,
    base: usize,
    p: Palette,
) -> Vec<(Line<'static>, usize)> {
    let mut out = vec![];
    for (i, item) in t.items.iter().enumerate() {
        let pad = " ".repeat(base + indent(item.depth));
        out.push((
            Line::styled(format!("{pad}{}", comment_header(item)), p.comment()),
            i,
        ));
        for l in comment_body(item, width.saturating_sub(base)) {
            out.push((Line::raw(format!("{pad}  {l}")), i));
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn render_row(
    v: &View,
    viewed: &ViewedStore,
    row: &Row,
    split: bool,
    is_cursor: bool,
    width: usize,
    gutter: usize,
    p: Palette,
) -> Line<'static> {
    let marker = if is_cursor {
        Span::styled("▌", p.key())
    } else {
        Span::raw(" ")
    };
    let d = (gutter - 6) / 2;
    let blank_gutter = " ".repeat(gutter - 1);
    let mut line = match &row.kind {
        RowKind::FileHeader => {
            let Some(entry) = v.file(row.file) else {
                return Line::raw("");
            };
            let mut text = format!("▾ {}  {}", entry.change.path(), entry.change.kind.letter());
            if let (Some(b), Some(a)) = (&entry.change.before, &entry.change.after)
                && b.path != a.path
            {
                text = format!("▾ {} → {}  R", b.path, a.path);
            }
            if let Some(Ok(d)) = &entry.diff {
                text.push_str(&format!("  +{} −{}", d.additions, d.deletions));
            }
            if v.is_viewed(viewed, row.file) {
                text.push_str("  ✓ viewed");
            }
            let l = Line::from(vec![
                marker,
                Span::raw(ui::pad(&text, width.saturating_sub(1))),
            ]);
            return l.style(p.bar());
        }
        RowKind::Blank => Line::from(marker),
        RowKind::Notice(s) => Line::from(vec![
            marker,
            Span::raw(blank_gutter),
            Span::styled(s.clone(), p.dim()),
        ]),
        RowKind::Hidden { len, .. } => Line::from(vec![
            marker,
            Span::raw(blank_gutter),
            Span::styled(
                format!("⋯ {len} unchanged lines (Enter shows them)"),
                p.dim(),
            ),
        ]),
        RowKind::CommentHeader { thread, item, .. } => {
            let Some(it) = v.threads.get(*thread).and_then(|t| t.items.get(*item)) else {
                return Line::raw("");
            };
            Line::from(vec![
                marker,
                Span::raw(blank_gutter),
                Span::styled(format!("┃ {}", " ".repeat(indent(it.depth))), p.comment()),
                Span::styled(
                    ui::truncate(&comment_header(it), width.saturating_sub(gutter + 2)),
                    p.comment(),
                ),
            ])
        }
        RowKind::CommentBody { depth, text, .. } => Line::from(vec![
            marker,
            Span::raw(blank_gutter),
            Span::styled("┃ ", p.comment()),
            Span::raw(format!("{}  {text}", " ".repeat(indent(*depth)))),
        ]),
        RowKind::Folded { depth, hidden, .. } => Line::from(vec![
            marker,
            Span::raw(blank_gutter),
            Span::styled("┃ ", p.comment()),
            Span::styled(
                format!("{}… {hidden} more (o expands)", " ".repeat(indent(*depth))),
                p.dim(),
            ),
        ]),
        RowKind::Line { idx, line, pair } if split => {
            let Some(diff) = file_diff(v, row.file) else {
                return Line::raw("");
            };
            let half_l = width.saturating_sub(2) / 2;
            let half_r = width.saturating_sub(2) - half_l;
            // Left: the old line (context, removed, or a pair's removed half).
            let left = match (line.kind, pair) {
                (_, Some(j)) => Some((*j, diff.lines[*j])),
                (LineKind::Context | LineKind::Delete, None) => Some((*idx, *line)),
                (LineKind::Add, None) => None,
            };
            let right = match line.kind {
                LineKind::Delete => None,
                _ => Some((*idx, *line)),
            };
            let mut spans = vec![marker];
            spans.extend(side_cell(diff, left, Side::Before, half_l, d, p));
            spans.push(Span::styled("│", p.dim()));
            spans.extend(side_cell(diff, right, Side::After, half_r, d, p));
            Line::from(spans)
        }
        RowKind::Line { idx, line, .. } => {
            let Some(diff) = file_diff(v, row.file) else {
                return Line::raw("");
            };
            let num = |n: Option<usize>| {
                n.map(|n| format!("{:>d$}", n + 1))
                    .unwrap_or_else(|| " ".repeat(d))
            };
            let (sign, bg, fg) = match line.kind {
                LineKind::Add => ("+", p.add_bg(), p.add_fg()),
                LineKind::Delete => ("-", p.del_bg(), p.del_fg()),
                LineKind::Context => (" ", Style::new(), Style::new()),
            };
            let mut spans = vec![
                marker,
                Span::styled(format!("{} {} │", num(line.old), num(line.new)), p.dim()),
                Span::styled(format!("{sign} "), fg),
            ];
            let room = width.saturating_sub(gutter);
            spans.extend(code_spans(diff, *idx, line, room, p));
            let mut l = Line::from(spans);
            if line.kind != LineKind::Context {
                l = l.patch_style(bg);
            }
            l
        }
    };
    if is_cursor {
        let used = line.width();
        line.spans
            .push(Span::raw(" ".repeat(width.saturating_sub(used))));
        line = line.patch_style(p.cursor());
    }
    line
}

/// Columns side by side needs: two 80-column-ish halves would be nicer, but 120 still
/// leaves each side about 50 columns of code.
pub const MIN_SPLIT_WIDTH: usize = 120;

/// One half of a side-by-side row: line number, sign and code, `width` columns.
fn side_cell(
    diff: &FileDiff,
    line: Option<(usize, DiffLine)>,
    side: Side,
    width: usize,
    digits: usize,
    p: Palette,
) -> Vec<Span<'static>> {
    let Some((idx, mut l)) = line else {
        return vec![Span::raw(" ".repeat(width))];
    };
    // A context line shows its old number on the left and new number on the right.
    let num = match side {
        Side::Before => l.old,
        Side::After => l.new,
    };
    if l.kind == LineKind::Context && side == Side::Before {
        // Show the old text (identical to the new, but its own highlighting).
        l.new = None;
    }
    let (sign, bg, fg) = match l.kind {
        LineKind::Add => ("+", p.add_bg(), p.add_fg()),
        LineKind::Delete => ("-", p.del_bg(), p.del_fg()),
        LineKind::Context => (" ", Style::new(), Style::new()),
    };
    let mut spans = vec![
        Span::styled(
            format!(
                "{} ",
                num.map_or(" ".repeat(digits), |n| format!("{:>digits$}", n + 1))
            ),
            p.dim(),
        ),
        Span::styled(format!("{sign} "), fg),
    ];
    spans.extend(code_spans(
        diff,
        idx,
        &l,
        width.saturating_sub(digits + 3),
        p,
    ));
    // The line's tint goes under each span, not over it: changed words carry their own,
    // stronger background.
    spans
        .into_iter()
        .map(|s| match s.style.bg {
            Some(_) => s,
            None => s.patch_style(bg),
        })
        .collect()
}

/// A diff line's code, highlighted, with changed words marked, padded to `width`.
fn code_spans(
    diff: &FileDiff,
    idx: usize,
    line: &DiffLine,
    width: usize,
    p: Palette,
) -> Vec<Span<'static>> {
    let fg = match line.kind {
        LineKind::Add => p.add_fg(),
        LineKind::Delete => p.del_fg(),
        LineKind::Context => Style::new(),
    };
    let plain = [(fg, diff.text(line).to_string())];
    let base: &[(Style, String)] = diff.styled(line).map_or(&plain, |s| s.as_slice());
    let marked = match diff.words.get(&idx) {
        Some(ranges) => {
            let emph = if line.kind == LineKind::Add {
                p.add_emph()
            } else {
                p.del_emph()
            };
            mark(base, ranges, emph)
        }
        None => base.to_vec(),
    };
    let mut spans = clip(&marked, width);
    let used: usize = spans.iter().map(|s| s.content.width()).sum();
    spans.push(Span::raw(" ".repeat(width.saturating_sub(used))));
    spans
}

/// Splits styled pieces at the edges of `ranges` (byte offsets into the whole line) and
/// patches `emph` onto the parts inside them.
fn mark(
    base: &[(Style, String)],
    ranges: &[std::ops::Range<usize>],
    emph: Style,
) -> Vec<(Style, String)> {
    let mut out = vec![];
    let mut pos = 0;
    for (style, text) in base {
        let end = pos + text.len();
        let mut cuts = vec![pos, end];
        for r in ranges {
            cuts.extend([r.start, r.end].into_iter().filter(|&c| c > pos && c < end));
        }
        cuts.sort_unstable();
        cuts.dedup();
        for w in cuts.windows(2) {
            let piece = &text[w[0] - pos..w[1] - pos];
            let inside = ranges.iter().any(|r| r.start <= w[0] && w[1] <= r.end);
            let s = if inside { style.patch(emph) } else { *style };
            out.push((s, piece.to_string()));
        }
        pos = end;
    }
    out
}

/// Highlighted spans cut to `width` columns.
fn clip(styled: &[(Style, String)], width: usize) -> Vec<Span<'static>> {
    let mut out = vec![];
    let mut used = 0;
    for (style, text) in styled {
        if used >= width {
            break;
        }
        let w = text.width();
        if used + w <= width {
            out.push(Span::styled(text.clone(), *style));
            used += w;
        } else {
            let mut s = String::new();
            for ch in text.chars() {
                let cw = ch.width().unwrap_or(0);
                if used + cw + 1 > width {
                    break;
                }
                s.push(ch);
                used += cw;
            }
            s.push('…');
            out.push(Span::styled(s, *style));
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::FileEntry;
    use crate::model::*;
    use chrono::Utc;
    use std::sync::Arc;

    fn state_with(old: &str, new: &str, threads: Vec<Thread>) -> PrState {
        let mut s = PrState::new("repo", "1", 1);
        let change = FileChange {
            before: Some(BlobRef {
                id: "b".into(),
                path: "f.txt".into(),
            }),
            after: Some(BlobRef {
                id: "a".into(),
                path: "f.txt".into(),
            }),
            kind: ChangeKind::Modified,
        };
        let diff = FileDiff::build("f.txt", old.as_bytes(), new.as_bytes(), None);
        s.files = Some(vec![FileEntry {
            change,
            diff: Some(Ok(Arc::new(diff))),
        }]);
        s.threads = Some(threads);
        s
    }

    fn thread(line: u32, n: usize) -> Thread {
        Thread {
            location: Some(Location {
                path: "f.txt".into(),
                line,
                side: Side::After,
            }),
            outdated: false,
            items: (0..n)
                .map(|i| ThreadItem {
                    depth: i.min(1),
                    comment: Comment {
                        id: format!("c{i}"),
                        author: "bob".into(),
                        content: format!("comment {i}"),
                        created: Utc::now(),
                        in_reply_to: None,
                        deleted: false,
                        reactions: vec![],
                    },
                })
                .collect(),
        }
    }

    fn kinds(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|r| match &r.kind {
                RowKind::FileHeader => "H".into(),
                RowKind::Line { line, .. } => match line.kind {
                    LineKind::Context => "c".into(),
                    LineKind::Add => "a".into(),
                    LineKind::Delete => "d".into(),
                },
                RowKind::Hidden { len, .. } => format!("~{len}"),
                RowKind::CommentHeader { .. } => "C".into(),
                RowKind::CommentBody { .. } => "b".into(),
                RowKind::Folded { hidden, .. } => format!("F{hidden}"),
                RowKind::Notice(_) => "N".into(),
                RowKind::Blank => "_".into(),
            })
            .collect()
    }

    const OLD: &str = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n";
    const NEW: &str = "1\n2\n3\n4\n5\nsix\n7\n8\n9\n10\n";

    #[test]
    fn context_hides_far_lines() {
        let s = state_with(OLD, NEW, vec![]);
        let rows = build_rows(
            &View::new(&s, &None),
            Some(1),
            &|_, _| false,
            &HashSet::new(),
            80,
            false,
        );
        assert_eq!(kinds(&rows), vec!["H", "~4", "c", "d", "a", "c", "~3", "_"]);
        let full = build_rows(
            &View::new(&s, &None),
            None,
            &|_, _| false,
            &HashSet::new(),
            80,
            false,
        );
        assert_eq!(
            full.iter()
                .filter(|r| matches!(r.kind, RowKind::Line { .. }))
                .count(),
            11
        );
    }

    #[test]
    fn expanded_block_shows_lines() {
        let s = state_with(OLD, NEW, vec![]);
        let exp: HashSet<_> = [(0, 0)].into();
        let rows = build_rows(
            &View::new(&s, &None),
            Some(1),
            &|_, _| false,
            &exp,
            80,
            false,
        );
        assert_eq!(kinds(&rows)[..6], ["H", "c", "c", "c", "c", "c"]);
    }

    #[test]
    fn comments_attach_and_keep_their_line_visible() {
        // Comment on line 1 (far from the change) must stay visible in context mode.
        let s = state_with(OLD, NEW, vec![thread(1, 1)]);
        let rows = build_rows(
            &View::new(&s, &None),
            Some(0),
            &|_, _| false,
            &HashSet::new(),
            80,
            false,
        );
        assert_eq!(kinds(&rows)[..4], ["H", "c", "C", "b"]);
    }

    #[test]
    fn long_threads_fold() {
        let s = state_with(OLD, NEW, vec![thread(6, 5)]);
        let rows = build_rows(
            &View::new(&s, &None),
            Some(0),
            &|_, t| t.items.len() >= AUTO_FOLD_AT,
            &HashSet::new(),
            80,
            false,
        );
        let k = kinds(&rows);
        assert!(k.contains(&"F4".to_string()), "{k:?}");
        assert_eq!(k.iter().filter(|x| *x == "C").count(), 1, "{k:?}");
    }

    #[test]
    fn clip_respects_width() {
        let spans = clip(
            &[(Style::new(), "abc".into()), (Style::new(), "defgh".into())],
            5,
        );
        let s: String = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(s, "abcd…");
    }

    #[test]
    fn changed_words_are_marked() {
        let s = state_with("let x = seen(a);\n", "let x = seen_set(a);\n", vec![]);
        let v = View::new(&s, &None);
        let diff = file_diff(&v, 0).unwrap();
        let p = Palette { color: true };
        let spans = code_spans(diff, 1, &diff.lines[1], 40, p);
        let marked: Vec<&str> = spans
            .iter()
            .filter(|s| s.style.bg == p.add_emph().bg)
            .map(|s| s.content.as_ref())
            .collect();
        assert_eq!(marked, vec!["seen_set"]);
        let spans = code_spans(diff, 0, &diff.lines[0], 40, p);
        assert!(
            spans
                .iter()
                .any(|s| s.content == "seen" && s.style.bg == p.del_emph().bg)
        );
    }

    #[test]
    fn mark_splits_highlighted_pieces() {
        let base = vec![
            (Style::new(), "abc".to_string()),
            (Style::new(), "def".to_string()),
        ];
        let emph = Style::new().bg(ratatui::style::Color::Red);
        let ranges = [std::ops::Range { start: 2, end: 4 }];
        let out = mark(&base, &ranges, emph);
        let text: Vec<(&str, bool)> = out
            .iter()
            .map(|(s, t)| (t.as_str(), s.bg.is_some()))
            .collect();
        assert_eq!(
            text,
            vec![("ab", false), ("c", true), ("d", true), ("ef", false)]
        );
    }

    #[test]
    fn split_rows_pair_removed_with_added() {
        let s = state_with("a\nb\nc\nz\n", "a\nB\nz\n", vec![]);
        let rows = build_rows(
            &View::new(&s, &None),
            Some(3),
            &|_, _| false,
            &HashSet::new(),
            80,
            true,
        );
        let lines: Vec<(usize, Option<usize>)> = rows
            .iter()
            .filter_map(|r| match r.kind {
                RowKind::Line { idx, pair, .. } => Some((idx, pair)),
                _ => None,
            })
            .collect();
        // a | b→B paired | c removed alone | z
        assert_eq!(lines, vec![(0, None), (3, Some(1)), (2, None), (4, None)]);
    }
}
