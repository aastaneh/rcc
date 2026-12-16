//! The four screens of the mutt-style stack: repos → PRs → overview → pager.

pub mod activity;
pub mod overview;
pub mod pager;
pub mod prs;
pub mod repos;

use crate::app::{Action, Ctx, PrState, PromptKind};
use crate::compose;
use crate::tasks::{Msg, ScreenId, Spawner};
use crate::viewed::ViewedStore;
use ratatui::Frame;
use ratatui::crossterm::event::KeyEvent;
use ratatui::layout::Rect;
use std::sync::atomic::{AtomicU64, Ordering};

pub fn new_id() -> ScreenId {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// The PR-level action keys shared by the overview and the pager:
/// a approve, A revoke, M merge, X close. None for any other key.
pub fn pr_action(c: char, state: &PrState) -> Option<Result<Action, String>> {
    Some(match c {
        'a' => compose::approve(state, true).map(Action::Choose),
        'A' => compose::approve(state, false).map(Action::Choose),
        'M' => compose::merge(state).map(Action::Choose),
        'X' => compose::close(state).map(Action::Choose),
        _ => return None,
    })
}

pub enum Screen {
    Repos(repos::ReposScreen),
    Prs(prs::PrsScreen),
    Overview(overview::OverviewScreen),
    Pager(pager::PagerScreen),
    Activity(activity::ActivityScreen),
}

macro_rules! each {
    ($self:ident, $s:ident => $e:expr) => {
        match $self {
            Screen::Repos($s) => $e,
            Screen::Prs($s) => $e,
            Screen::Overview($s) => $e,
            Screen::Pager($s) => $e,
            Screen::Activity($s) => $e,
        }
    };
}

impl Screen {
    pub fn id(&self) -> ScreenId {
        each!(self, s => s.id)
    }
    pub fn name(&self) -> &'static str {
        match self {
            Screen::Repos(_) => "Repositories",
            Screen::Prs(_) => "Pull requests",
            Screen::Overview(_) => "PR overview",
            Screen::Pager(_) => "Diff pager",
            Screen::Activity(_) => "Activity",
        }
    }
    pub fn activate(&mut self, ctx: &mut Ctx) {
        match self {
            Screen::Repos(s) => s.activate(ctx),
            Screen::Prs(s) => s.activate(ctx),
            Screen::Activity(s) => s.activate(ctx),
            Screen::Overview(_) | Screen::Pager(_) => {}
        }
    }
    pub fn loading(&self, pr: Option<&PrState>) -> bool {
        match self {
            Screen::Repos(s) => s.loading(),
            Screen::Prs(s) => s.loading(),
            Screen::Activity(s) => s.loading(pr),
            Screen::Overview(_) => pr.is_some_and(|p| p.loading()),
            Screen::Pager(s) => match &s.scope {
                None => pr.is_some_and(|p| p.loading()),
                Some(c) => pr.is_some_and(|p| {
                    p.commit_files
                        .get(c)
                        .is_none_or(|f| f.iter().any(|e| e.diff.is_none()))
                }),
            },
        }
    }
    /// Tells list screens their data changed underneath them.
    pub fn mark_stale(&mut self) {
        if let Screen::Prs(s) = self {
            s.mark_stale();
        }
    }
    pub fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx) -> Action {
        each!(self, s => s.on_key(key, ctx))
    }
    pub fn on_msg(&mut self, msg: Msg, spawner: &Spawner) {
        match self {
            Screen::Repos(s) => s.on_msg(msg),
            Screen::Prs(s) => s.on_msg(msg, spawner),
            Screen::Overview(_) | Screen::Pager(_) | Screen::Activity(_) => {}
        }
    }
    pub fn on_prompt_change(&mut self, kind: PromptKind, text: &str, ctx: &mut Ctx) {
        if let Screen::Repos(s) = self {
            s.on_prompt_change(kind, text, ctx)
        }
    }
    /// `text` is None when the prompt was cancelled.
    pub fn on_prompt(&mut self, kind: PromptKind, text: Option<String>, ctx: &mut Ctx) -> Action {
        each!(self, s => s.on_prompt(kind, text, ctx))
    }
    pub fn title(&self, pr: Option<&PrState>, viewed: &ViewedStore) -> (String, String) {
        each!(self, s => s.title(pr, viewed))
    }
    pub fn render(&mut self, f: &mut Frame, area: Rect, ctx: &mut Ctx) {
        each!(self, s => s.render(f, area, ctx))
    }
    pub fn hints(&self) -> &'static [(&'static str, &'static str)] {
        each!(self, s => s.hints())
    }
    pub fn help(&self) -> Vec<(&'static str, &'static str)> {
        let own: &[(&str, &str)] = match self {
            Screen::Repos(_) => repos::HELP,
            Screen::Prs(_) => prs::HELP,
            Screen::Overview(_) => overview::HELP,
            Screen::Pager(_) => pager::HELP,
            Screen::Activity(_) => activity::HELP,
        };
        own.iter().chain(crate::app::COMMON_HELP).copied().collect()
    }
}
