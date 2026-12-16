//! The screen stack, input routing and shared PR state.

use crate::diff::FileDiff;
use crate::model::*;
use crate::screens::{Screen, overview::OverviewScreen, prs::PrsScreen, repos::ReposScreen};
use crate::tasks::{Msg, Spawner};
use crate::threads::{self, Thread};
use crate::ui::{self, Palette};
use crate::viewed::ViewedStore;
use ratatui::Frame;
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use std::sync::Arc;
use std::time::Instant;

pub struct FileEntry {
    pub change: FileChange,
    /// None while loading.
    pub diff: Option<Result<Arc<FileDiff>, String>>,
}

/// Everything known about the PR being reviewed. Shared by the overview and the pager.
pub struct PrState {
    pub pr_id: String,
    pub repo: String,
    /// Bumped on reload, so answers to an earlier load are ignored.
    pub generation: u64,
    pub pr: Option<PullRequest>,
    pub files: Option<Vec<FileEntry>>,
    pub threads: Option<Vec<Thread>>,
    pub approvals: Option<(Vec<Approval>, Evaluation)>,
    pub errors: Vec<String>,
    /// Bumped on every change so screens know to rebuild their rows.
    pub version: u64,
    /// The file the pager was last showing, so the overview can put its cursor there.
    pub last_file: Option<usize>,
    groups: Vec<CommentGroup>,
}

impl PrState {
    pub fn new(repo: &str, pr_id: &str, generation: u64) -> Self {
        Self {
            pr_id: pr_id.into(),
            repo: repo.into(),
            generation,
            pr: None,
            files: None,
            threads: None,
            approvals: None,
            errors: vec![],
            version: 0,
            last_file: None,
            groups: vec![],
        }
    }

    pub fn loading(&self) -> bool {
        self.errors.is_empty()
            && (self.pr.is_none()
                || self.threads.is_none()
                || self
                    .files
                    .as_ref()
                    .is_none_or(|f| f.iter().any(|e| e.diff.is_none())))
    }

    pub fn is_viewed(&self, viewed: &ViewedStore, i: usize) -> bool {
        self.files.as_ref().and_then(|f| f.get(i)).is_some_and(|f| {
            viewed.is_viewed(
                &self.repo,
                &self.pr_id,
                f.change.path(),
                &f.change.version_key(),
            )
        })
    }

    pub fn set_viewed(&self, viewed: &mut ViewedStore, i: usize, on: bool) {
        if let Some(f) = self.files.as_ref().and_then(|f| f.get(i)) {
            viewed.set(
                &self.repo,
                &self.pr_id,
                f.change.path(),
                &f.change.version_key(),
                on,
            );
        }
    }

    fn rebuild_threads(&mut self) {
        let source = self.pr.as_ref().and_then(|p| p.source_commit.as_deref());
        self.threads = Some(threads::build(&self.groups, source));
    }

    fn apply(&mut self, msg: Msg) {
        self.version += 1;
        match msg {
            Msg::Pr { result, .. } => match result {
                Ok(pr) => {
                    self.pr = Some(pr);
                    if self.threads.is_some() {
                        self.rebuild_threads();
                    }
                }
                Err(e) => self.errors.push(format!("Loading PR: {e:#}")),
            },
            Msg::Files { result, .. } => match result {
                Ok(files) => {
                    self.files = Some(
                        files
                            .into_iter()
                            .map(|change| FileEntry { change, diff: None })
                            .collect(),
                    )
                }
                Err(e) => {
                    self.files = Some(vec![]);
                    self.errors.push(format!("Loading changes: {e:#}"))
                }
            },
            Msg::FileDiff { index, result, .. } => {
                if let Some(f) = self.files.as_mut().and_then(|f| f.get_mut(index)) {
                    f.diff = Some(result.map(Arc::new));
                }
            }
            Msg::Comments { result, .. } => match result {
                Ok(groups) => {
                    self.groups = groups;
                    self.rebuild_threads();
                }
                Err(e) => {
                    self.threads = Some(vec![]);
                    self.errors.push(format!("Loading comments: {e:#}"))
                }
            },
            Msg::Approvals { result, .. } => match result {
                Ok(a) => self.approvals = Some(a),
                Err(e) => self.errors.push(format!("Loading approvals: {e:#}")),
            },
            Msg::Repos { .. } | Msg::PrPage { .. } => {}
        }
    }
}

