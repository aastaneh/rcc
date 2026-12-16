//! The PR overview, like mutt's attachment menu: description, approvals, the file list
//! (choose a file to open the pager there) and general discussion.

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
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    None,
    All,
    File(usize),
    /// (thread index, comment index within the thread)
    Comment(usize, usize),
}

pub struct OverviewScreen {
    pub id: ScreenId,
    cursor: usize,
    scroll: usize,
    placed: bool,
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
            targets: vec![],
            page: 10,
        }
    }

    pub fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx) -> Action {
        let len = self.targets.len();
        if let Some(n) = ui::nav(&key) {
            self.cursor = ui::apply_nav(self.cursor, len, self.page, n);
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
                Some((row, _)) => self.cursor = *row,
                None => ctx.info("All files viewed."),
            }
        } else if let KeyCode::Char(c @ ('c' | 'C' | 'r' | 'e' | 'd' | '+')) = key.code {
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

    pub fn on_prompt(&mut self, _: PromptKind, _: Option<String>, _: &mut Ctx) -> Action {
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
            ("r", "reply"),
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
        }
        if let Some(s) = ctx.pr.as_mut() {
            s.last_file = None;
        }
        self.cursor = self.cursor.min(lines.len().saturating_sub(1));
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

fn comment_key(c: char, target: Target, state: &PrState) -> Result<Action, String> {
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
