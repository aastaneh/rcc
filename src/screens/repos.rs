use super::{Screen, new_id, prs::PrsScreen};
use crate::app::{Action, Ctx, PrState, Prompt, PromptKind};
use crate::tasks::{Msg, ScreenId};
use crate::ui;
use crate::viewed::ViewedStore;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::{List, ListState, Paragraph};

pub const HELP: &[(&str, &str)] = &[
    ("", "Repositories"),
    ("Enter →", "open repository"),
    ("/", "filter by name"),
];

pub struct ReposScreen {
    pub id: ScreenId,
    repos: Option<Vec<String>>,
    error: Option<String>,
    filter: String,
    state: ListState,
    page: usize,
    requested: bool,
}

impl ReposScreen {
    pub fn new() -> Self {
        Self {
            id: new_id(),
            repos: None,
            error: None,
            filter: String::new(),
            state: ListState::default().with_selected(Some(0)),
            page: 10,
            requested: false,
        }
    }

    pub fn activate(&mut self, ctx: &mut Ctx) {
        if !self.requested {
            self.requested = true;
            ctx.spawner.load_repos(self.id);
        }
    }

    pub fn loading(&self) -> bool {
        self.requested && self.repos.is_none() && self.error.is_none()
    }

    fn visible(&self) -> Vec<&String> {
        let f = self.filter.to_lowercase();
        self.repos
            .iter()
            .flatten()
            .filter(|r| r.to_lowercase().contains(&f))
            .collect()
    }

    pub fn on_msg(&mut self, msg: Msg) {
        if let Msg::Repos { result, .. } = msg {
            match result {
                Ok(r) => self.repos = Some(r),
                Err(e) => self.error = Some(format!("{e:#}")),
            }
        }
    }

    pub fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx) -> Action {
        let len = self.visible().len();
        let cur = self.state.selected().unwrap_or(0);
        if let Some(n) = ui::nav(&key) {
            self.state
                .select(Some(ui::apply_nav(cur, len, self.page, n)));
        } else if ui::is_open(&key) {
            if let Some(repo) = self.visible().get(cur) {
                return Action::Push(Screen::Prs(PrsScreen::new((*repo).clone())));
            }
        } else if key.code == KeyCode::Char('/') {
            return Action::Prompt(Prompt {
                kind: PromptKind::Filter,
                label: "Filter: ".into(),
                input: self.filter.clone(),
            });
        } else if ui::is_refresh(&key) {
            self.repos = None;
            self.error = None;
            ctx.spawner.load_repos(self.id);
        } else if key.code == KeyCode::Esc {
            // Esc only clears the filter here; quitting takes a deliberate q.
            self.filter.clear();
        } else if key.code == KeyCode::Char('q') {
            return Action::Pop;
        }
        Action::None
    }

    pub fn on_prompt_change(&mut self, _: PromptKind, text: &str, _: &mut Ctx) {
        self.filter = text.to_string();
        self.state.select(Some(0));
    }

    pub fn on_prompt(&mut self, _: PromptKind, text: Option<String>, _: &mut Ctx) -> Action {
        if text.is_none() {
            self.filter.clear();
        }
        Action::None
    }

    pub fn title(&self, _: Option<&PrState>, _: &ViewedStore) -> (String, String) {
        let count = self.repos.as_ref().map(|r| r.len()).unwrap_or(0);
        let filter = if self.filter.is_empty() {
            String::new()
        } else {
            format!(" filter: {}", self.filter)
        };
        ("Repositories".into(), format!("{count} repos{filter}"))
    }

    pub fn hints(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("Enter", "open"),
            ("/", "filter"),
            ("$", "reload"),
            ("?", "help"),
            ("q", "quit"),
        ]
    }

    pub fn render(&mut self, f: &mut Frame, area: Rect, ctx: &mut Ctx) {
        self.page = area.height as usize;
        let p = ctx.palette;
        if let Some(e) = &self.error {
            f.render_widget(
                Paragraph::new(Line::styled(format!(" Error: {e}"), p.error()))
                    .wrap(Default::default()),
                area,
            );
            return;
        }
        let items: Vec<String> = self
            .visible()
            .into_iter()
            .map(|r| format!("  {r}"))
            .collect();
        if self.repos.is_some() && items.is_empty() {
            f.render_widget(
                Paragraph::new(Line::styled("  No repositories match.", p.dim())),
                area,
            );
            return;
        }
        let list = List::new(items).highlight_style(p.cursor());
        f.render_stateful_widget(list, area, &mut self.state);
    }
}