/// Things a screen needs besides itself.
pub struct Ctx<'a> {
    pub pr: &'a mut Option<PrState>,
    pub viewed: &'a mut ViewedStore,
    pub spawner: &'a Spawner,
    pub palette: Palette,
    pub context_lines: usize,
    pub next_generation: &'a mut u64,
    pub message: &'a mut Option<(String, bool)>,
}

impl Ctx<'_> {
    pub fn open_pr(&mut self, repo: &str, pr_id: &str) {
        *self.next_generation += 1;
        let generation = *self.next_generation;
        *self.pr = Some(PrState::new(repo, pr_id, generation));
        self.spawner.load_pr(pr_id.to_string(), generation);
    }

    pub fn info(&mut self, s: impl Into<String>) {
        *self.message = Some((s.into(), false));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptKind {
    Filter,
    Limit,
    Search,
}

pub struct Prompt {
    pub kind: PromptKind,
    pub label: String,
    pub input: String,
}

#[derive(Default)]
pub enum Action {
    #[default]
    None,
    Push(Screen),
    Pop,
    Prompt(Prompt),
}

pub struct App {
    stack: Vec<Screen>,
    pr: Option<PrState>,
    viewed: ViewedStore,
    spawner: Spawner,
    palette: Palette,
    context_lines: usize,
    next_generation: u64,
    prompt: Option<Prompt>,
    help: bool,
    message: Option<(String, bool)>,
    started: Instant,
    pub quit: bool,
    pub header: String,
}

impl App {
    pub fn new(
        spawner: Spawner,
        viewed: ViewedStore,
        palette: Palette,
        context_lines: usize,
        header: String,
        repo: Option<String>,
        pr: Option<String>,
    ) -> Self {
        let mut app = Self {
            stack: vec![],
            pr: None,
            viewed,
            spawner,
            palette,
            context_lines,
            next_generation: 0,
            prompt: None,
            help: false,
            message: None,
            started: Instant::now(),
            quit: false,
            header,
        };
        app.push(Screen::Repos(ReposScreen::new()));
        if let Some(repo) = repo {
            app.push(Screen::Prs(PrsScreen::new(repo.clone())));
            if let Some(pr) = pr {
                app.ctx(|ctx| ctx.open_pr(&repo, &pr));
                app.push(Screen::Overview(OverviewScreen::new()));
            }
        }
        app
    }

    fn ctx<R>(&mut self, f: impl FnOnce(&mut Ctx) -> R) -> R {
        let mut ctx = Ctx {
            pr: &mut self.pr,
            viewed: &mut self.viewed,
            spawner: &self.spawner,
            palette: self.palette,
            context_lines: self.context_lines,
            next_generation: &mut self.next_generation,
            message: &mut self.message,
        };
        f(&mut ctx)
    }

    fn push(&mut self, s: Screen) {
        self.stack.push(s);
        self.activate_top();
    }

    /// Lets the screen now on top start loading, if it hasn't yet.
    fn activate_top(&mut self) {
        let Some(mut top) = self.stack.pop() else {
            return;
        };
        self.ctx(|ctx| top.activate(ctx));
        self.stack.push(top);
    }

    pub fn loading(&self) -> bool {
        match self.stack.last() {
            Some(s) => s.loading(self.pr.as_ref()),
            None => false,
        }
    }

    pub fn on_event(&mut self, ev: Event) {
        let Event::Key(key) = ev else { return };
        if key.kind != KeyEventKind::Press {
            return;
        }
        if ui::ctrl(&key, 'c') {
            self.quit = true;
            return;
        }
        self.message = None;
        if self.help {
            self.help = false;
            return;
        }
        if self.prompt.is_some() {
            self.prompt_key(key);
            return;
        }
        if key.code == KeyCode::Char('?') {
            self.help = true;
            return;
        }
        let Some(mut top) = self.stack.pop() else {
            return;
        };
        let action = self.ctx(|ctx| top.on_key(key, ctx));
        self.stack.push(top);
        self.apply(action);
    }

    fn apply(&mut self, action: Action) {
        match action {
            Action::None => {}
            Action::Push(s) => self.push(s),
            Action::Pop => {
                self.stack.pop();
                if self.stack.is_empty() {
                    self.quit = true;
                } else {
                    self.activate_top();
                }
            }
            Action::Prompt(p) => {
                let initial = p.input.clone();
                self.prompt = Some(p);
                self.prompt_changed(&initial);
            }
        }
    }

    fn prompt_key(&mut self, key: KeyEvent) {
        let Some(p) = self.prompt.as_mut() else {
            return;
        };
        match key.code {
            KeyCode::Esc => {
                let kind = p.kind;
                self.prompt = None;
                self.with_top(|s, ctx| s.on_prompt(kind, None, ctx));
                return;
            }
            KeyCode::Enter => {
                let (kind, text) = (p.kind, p.input.clone());
                self.prompt = None;
                let action = self.with_top(|s, ctx| s.on_prompt(kind, Some(text), ctx));
                self.apply(action);
                return;
            }
            KeyCode::Backspace => {
                p.input.pop();
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => p.input.clear(),
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => p.input.push(c),
            _ => return,
        }
        let text = p.input.clone();
        self.prompt_changed(&text);
    }

    fn prompt_changed(&mut self, text: &str) {
        let Some(kind) = self.prompt.as_ref().map(|p| p.kind) else {
            return;
        };
        self.with_top(|s, ctx| s.on_prompt_change(kind, text, ctx));
    }

    fn with_top<R: Default>(&mut self, f: impl FnOnce(&mut Screen, &mut Ctx) -> R) -> R {
        let Some(mut top) = self.stack.pop() else {
            return R::default();
        };
        let r = self.ctx(|ctx| f(&mut top, ctx));
        self.stack.push(top);
        r
    }

    pub fn on_msg(&mut self, msg: Msg) {
        match &msg {
            Msg::Repos { screen, .. } | Msg::PrPage { screen, .. } => {
                let id = *screen;
                if let Some(s) = self.stack.iter_mut().find(|s| s.id() == id) {
                    s.on_msg(msg, &self.spawner);
                }
            }
            Msg::Pr {
                pr_id, generation, ..
            }
            | Msg::Files {
                pr_id, generation, ..
            }
            | Msg::FileDiff {
                pr_id, generation, ..
            }
            | Msg::Comments {
                pr_id, generation, ..
            }
            | Msg::Approvals {
                pr_id, generation, ..
            } => {
                if let Some(state) = self.pr.as_mut()
                    && &state.pr_id == pr_id
                    && state.generation == *generation
                {
                    state.apply(msg);
                }
            }
        }
    }

    pub fn render(&mut self, f: &mut Frame) {
        let p = self.palette;
        let [top, body, bottom] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(1),
        ])
        .areas(f.area());
        let Some(mut screen) = self.stack.pop() else {
            return;
        };

        let (title, right) = screen.title(self.pr.as_ref(), &self.viewed);
        let spinner = if self.loading() {
            let frames = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
            let i = (self.started.elapsed().as_millis() / 100) as usize % frames.len();
            format!("{} ", frames[i])
        } else {
            String::new()
        };
        ui::bar(
            f,
            top,
            &format!(" rcc · {} · {title}", self.header),
            &format!("{spinner}{right} "),
            p,
        );

        self.ctx(|ctx| screen.render(f, body, ctx));

        if let Some(prompt) = &self.prompt {
            let line = Line::from(vec![
                Span::styled(prompt.label.clone(), p.key()),
                Span::raw(prompt.input.clone()),
            ]);
            f.render_widget(Paragraph::new(line), bottom);
            let x = bottom.x + (prompt.label.chars().count() + prompt.input.chars().count()) as u16;
            f.set_cursor_position((x.min(bottom.right().saturating_sub(1)), bottom.y));
        } else if let Some((msg, is_err)) = &self.message {
            let style = if *is_err { p.error() } else { p.ok() };
            f.render_widget(
                Paragraph::new(Span::styled(format!(" {msg}"), style)),
                bottom,
            );
        } else {
            ui::hints(f, bottom, screen.hints(), p);
        }
        if self.help {
            ui::help_popup(f, screen.name(), &screen.help(), p);
        }
        self.stack.push(screen);
    }
}

