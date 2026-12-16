//! The PR overview, like mutt's attachment menu: description, approvals, the file list
//! (choose a file to open the pager there) and general discussion.

use super::activity::ActivityScreen;
use super::{
    Screen, new_id,
    pager::{self, PagerScreen},
};
use crate::app::{Action, Ctx, PrState, PromptKind};
use crate::compose;
use crate::model::PrStatus;
use crate::tasks::ScreenId;
use crate::threads::Thread;
use crate::ui::{self, Palette};
use crate::viewed::ViewedStore;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Stylize;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

pub const HELP: &[(&str, &str)] = &[
    ("", "PR overview"),
    (
        "Enter →",
        "open the diff (all changes, or at the chosen file)",
    ),
    ("Tab", "jump to the next unviewed file"),
    ("v", "toggle viewed on the file under the cursor"),
    ("", "Comments (written in $VISUAL / $EDITOR)"),
    ("c C", "comment on the whole PR"),
    ("r", "reply to the comment under the cursor"),
    ("e", "edit the comment under the cursor (yours only)"),
    ("d", "delete the comment under the cursor (yours only)"),
    ("+", "react to the comment under the cursor"),
    ("", "Pull request"),
    ("a A", "approve / revoke your approval"),
    ("M", "merge (choose fast-forward, squash or three-way)"),
    ("X", "close without merging"),
    ("t", "activity timeline"),
    ("|", "pipe the whole diff to a command"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    None,
    All,
    File(usize),
    /// (thread index, comment index within the thread)
    Comment(usize, usize),
    /// Index into the PR's commits.
    Commit(usize),
    Activity,
}

pub struct OverviewScreen {
    pub id: ScreenId,
    cursor: usize,
    scroll: usize,
    placed: bool,
    /// What the cursor is on, so it stays there when rows above it load.
    focus: Option<Target>,
    targets: Vec<Target>,
    page: usize,
}

impl OverviewScreen {
    pub fn new() -> Self {
        Self {
            id: new_id(),
            cursor: 0,
            scroll: 0,
            placed: false,
            focus: None,
            targets: vec![],
            page: 10,
        }
    }

    fn move_to(&mut self, i: usize) {
        self.cursor = i;
        self.focus = self.targets.get(i).copied().filter(|t| *t != Target::None);
    }

    pub fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx) -> Action {
        let len = self.targets.len();
        if let Some(n) = ui::nav(&key) {
            let i = ui::apply_nav(self.cursor, len, self.page, n);
            self.move_to(i);
            return Action::None;
        }
        if ui::is_back(&key) {
            return Action::Pop;
        }
        let Some(state) = ctx.pr.as_mut() else {
            return Action::None;
        };
        let target = self
            .targets
            .get(self.cursor)
            .copied()
            .unwrap_or(Target::None);
        if ui::is_open(&key) {
            match target {
                Target::All => return Action::Push(Screen::Pager(PagerScreen::new(None))),
                Target::File(i) => return Action::Push(Screen::Pager(PagerScreen::new(Some(i)))),
                Target::Commit(i) => {
                    if let Some(action) = open_commit(state, ctx.spawner, i) {
                        return action;
                    }
                }
                Target::Activity => return Action::Push(Screen::Activity(ActivityScreen::new())),
                Target::None | Target::Comment(..) => {}
            }
        } else if key.code == KeyCode::Char('v') {
            if let Target::File(i) = target {
                let on = !state.is_viewed(ctx.viewed, i);
                state.set_viewed(ctx.viewed, i, on);
            }
        } else if key.code == KeyCode::Tab {
            let files: Vec<(usize, usize)> = self
                .targets
                .iter()
                .enumerate()
                .filter_map(|(row, t)| {
                    if let Target::File(i) = t {
                        Some((row, *i))
                    } else {
                        None
                    }
                })
                .collect();
            let next = files
                .iter()
                .chain(files.iter())
                .skip_while(|(row, _)| *row <= self.cursor)
                .take(files.len())
                .find(|(_, i)| !state.is_viewed(ctx.viewed, *i));
            match next {
                Some((row, _)) => {
                    let row = *row;
                    self.move_to(row);
                }
                None => ctx.info("All files viewed."),
            }
        } else if key.code == KeyCode::Char('t') {
            return Action::Push(Screen::Activity(ActivityScreen::new()));
        } else if key.code == KeyCode::Char('|') {
            return Action::Prompt(crate::app::Prompt {
                kind: PromptKind::Pipe,
                label: "Pipe diff to: ".into(),
                input: String::new(),
            });
        } else if let KeyCode::Char(
            c @ ('c' | 'C' | 'r' | 'e' | 'd' | '+' | 'a' | 'A' | 'M' | 'X'),
        ) = key.code
        {
            match comment_key(c, target, state) {
                Ok(action) => return action,
                Err(e) => ctx.fail(e),
            }
        } else if ui::is_refresh(&key) {
            let (repo, id) = (state.repo.clone(), state.pr_id.clone());
            ctx.open_pr(&repo, &id);
            self.placed = false;
        }
        Action::None
    }

    pub fn on_prompt(&mut self, kind: PromptKind, text: Option<String>, ctx: &mut Ctx) -> Action {
        let (PromptKind::Pipe, Some(cmd), Some(state)) = (kind, text, ctx.pr.as_ref()) else {
            return Action::None;
        };
        if cmd.trim().is_empty() {
            return Action::None;
        }
        let view = super::pager::View::new(state, &None);
        match super::pager::pipe_input(&view, ctx.settings.context_lines) {
            Ok(input) => Action::Run(crate::external::Run::Pipe { cmd, input }),
            Err(e) => {
                ctx.fail(e);
                Action::None
            }
        }
    }

    pub fn title(&self, pr: Option<&PrState>, viewed: &ViewedStore) -> (String, String) {
        let Some(state) = pr else {
            return (String::new(), String::new());
        };
        let title = match &state.pr {
            Some(p) => format!("#{} {}", p.id, p.title),
            None => format!("#{}", state.pr_id),
        };
        let right = match &state.files {
            Some(files) => {
                let seen = (0..files.len())
                    .filter(|i| state.is_viewed(viewed, *i))
                    .count();
                format!("{seen}/{} viewed", files.len())
            }
            None => String::new(),
        };
        (title, right)
    }

    pub fn hints(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("Enter", "diff"),
            ("Tab", "next unviewed"),
            ("v", "viewed"),
            ("c", "comment"),
            ("a", "approve"),
            ("M", "merge"),
            ("t", "timeline"),
            ("?", "help"),
            ("q", "back"),
        ]
    }

    pub fn render(&mut self, f: &mut Frame, area: Rect, ctx: &mut Ctx) {
        let p = ctx.palette;
        let Some(state) = ctx.pr.as_ref() else { return };
        let [head, body] =
            Layout::vertical([Constraint::Length(3), Constraint::Fill(1)]).areas(area);
        f.render_widget(Paragraph::new(header_lines(state, p)), head);

        let width = body.width as usize;
        let (lines, targets) = build(state, ctx.viewed, p, width);
        self.targets = targets;
        if !self.placed && state.files.is_some() {
            self.placed = true;
            let want = state.last_file.map(Target::File).unwrap_or(Target::All);
            self.cursor = self.targets.iter().position(|t| *t == want).unwrap_or(0);
        }
        if let Some(last) = state.last_file
            && let Some(row) = self.targets.iter().position(|t| *t == Target::File(last))
        {
            self.cursor = row;
        } else if let Some(focus) = self.focus
            && self.targets.get(self.cursor) != Some(&focus)
            && let Some(row) = self.targets.iter().position(|t| *t == focus)
        {
            self.cursor = row;
        }
        if let Some(s) = ctx.pr.as_mut() {
            s.last_file = None;
        }
        self.cursor = self.cursor.min(lines.len().saturating_sub(1));
        self.focus = self
            .targets
            .get(self.cursor)
            .copied()
            .filter(|t| *t != Target::None);
        self.page = body.height as usize;
        self.scroll = ui::follow(self.cursor, self.scroll, self.page, lines.len());

        let shown: Vec<Line> = lines
            .into_iter()
            .enumerate()
            .skip(self.scroll)
            .take(self.page)
            .map(|(i, l)| {
                if i == self.cursor {
                    let pad = width.saturating_sub(l.width());
                    let mut l = l;
                    l.spans.push(Span::raw(" ".repeat(pad)));
                    l.patch_style(p.cursor())
                } else {
                    l
                }
            })
            .collect();
        f.render_widget(Paragraph::new(shown), body);
    }
}

