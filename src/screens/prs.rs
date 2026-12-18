use super::{Screen, new_id, overview::OverviewScreen};
use crate::app::{Action, Ctx, PrState, Prompt, PromptKind};
use crate::model::PullRequest;
use crate::tasks::{Msg, ScreenId, Spawner, StatusFilter};
use crate::ui;
use crate::viewed::ViewedStore;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Rect};
use ratatui::text::Line;
use ratatui::widgets::{Cell, Paragraph, Row, Table, TableState};

pub const HELP: &[(&str, &str)] = &[
    ("", "Pull requests"),
    ("Enter →", "open PR overview"),
    (
        "l",
        "limit: words match title/author; status:open|closed|merged author:NAME",
    ),
    ("o", "cycle sort: updated, created, number, author"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sort {
    Updated,
    Created,
    Number,
    Author,
}

impl Sort {
    fn next(self) -> Self {
        match self {
            Sort::Updated => Sort::Created,
            Sort::Created => Sort::Number,
            Sort::Number => Sort::Author,
            Sort::Author => Sort::Updated,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Sort::Updated => "updated",
            Sort::Created => "created",
            Sort::Number => "number",
            Sort::Author => "author",
        }
    }
}

/// The parsed `l` (limit) query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limit {
    pub status: StatusFilter,
    pub author: Option<String>,
    pub words: Vec<String>,
}

impl Limit {
    pub fn parse(q: &str) -> Result<Self, String> {
        let mut l = Limit {
            status: StatusFilter::Open,
            author: None,
            words: vec![],
        };
        for tok in q.split_whitespace() {
            if let Some(s) = tok.strip_prefix("status:") {
                l.status = match s {
                    "open" => StatusFilter::Open,
                    "closed" => StatusFilter::Closed,
                    "merged" => StatusFilter::Merged,
                    _ => return Err(format!("unknown status '{s}' (open, closed, merged)")),
                };
            } else if let Some(a) = tok.strip_prefix("author:") {
                l.author = Some(a.to_lowercase());
            } else {
                l.words.push(tok.to_lowercase());
            }
        }
        Ok(l)
    }

    fn query(&self) -> String {
        let mut parts = vec![];
        if self.status != StatusFilter::Open {
            parts.push(format!("status:{}", self.status.label()));
        }
        if let Some(a) = &self.author {
            parts.push(format!("author:{a}"));
        }
        parts.extend(self.words.iter().cloned());
        parts.join(" ")
    }

    fn matches(&self, pr: &PullRequest) -> bool {
        let author = pr.author.to_lowercase();
        if self.author.as_ref().is_some_and(|a| !author.contains(a)) {
            return false;
        }
        let title = pr.title.to_lowercase();
        self.words
            .iter()
            .all(|w| title.contains(w) || author.contains(w) || pr.id == *w)
    }
}

pub struct PrsScreen {
    pub id: ScreenId,
    pub repo: String,
    limit: Limit,
    sort: Sort,
    prs: Vec<PullRequest>,
    next_token: Option<String>,
    generation: u64,
    fetching: bool,
    started: bool,
    /// Set when a PR was merged or closed elsewhere: reload on return.
    stale: bool,
    /// After a refresh: the PR id and row the cursor was on, to put it back.
    reselect: Option<(String, usize)>,
    error: Option<String>,
    state: TableState,
    page: usize,
}

impl PrsScreen {
    pub fn new(repo: String) -> Self {
        Self {
            id: new_id(),
            repo,
            limit: Limit::parse("").unwrap(),
            sort: Sort::Updated,
            prs: vec![],
            next_token: None,
            generation: 0,
            fetching: false,
            started: false,
            stale: false,
            reselect: None,
            error: None,
            state: TableState::default().with_selected(Some(0)),
            page: 10,
        }
    }

    pub fn activate(&mut self, ctx: &mut Ctx) {
        if !self.started {
            self.reload(ctx.spawner);
        } else if self.stale {
            self.refresh(ctx.spawner);
        }
    }

    /// The list is out of date (a PR was merged or closed); reload when shown again.
    pub fn mark_stale(&mut self) {
        self.stale = true;
    }

    /// Reloads, keeping the cursor on the same PR if it's still listed.
    fn refresh(&mut self, spawner: &Spawner) {
        let row = self.state.selected().unwrap_or(0);
        self.reselect = self.visible().get(row).map(|p| (p.id.clone(), row));
        self.reload(spawner);
    }

    /// Puts the cursor back after a refresh, once the PR shows up or loading ends.
    fn restore_selection(&mut self) {
        let Some((id, row)) = self.reselect.clone() else {
            return;
        };
        let visible = self.visible();
        if let Some(i) = visible.iter().position(|p| p.id == id) {
            self.state.select(Some(i));
            self.reselect = None;
        } else if !self.fetching {
            self.state
                .select(Some(row.min(visible.len().saturating_sub(1))));
            self.reselect = None;
        }
    }

    pub fn loading(&self) -> bool {
        self.fetching
    }

    fn reload(&mut self, spawner: &Spawner) {
        self.started = true;
        self.stale = false;
        self.generation += 1;
        self.prs.clear();
        self.next_token = None;
        self.error = None;
        self.state.select(Some(0));
        self.fetch(spawner, None);
    }

    fn fetch(&mut self, spawner: &Spawner, token: Option<String>) {
        self.fetching = true;
        spawner.load_pr_page(
            self.id,
            self.generation,
            self.repo.clone(),
            self.limit.status,
            token,
        );
    }

    /// Loads the next page when the cursor nears the end, or when filtering left too few
    /// rows to fill the screen.
    fn maybe_fetch_more(&mut self, spawner: &Spawner) {
        if self.fetching || self.next_token.is_none() {
            return;
        }
        let len = self.visible().len();
        let cur = self.state.selected().unwrap_or(0);
        if len < self.page.max(10) || cur + 5 >= len {
            let t = self.next_token.take();
            self.fetch(spawner, t);
        }
    }

    fn visible(&self) -> Vec<&PullRequest> {
        let mut v: Vec<&PullRequest> = self.prs.iter().filter(|p| self.limit.matches(p)).collect();
        match self.sort {
            Sort::Updated => v.sort_by_key(|p| std::cmp::Reverse(p.last_activity)),
            Sort::Created => v.sort_by_key(|p| std::cmp::Reverse(p.created)),
            Sort::Number => v.sort_by_key(|p| std::cmp::Reverse(p.id.parse::<u64>().unwrap_or(0))),
            Sort::Author => v.sort_by_key(|p| p.author.to_lowercase()),
        }
        v
    }

    pub fn on_msg(&mut self, msg: Msg, spawner: &Spawner) {
        let Msg::PrPage {
            generation, result, ..
        } = msg
        else {
            return;
        };
        if generation != self.generation {
            return;
        }
        self.fetching = false;
        match result {
            Ok((prs, next)) => {
                self.prs.extend(prs);
                self.next_token = next;
                self.maybe_fetch_more(spawner);
                self.restore_selection();
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }

    pub fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx) -> Action {
        let len = self.visible().len();
        let cur = self.state.selected().unwrap_or(0);
        if let Some(n) = ui::nav(&key) {
            self.state
                .select(Some(ui::apply_nav(cur, len, self.page, n)));
            self.maybe_fetch_more(ctx.spawner);
        } else if ui::is_open(&key) {
            if let Some(pr) = self.visible().get(cur) {
                let id = pr.id.clone();
                ctx.open_pr(&self.repo, &id);
                return Action::Push(Screen::Overview(OverviewScreen::new()));
            }
        } else if key.code == KeyCode::Char('l') {
            return Action::Prompt(Prompt {
                kind: PromptKind::Limit,
                label: "Limit to: ".into(),
                input: self.limit.query(),
            });
        } else if key.code == KeyCode::Char('o') {
            self.sort = self.sort.next();
            self.state.select(Some(0));
        } else if ui::is_refresh(&key) {
            self.refresh(ctx.spawner);
        } else if ui::is_back(&key) {
            return Action::Pop;
        }
        Action::None
    }

    pub fn on_prompt(&mut self, _: PromptKind, text: Option<String>, ctx: &mut Ctx) -> Action {
        let Some(text) = text else {
            return Action::None;
        };
        match Limit::parse(&text) {
            Ok(l) => {
                let status_changed = l.status != self.limit.status;
                self.limit = l;
                self.state.select(Some(0));
                if status_changed {
                    self.reload(ctx.spawner);
                } else {
                    self.maybe_fetch_more(ctx.spawner);
                }
            }
            Err(e) => *ctx.message = Some((e, true)),
        }
        Action::None
    }

    pub fn title(&self, _: Option<&PrState>, _: &ViewedStore) -> (String, String) {
        let q = self.limit.query();
        let limit = if q.is_empty() { "open".to_string() } else { q };
        let more = if self.next_token.is_some() { "+" } else { "" };
        (
            self.repo.clone(),
            format!(
                "{}{more} PRs · limit: {limit} · sort: {}",
                self.visible().len(),
                self.sort.label()
            ),
        )
    }

    pub fn hints(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("Enter", "open"),
            ("l", "limit"),
            ("o", "sort"),
            ("$", "reload"),
            ("?", "help"),
            ("q", "back"),
        ]
    }

    pub fn render(&mut self, f: &mut Frame, area: Rect, ctx: &mut Ctx) {
        self.page = area.height.saturating_sub(1) as usize;
        let p = ctx.palette;
        if let Some(e) = &self.error {
            f.render_widget(
                Paragraph::new(Line::styled(format!(" Error: {e}"), p.error()))
                    .wrap(Default::default()),
                area,
            );
            return;
        }
        let visible = self.visible();
        if visible.is_empty() {
            let msg = if self.fetching {
                "  Loading…"
            } else {
                "  No pull requests match."
            };
            f.render_widget(Paragraph::new(Line::styled(msg, p.dim())), area);
            return;
        }
        let rows: Vec<Row> = visible
            .iter()
            .map(|pr| {
                Row::new(vec![
                    Cell::from(format!("{:>5}", pr.id)),
                    Cell::from(pr.title.clone()),
                    Cell::from(pr.author.clone()),
                    Cell::from(format!("{} → {}", pr.source_ref, pr.dest_ref)).style(p.dim()),
                    Cell::from(format!("{:>4}", ui::age(pr.last_activity))),
                    Cell::from(pr.status.label()),
                ])
            })
            .collect();
        let table = Table::new(
            rows,
            [
                Constraint::Length(5),
                Constraint::Fill(2),
                Constraint::Max(16),
                Constraint::Fill(1),
                Constraint::Length(4),
                Constraint::Length(6),
            ],
        )
        .header(
            Row::new(vec!["    #", "Title", "Author", "Branch", " Upd", "Status"])
                .style(p.heading()),
        )
        .row_highlight_style(p.cursor());
        f.render_stateful_widget(table, area, &mut self.state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_limit() {
        let l = Limit::parse("status:merged author:Bob fix  Login").unwrap();
        assert_eq!(l.status, StatusFilter::Merged);
        assert_eq!(l.author.as_deref(), Some("bob"));
        assert_eq!(l.words, vec!["fix", "login"]);
        assert_eq!(l.query(), "status:merged author:bob fix login");
        assert!(Limit::parse("status:weird").is_err());
    }
}