/// Help lines shown on every screen, after the screen's own.
pub const COMMON_HELP: &[(&str, &str)] = &[
    ("", "Everywhere"),
    ("j k ↓ ↑", "move"),
    ("Space b PgDn PgUp", "page down / up"),
    ("^d ^u", "half page down / up"),
    ("g G Home End", "top / bottom"),
    ("q Esc ←", "back (q quits from the repository list)"),
    ("$ ^r", "reload"),
    ("?", "this help"),
    ("^c", "quit now"),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::fake::FakeApi;
    use crate::highlight::Highlighter;
    use chrono::Utc;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::KeyEvent;
    use tokio::sync::mpsc::UnboundedReceiver;

    fn pr(id: &str, title: &str, status: PrStatus) -> PullRequest {
        PullRequest {
            id: id.into(),
            repo: "svc".into(),
            title: title.into(),
            description: "Adds idempotency keys.".into(),
            author: "alice".into(),
            created: Utc::now(),
            last_activity: Utc::now(),
            status,
            source_ref: "feature".into(),
            dest_ref: "main".into(),
            source_commit: Some("s1".into()),
            dest_commit: Some("d1".into()),
            merge_base: Some("d1".into()),
            revision_id: Some("rev".into()),
        }
    }

    fn fake() -> FakeApi {
        let blob = |id: &str, path: &str| {
            Some(BlobRef {
                id: id.into(),
                path: path.into(),
            })
        };
        FakeApi {
            repos: vec!["svc".into(), "web".into()],
            prs: vec![
                pr("7", "Add idempotency keys", PrStatus::Open),
                pr("3", "Old work", PrStatus::Merged),
            ],
            files: vec![
                FileChange {
                    before: blob("o1", "src/ledger.rs"),
                    after: blob("n1", "src/ledger.rs"),
                    kind: ChangeKind::Modified,
                },
                FileChange {
                    before: None,
                    after: blob("n2", "README.md"),
                    kind: ChangeKind::Added,
                },
            ],
            blobs: [
                ("o1".to_string(), b"fn apply() {\n    push();\n}\n".to_vec()),
                (
                    "n1".to_string(),
                    b"fn apply() {\n    if seen() {\n        push();\n    }\n}\n".to_vec(),
                ),
                ("n2".to_string(), b"# svc\n".to_vec()),
            ]
            .into(),
            comments: vec![CommentGroup {
                after_commit: Some("s1".into()),
                location: Some(Location {
                    path: "src/ledger.rs".into(),
                    line: 2,
                    side: Side::After,
                }),
                comments: vec![Comment {
                    id: "c1".into(),
                    author: "bob".into(),
                    content: "Should this be a BTreeSet?".into(),
                    created: Utc::now(),
                    in_reply_to: None,
                    deleted: false,
                    reactions: vec![(":thumbsup:".into(), 2)],
                }],
            }],
        }
    }

    fn app(
        repo: Option<&str>,
        pr: Option<&str>,
    ) -> (App, UnboundedReceiver<Msg>, std::path::PathBuf) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let hl = Highlighter::new(crate::highlight::DEFAULT_THEME).ok();
        let spawner = Spawner {
            api: Arc::new(fake()),
            tx,
            highlighter: Arc::new(hl),
        };
        let dir = std::env::temp_dir().join(format!(
            "rcc-app-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let viewed = ViewedStore::at(dir.join("viewed.json"));
        let app = App::new(
            spawner,
            viewed,
            Palette { color: true },
            3,
            "test@region".into(),
            repo.map(String::from),
            pr.map(String::from),
        );
        (app, rx, dir)
    }

    /// Feeds background results into the app until it stops loading, then draws once
    /// (screens place their cursor on first draw, as in a real terminal).
    async fn settle(app: &mut App, rx: &mut UnboundedReceiver<Msg>) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
        while app.loading() && tokio::time::Instant::now() < deadline {
            if let Ok(Some(m)) =
                tokio::time::timeout(std::time::Duration::from_millis(100), rx.recv()).await
            {
                app.on_msg(m);
            }
        }
        while let Ok(m) = rx.try_recv() {
            app.on_msg(m);
        }
        screen(app);
    }

    fn screen(app: &mut App) -> String {
        let mut t = Terminal::new(TestBackend::new(100, 30)).unwrap();
        t.draw(|f| app.render(f)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn press(app: &mut App, keys: &str) {
        for c in keys.chars() {
            let code = match c {
                '\n' => KeyCode::Enter,
                '\t' => KeyCode::Tab,
                c => KeyCode::Char(c),
            };
            app.on_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
        }
    }

    #[tokio::test]
    async fn browse_repo_to_diff() {
        let (mut app, mut rx, dir) = app(None, None);
        settle(&mut app, &mut rx).await;
        let s = screen(&mut app);
        assert!(s.contains("svc") && s.contains("web"), "{s}");

        press(&mut app, "\n");
        settle(&mut app, &mut rx).await;
        let s = screen(&mut app);
        assert!(s.contains("Add idempotency keys"), "{s}");
        assert!(
            !s.contains("Old work"),
            "merged PR shown under open filter:\n{s}"
        );

        press(&mut app, "\n");
        settle(&mut app, &mut rx).await;
        let s = screen(&mut app);
        assert!(s.contains("alice wants to merge feature → main"), "{s}");
        assert!(
            s.contains("All changes") && s.contains("src/ledger.rs"),
            "{s}"
        );
        assert!(
            s.contains("Approved by: carol") && s.contains("2-reviewers"),
            "{s}"
        );

        press(&mut app, "\n");
        let s = screen(&mut app);
        assert!(s.contains("if seen() {"), "{s}");
        assert!(
            s.contains("Should this be a BTreeSet?") && s.contains("×2"),
            "{s}"
        );
        assert!(
            !s.contains('⠋') && !s.contains("loading"),
            "still loading:\n{s}"
        );

        // Tab marks ledger.rs viewed and moves on to README.md.
        press(&mut app, "\t");
        let s = screen(&mut app);
        assert!(s.contains("2/2 README.md"), "{s}");
        press(&mut app, "q");
        let s = screen(&mut app);
        assert!(s.contains("1/2 viewed"), "{s}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn file_jump_puts_header_at_top() {
        let (mut app, mut rx, dir) = app(Some("svc"), Some("7"));
        settle(&mut app, &mut rx).await;
        press(&mut app, "\n");
        screen(&mut app);
        press(&mut app, "]f");
        let s = screen(&mut app);
        let first_body_line = s.lines().nth(1).unwrap();
        assert!(first_body_line.contains("▾ README.md"), "{s}");
        // Redraws without movement must not shift the view.
        let again = screen(&mut app);
        assert_eq!(s, again);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn limit_to_merged() {
        let (mut app, mut rx, dir) = app(Some("svc"), None);
        settle(&mut app, &mut rx).await;
        press(&mut app, "l");
        // The prompt starts empty for the default limit.
        for c in "status:merged".chars() {
            press(&mut app, &c.to_string());
        }
        press(&mut app, "\n");
        settle(&mut app, &mut rx).await;
        let s = screen(&mut app);
        assert!(
            s.contains("Old work") && !s.contains("Add idempotency"),
            "{s}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn search_in_pager() {
        let (mut app, mut rx, dir) = app(Some("svc"), Some("7"));
        settle(&mut app, &mut rx).await;
        press(&mut app, "\n");
        screen(&mut app);
        press(&mut app, "/svc\n");
        let s = screen(&mut app);
        assert!(s.contains("2/2 README.md"), "{s}");
        press(&mut app, "/nomatch\n");
        let s = screen(&mut app);
        assert!(s.contains("Not found: nomatch"), "{s}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