/// Opens the pager on commit `i`, loading its diff the first time.
fn open_commit(state: &mut PrState, spawner: &crate::tasks::Spawner, i: usize) -> Option<Action> {
    let commit = state.commits.as_ref()?.as_ref().ok()?.get(i)?.clone();
    if state.commits_requested.insert(commit.id.clone())
        && let Some(pr) = &state.pr
    {
        spawner.load_commit(pr, &commit, state.generation);
    }
    Some(Action::Push(Screen::Pager(PagerScreen::scoped(
        Some(commit.id),
        None,
    ))))
}

fn comment_key(c: char, target: Target, state: &PrState) -> Result<Action, String> {
    if let Some(r) = super::pr_action(c, state) {
        return r;
    }
    if matches!(c, 'c' | 'C') {
        return Ok(Action::Edit(compose::general_comment(state)?));
    }
    let Target::Comment(t, i) = target else {
        return Err("Move the cursor onto a comment first.".into());
    };
    let thread = state
        .threads
        .as_ref()
        .and_then(|th| th.get(t))
        .ok_or("No such comment.")?;
    Ok(match c {
        'r' => Action::Edit(compose::reply(state, thread, i)),
        'e' => Action::Edit(compose::edit(state, &thread.items[i])?),
        'd' => Action::Choose(compose::delete(&thread.items[i])?),
        _ => Action::Choose(compose::react(&thread.items[i])),
    })
}

