//! The PR's activity timeline: CodeCommit's events with comments mixed in, oldest first.

use super::new_id;
use crate::app::{Action, Ctx, PrState, PromptKind};
use crate::tasks::ScreenId;
use crate::ui;
use crate::viewed::ViewedStore;
use chrono::{DateTime, Local, Utc};
use ratatui::Frame;
use ratatui::crossterm::event::KeyEvent;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, ListState, Paragraph};

pub const HELP: &[(&str, &str)] = &[
    ("", "Activity timeline"),
    ("", "Events and comments, oldest first."),
];

pub struct ActivityScreen {
    pub id: ScreenId,
    state: ListState,
    page: usize,
    placed: bool,
}

pub struct Entry {
    pub date: DateTime<Utc>,
    pub actor: String,
    pub text: String,
    pub comment: bool,
}

/// Events and comments merged by date.
pub fn entries(state: &PrState) -> Vec<Entry> {
    let mut out: Vec<Entry> = state
        .activity
        .as_ref()
        .and_then(|a| a.as_ref().ok())
        .into_iter()
        .flatten()
        .map(|e| Entry {
            date: e.date,
            actor: e.actor.clone(),
            text: e.description.clone(),
            comment: false,
        })
        .collect();
    for t in state.threads.iter().flatten() {
        let place = match &t.location {
            Some(l) => format!(" on {}:{}", l.path, l.line),
            None => String::new(),
        };
        for item in &t.items {
            let c = &item.comment;
            let verb = if item.depth > 0 {
                "replied"
            } else {
                "commented"
            };
            let first = if c.deleted {
                "(deleted)"
            } else {
                c.content.lines().next().unwrap_or("")
            };
            out.push(Entry {
                date: c.created,
                actor: c.author.clone(),
                text: format!("{verb}{place}: {first}"),
                comment: true,
            });
        }
    }
    out.sort_by_key(|e| e.date);
    out
}

impl ActivityScreen {
    pub fn new() -> Self {
        Self {
            id: new_id(),
            state: ListState::default(),
            page: 10,
            placed: false,
        }
    }

    pub fn activate(&mut self, ctx: &mut Ctx) {
        if let Some(state) = ctx.pr.as_ref()
            && state.activity.is_none()
        {
            ctx.spawner
                .load_activity(state.pr_id.clone(), state.generation);
        }
    }

    pub fn loading(&self, pr: Option<&PrState>) -> bool {
        pr.is_some_and(|s| s.activity.is_none())
    }

    pub fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx) -> Action {
        if ui::is_back(&key) {
            return Action::Pop;
        }
        let len = ctx.pr.as_ref().map(|s| entries(s).len()).unwrap_or(0);
        if let Some(n) = ui::nav(&key) {
            let cur = self.state.selected().unwrap_or(0);
            self.state
                .select(Some(ui::apply_nav(cur, len, self.page, n)));
        } else if ui::is_refresh(&key)
            && let Some(state) = ctx.pr.as_mut()
        {
            state.activity = None;
            ctx.spawner
                .load_activity(state.pr_id.clone(), state.generation);
        }
        Action::None
    }

    pub fn on_prompt(&mut self, _: PromptKind, _: Option<String>, _: &mut Ctx) -> Action {
        Action::None
    }

    pub fn title(&self, pr: Option<&PrState>, _: &ViewedStore) -> (String, String) {
        let title = match pr.and_then(|s| s.pr.as_ref()) {
            Some(p) => format!("#{} {}", p.id, p.title),
            None => String::new(),
        };
        (title, "activity".into())
    }

    pub fn hints(&self) -> &'static [(&'static str, &'static str)] {
        &[("$", "reload"), ("?", "help"), ("q", "back")]
    }

    pub fn render(&mut self, f: &mut Frame, area: Rect, ctx: &mut Ctx) {
        let p = ctx.palette;
        self.page = area.height as usize;
        let Some(state) = ctx.pr.as_ref() else { return };
        if let Some(Err(e)) = &state.activity {
            let msg = Line::styled(format!(" Could not load activity: {e}"), p.error());
            f.render_widget(Paragraph::new(msg).wrap(Default::default()), area);
            return;
        }
        let list = entries(state);
        if list.is_empty() {
            let msg = if state.activity.is_none() {
                "  Loading…"
            } else {
                "  No activity."
            };
            f.render_widget(Paragraph::new(Line::styled(msg, p.dim())), area);
            return;
        }
        // Start at the newest entry once events have arrived.
        if !self.placed && state.activity.is_some() {
            self.placed = true;
            self.state.select(Some(list.len() - 1));
        }
        let width = area.width as usize;
        let items: Vec<ListItem> = list
            .iter()
            .map(|e| {
                let when = e
                    .date
                    .with_timezone(&Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string();
                let actor = ui::pad(&e.actor, 14);
                let room = width.saturating_sub(when.len() + 19);
                let text_style = if e.comment {
                    p.comment()
                } else {
                    ratatui::style::Style::new()
                };
                ListItem::new(Line::from(vec![
                    Span::styled(format!(" {when}  "), p.dim()),
                    Span::styled(format!("{actor} "), p.key()),
                    Span::styled(ui::truncate(&e.text, room), text_style),
                ]))
            })
            .collect();
        f.render_stateful_widget(
            List::new(items).highlight_style(p.cursor()),
            area,
            &mut self.state,
        );
    }
}