fn header_lines(state: &PrState, p: Palette) -> Vec<Line<'static>> {
    let Some(pr) = &state.pr else {
        return vec![Line::styled(
            format!(" Loading PR #{}…", state.pr_id),
            p.dim(),
        )];
    };
    let status_style = match pr.status {
        PrStatus::Open => p.ok(),
        PrStatus::Merged => p.heading(),
        PrStatus::Closed => p.error(),
    };
    vec![
        Line::from(vec![
            Span::raw(format!(" #{} ", pr.id)).bold(),
            Span::raw(pr.title.clone()).bold(),
        ]),
        Line::from(vec![
            Span::raw(format!(" {} wants to merge ", pr.author)),
            Span::styled(pr.source_ref.clone(), p.key()),
            Span::raw(" → "),
            Span::styled(pr.dest_ref.clone(), p.key()),
            Span::raw(" · "),
            Span::styled(pr.status.label(), status_style),
            Span::styled(
                format!(
                    " · created {} · updated {}",
                    ui::ago(pr.created),
                    ui::ago(pr.last_activity)
                ),
                p.dim(),
            ),
        ]),
        Line::styled(format!(" {}", "─".repeat(200)), p.dim()),
    ]
}

/// All overview rows, plus what each row opens.
fn build(
    state: &PrState,
    viewed: &ViewedStore,
    p: Palette,
    width: usize,
) -> (Vec<Line<'static>>, Vec<Target>) {
    let mut out: Vec<(Line<'static>, Target)> = vec![];
    let text = |l: Line<'static>| (l, Target::None);

    for e in &state.errors {
        out.push(text(Line::styled(format!(" ⚠ {e}"), p.error())));
    }

    // Description
    out.push(text(Line::styled(" Description", p.heading())));
    match state.pr.as_ref().map(|pr| pr.description.trim()) {
        Some("") => out.push(text(Line::styled("   (no description)", p.dim()))),
        Some(d) => {
            for l in ui::wrap(d, width.saturating_sub(4)) {
                out.push(text(Line::raw(format!("   {l}"))));
            }
        }
        None => out.push(text(Line::styled("   …", p.dim()))),
    }
    out.push(text(Line::raw("")));

    // Approvals
    out.push(text(Line::styled(" Approvals", p.heading())));
    match &state.approvals {
        None if state.pr.as_ref().is_some_and(|pr| pr.revision_id.is_none()) => {}
        None => out.push(text(Line::styled("   …", p.dim()))),
        Some((approvals, eval)) => {
            let who: Vec<String> = approvals
                .iter()
                .filter(|a| a.approved)
                .map(|a| a.user.clone())
                .collect();
            let summary = if who.is_empty() {
                "nobody yet".to_string()
            } else {
                who.join(", ")
            };
            out.push(text(Line::raw(format!("   Approved by: {summary}"))));
            let mut spans = vec![Span::raw("   Rules: ")];
            if eval.satisfied.is_empty() && eval.not_satisfied.is_empty() {
                spans.push(Span::styled("none", p.dim()));
            }
            for r in &eval.satisfied {
                spans.push(Span::styled(format!("✓ {r}  "), p.ok()));
            }
            for r in &eval.not_satisfied {
                spans.push(Span::styled(format!("✗ {r}  "), p.error()));
            }
            if eval.overridden {
                spans.push(Span::styled("(overridden)", p.key()));
            }
            out.push(text(Line::from(spans)));
            let verdict = if eval.approved {
                Span::styled("   Approval requirements met", p.ok())
            } else {
                Span::styled("   Approval requirements not met", p.error())
            };
            out.push(text(Line::from(verdict)));
        }
    }
    if let Some(pr) = state.pr.as_ref().filter(|p| p.status == PrStatus::Open) {
        let line = match &state.merge_check {
            None => Line::styled("   Merge: checking…", p.dim()),
            Some(Err(e)) => Line::styled(format!("   Merge: check failed: {e}"), p.error()),
            Some(Ok(c)) if c.mergeable => Line::styled(
                format!("   Merge: no conflicts with {}", pr.dest_ref),
                p.ok(),
            ),
            Some(Ok(c)) if c.conflicts.is_empty() => {
                Line::styled("   Merge: not mergeable", p.error())
            }
            Some(Ok(c)) => Line::styled(
                format!(
                    "   Merge: conflicts in {} file(s): {}",
                    c.conflicts.len(),
                    c.conflicts.join(", ")
                ),
                p.error(),
            ),
        };
        out.push(text(line));
    }
    out.push(text(Line::raw("")));

    // Files
    match &state.files {
        None => {
            out.push(text(Line::styled(" Files", p.heading())));
            out.push(text(Line::styled("   loading…", p.dim())));
        }
        Some(files) => {
            let (adds, dels) = files
                .iter()
                .filter_map(|f| f.diff.as_ref()?.as_ref().ok())
                .fold((0, 0), |(a, d), x| (a + x.additions, d + x.deletions));
            out.push(text(Line::from(vec![
                Span::styled(format!(" Files ({})  ", files.len()), p.heading()),
                Span::styled(format!("+{adds} "), p.add_fg()),
                Span::styled(format!("−{dels}"), p.del_fg()),
            ])));
            out.push((Line::raw("   ▸ All changes"), Target::All));
            let name_w = width.saturating_sub(24).max(10);
            for (i, f) in files.iter().enumerate() {
                let mark = if state.is_viewed(viewed, i) {
                    "✓"
                } else {
                    " "
                };
                let mut spans = vec![
                    Span::styled(format!("   {mark} "), p.ok()),
                    Span::styled(format!("{} ", f.change.kind.letter()), p.key()),
                    Span::raw(ui::pad(f.change.path(), name_w)),
                ];
                match &f.diff {
                    None => spans.push(Span::styled(" …", p.dim())),
                    Some(Err(_)) => spans.push(Span::styled(" error", p.error())),
                    Some(Ok(d)) if d.binary => spans.push(Span::styled(" binary", p.dim())),
                    Some(Ok(d)) => {
                        spans.push(Span::styled(format!(" +{}", d.additions), p.add_fg()));
                        spans.push(Span::styled(format!(" −{}", d.deletions), p.del_fg()));
                    }
                }
                out.push((Line::from(spans), Target::File(i)));
            }
        }
    }
    out.push((Line::raw(""), Target::None));

    // Commits
    match &state.commits {
        None => {
            out.push((Line::styled(" Commits", p.heading()), Target::None));
            out.push((Line::styled("   loading…", p.dim()), Target::None));
        }
        Some(Err(e)) => {
            out.push((Line::styled(" Commits", p.heading()), Target::None));
            out.push((
                Line::styled(format!("   could not load: {e}"), p.error()),
                Target::None,
            ));
        }
        Some(Ok(commits)) => {
            out.push((
                Line::styled(format!(" Commits ({})", commits.len()), p.heading()),
                Target::None,
            ));
            let msg_w = width.saturating_sub(34).max(10);
            for (i, c) in commits.iter().enumerate() {
                out.push((
                    Line::from(vec![
                        Span::styled(format!("   {} ", c.short_id()), p.key()),
                        Span::raw(ui::pad(c.summary(), msg_w)),
                        Span::styled(
                            format!(" {} {}", ui::truncate(&c.author, 12), ui::age(c.date)),
                            p.dim(),
                        ),
                    ]),
                    Target::Commit(i),
                ));
            }
        }
    }
    out.push((Line::raw("   ▸ Activity timeline"), Target::Activity));
    out.push((Line::raw(""), Target::None));

    // Discussion: general comments, then inline comments that can't be placed in the diff.
    if let Some(threads) = &state.threads {
        let paths: Vec<&str> = state
            .files
            .iter()
            .flatten()
            .flat_map(|f| [f.change.before.as_ref(), f.change.after.as_ref()])
            .flatten()
            .map(|b| b.path.as_str())
            .collect();
        let general: Vec<(usize, &Thread)> = threads
            .iter()
            .enumerate()
            .filter(|(_, t)| t.location.is_none())
            .collect();
        let stray: Vec<(usize, &Thread)> = threads
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                t.location
                    .as_ref()
                    .is_some_and(|l| t.outdated || !paths.contains(&l.path.as_str()))
            })
            .collect();
        out.push((
            Line::styled(format!(" Discussion ({})", general.len()), p.heading()),
            Target::None,
        ));
        if general.is_empty() {
            out.push((
                Line::styled("   No general comments.", p.dim()),
                Target::None,
            ));
        }
        for (ti, t) in general {
            for (l, i) in pager::thread_lines(t, width, 3, p) {
                out.push((l, Target::Comment(ti, i)));
            }
        }
        if !stray.is_empty() {
            out.push((Line::raw(""), Target::None));
            out.push((
                Line::styled(
                    format!(" Outdated inline comments ({})", stray.len()),
                    p.heading(),
                ),
                Target::None,
            ));
            for (ti, t) in stray {
                let loc = t.location.as_ref().unwrap();
                out.push((
                    Line::styled(format!("   {}:{}", loc.path, loc.line), p.dim()),
                    Target::None,
                ));
                for (l, i) in pager::thread_lines(t, width, 3, p) {
                    out.push((l, Target::Comment(ti, i)));
                }
            }
        }
    }
    out.into_iter().unzip()
}
