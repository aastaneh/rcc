//! The screen stack, input routing and shared PR state.

use crate::compose::{self, Answer, Choice, EditIntent, MergeNext, Purpose, WriteOp};
use crate::diff::FileDiff;
use crate::editor;
use crate::external::Run;
use crate::model::*;
use crate::screens::{Screen, overview::OverviewScreen, prs::PrsScreen, repos::ReposScreen};
use crate::tasks::{Msg, Reload, Spawner};
use crate::threads::{self, Thread};
use crate::ui::{self, Palette};
use crate::viewed::ViewedStore;
use ratatui::Frame;
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use std::collections::HashMap;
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
    pub commits: Option<Result<Vec<CommitInfo>, String>>,
    /// File lists of single commits, by commit id; loaded when first viewed.
    pub commit_files: HashMap<String, Vec<FileEntry>>,
    /// Commits whose diff has been asked for.
    pub commits_requested: std::collections::HashSet<String>,
    /// The overview's three-way merge check (open PRs only).
    pub merge_check: Option<Result<MergeCheck, String>>,
    pub activity: Option<Result<Vec<ActivityEvent>, String>>,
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
            commits: None,
            commit_files: HashMap::new(),
            commits_requested: Default::default(),
            merge_check: None,
            activity: None,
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

    pub fn commit(&self, id: &str) -> Option<&CommitInfo> {
        self.commits
            .as_ref()?
            .as_ref()
            .ok()?
            .iter()
            .find(|c| c.id == id)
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
            Msg::Files { scope, result, .. } => {
                let entries = match result {
                    Ok(files) => files
                        .into_iter()
                        .map(|change| FileEntry { change, diff: None })
                        .collect(),
                    Err(e) => {
                        self.errors.push(format!("Loading changes: {e:#}"));
                        vec![]
                    }
                };
                match scope {
                    None => self.files = Some(entries),
                    Some(c) => {
                        self.commit_files.insert(c, entries);
                    }
                }
            }
            Msg::FileDiff {
                scope,
                index,
                result,
                ..
            } => {
                let files = match scope {
                    None => self.files.as_mut(),
                    Some(c) => self.commit_files.get_mut(&c),
                };
                if let Some(f) = files.and_then(|f| f.get_mut(index)) {
                    f.diff = Some(result.map(Arc::new));
                }
            }
            Msg::Commits { result, .. } => {
                self.commits = Some(result.map_err(|e| format!("{e:#}")));
            }
            Msg::MergeCheck { result, .. } => {
                self.merge_check = Some(result.map_err(|e| format!("{e:#}")));
            }
            Msg::Activity { result, .. } => {
                self.activity = Some(result.map_err(|e| format!("{e:#}")));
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
            Msg::Repos { .. } | Msg::PrPage { .. } | Msg::Written { .. } => {}
        }
    }
}

/// Things a screen needs besides itself.
/// Preferences from the config file and command line.
#[derive(Debug, Clone, Copy)]
pub struct Settings {
    pub context_lines: usize,
    /// Start pagers side by side.
    pub split: bool,
    /// After `|`, wait for Enter before returning.
    pub wait_after_pipe: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            context_lines: 3,
            split: false,
            wait_after_pipe: true,
        }
    }
}

pub struct Ctx<'a> {
    pub pr: &'a mut Option<PrState>,
    pub viewed: &'a mut ViewedStore,
    pub spawner: &'a Spawner,
    pub palette: Palette,
    pub settings: Settings,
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

    pub fn fail(&mut self, s: impl Into<String>) {
        *self.message = Some((s.into(), true));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptKind {
    Filter,
    Limit,
    Search,
    Pipe,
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
    /// Open the editor to write a comment.
    Edit(EditIntent),
    /// Ask a one-key question.
    Choose(Choice),
    /// Hand the terminal to another program.
    Run(Run),
}

/// An editor session waiting for the main loop to run it.
pub struct EditRequest {
    pub intent: EditIntent,
    pub template: String,
}

pub struct App {
    stack: Vec<Screen>,
    pr: Option<PrState>,
    viewed: ViewedStore,
    spawner: Spawner,
    palette: Palette,
    settings: Settings,
    next_generation: u64,
    prompt: Option<Prompt>,
    help: bool,
    message: Option<(String, bool)>,
    choice: Option<Choice>,
    pending_edit: Option<EditRequest>,
    pending_run: Option<Run>,
    /// Text whose post failed, offered again for the same purpose so it isn't lost.
    draft: Option<(Purpose, String)>,
    started: Instant,
    pub quit: bool,
    pub header: String,
}

impl App {
    pub fn new(
        spawner: Spawner,
        viewed: ViewedStore,
        palette: Palette,
        settings: Settings,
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
            settings,
            next_generation: 0,
            prompt: None,
            help: false,
            message: None,
            choice: None,
            pending_edit: None,
            pending_run: None,
            draft: None,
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
            settings: self.settings,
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
        if let Some(choice) = self.choice.take() {
            if let KeyCode::Char(c) = key.code
                && let Some(answer) = choice.answer(c)
            {
                match answer {
                    Answer::Write(op) => self.write(op),
                    Answer::CheckMerge(strategy) => {
                        if let Some(state) = &self.pr
                            && let Some(pr) = &state.pr
                        {
                            self.message = Some(("Checking for conflicts…".into(), false));
                            self.spawner
                                .check_merge(pr, strategy, state.generation, true);
                        }
                    }
                }
            } else {
                self.message = Some(("Cancelled.".into(), false));
            }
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
        if key.code == KeyCode::Char('!') {
            self.pending_run = Some(Run::Shell {
                env: self.shell_env(),
            });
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
            Action::Edit(intent) => {
                let prefill = match &self.draft {
                    Some((purpose, text)) if *purpose == intent.purpose => text.clone(),
                    _ => intent.prefill.clone(),
                };
                let template = editor::template(&prefill, &intent.context);
                self.pending_edit = Some(EditRequest { intent, template });
            }
            Action::Choose(c) => self.choice = Some(c),
            Action::Run(r) => self.pending_run = Some(r),
        }
    }

    /// RCC_* variables for a `!` shell, describing the open PR.
    fn shell_env(&self) -> Vec<(String, String)> {
        let mut env = vec![];
        if let Some(state) = &self.pr {
            env.push(("RCC_REPO".into(), state.repo.clone()));
            env.push(("RCC_PR".into(), state.pr_id.clone()));
            if let Some(pr) = &state.pr {
                env.push((
                    "RCC_SOURCE_BRANCH".into(),
                    crate::model::short_ref(&pr.source_ref),
                ));
                env.push((
                    "RCC_DEST_BRANCH".into(),
                    crate::model::short_ref(&pr.dest_ref),
                ));
                for (k, v) in [
                    ("RCC_SOURCE_COMMIT", &pr.source_commit),
                    ("RCC_DEST_COMMIT", &pr.dest_commit),
                    ("RCC_MERGE_BASE", &pr.merge_base),
                ] {
                    if let Some(v) = v {
                        env.push((k.into(), v.clone()));
                    }
                }
            }
        } else if let Some(Screen::Prs(s)) = self.stack.last() {
            env.push(("RCC_REPO".into(), s.repo.clone()));
        }
        env
    }

    /// The program the main loop should run now, if any.
    pub fn take_run(&mut self) -> Option<Run> {
        self.pending_run.take()
    }

    pub fn wait_after_pipe(&self) -> bool {
        self.settings.wait_after_pipe
    }

    /// Called by the main loop with how the program ended.
    pub fn finish_run(&mut self, result: anyhow::Result<Option<i32>>) {
        self.message = match result {
            Err(e) => Some((format!("{e:#}"), true)),
            Ok(Some(code)) => Some((format!("Command exited with status {code}."), true)),
            Ok(None) => None,
        };
    }

    /// The editor session the main loop should run now, if any.
    pub fn take_edit(&mut self) -> Option<EditRequest> {
        self.pending_edit.take()
    }

    /// Called by the main loop with what the editor returned.
    pub fn finish_edit(&mut self, req: EditRequest, result: anyhow::Result<String>) {
        match result {
            Err(e) => self.message = Some((format!("{e:#}"), true)),
            Ok(text) => match editor::parse(&text) {
                None => self.message = Some(("Cancelled (empty message).".into(), false)),
                Some(body) => {
                    self.draft = Some((req.intent.purpose.clone(), body.clone()));
                    let op = match req.intent.purpose {
                        Purpose::MergeMessage { strategy } => {
                            let Some(state) = &self.pr else { return };
                            match compose::merge_op(state, strategy, Some(body)) {
                                Ok(op) => op,
                                Err(e) => {
                                    self.message = Some((e, true));
                                    return;
                                }
                            }
                        }
                        purpose => WriteOp::from_edit(purpose, body),
                    };
                    self.write(op);
                }
            },
        }
    }

    fn write(&mut self, op: WriteOp) {
        let Some(state) = &self.pr else { return };
        self.message = Some(("Saving…".into(), false));
        self.spawner
            .write(op, state.pr_id.clone(), state.generation);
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
        if let Msg::MergeCheck {
            pr_id,
            generation,
            strategy,
            for_merge: true,
            result,
        } = msg
        {
            let Some(state) = self
                .pr
                .as_ref()
                .filter(|s| s.pr_id == pr_id && s.generation == generation)
            else {
                return;
            };
            let next = result
                .map_err(|e| format!("Merge check failed: {e:#}"))
                .and_then(|check| compose::merge_next(state, strategy, &check));
            match next {
                Ok(MergeNext::Confirm(choice)) => {
                    self.message = None;
                    self.apply(Action::Choose(choice));
                }
                Ok(MergeNext::Edit(intent)) => {
                    self.message = None;
                    self.apply(Action::Edit(intent));
                }
                Err(e) => self.message = Some((e, true)),
            }
            return;
        }
        if let Msg::Written {
            pr_id,
            generation,
            result,
        } = msg
        {
            let Some(state) = self
                .pr
                .as_ref()
                .filter(|s| s.pr_id == pr_id && s.generation == generation)
            else {
                return;
            };
            match result {
                Ok((done, reload)) => {
                    self.draft = None;
                    self.message = Some((done.into(), false));
                    match reload {
                        Reload::Comments => {
                            self.spawner
                                .load_comments(state.repo.clone(), pr_id, generation)
                        }
                        Reload::Approvals => {
                            if let Some(pr) = &state.pr {
                                self.spawner.load_approvals(pr, generation);
                            }
                        }
                        Reload::Everything => {
                            // The PR's status changed, so the PR list is out of date too.
                            self.stack.iter_mut().for_each(Screen::mark_stale);
                            let repo = state.repo.clone();
                            self.ctx(|ctx| ctx.open_pr(&repo, &pr_id));
                        }
                    }
                }
                Err(e) => {
                    let kept = if self.draft.is_some() {
                        " Your text is kept for the next try."
                    } else {
                        ""
                    };
                    self.message = Some((format!("Failed: {e:#}.{kept}"), true));
                }
            }
            return;
        }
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
            Msg::Commits {
                pr_id, generation, ..
            }
            | Msg::Activity {
                pr_id, generation, ..
            }
            | Msg::MergeCheck {
                pr_id, generation, ..
            } => {
                if let Some(state) = self.pr.as_mut()
                    && &state.pr_id == pr_id
                    && state.generation == *generation
                {
                    state.apply(msg);
                }
            }
            Msg::Written { .. } => {}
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

        // Body first: the pager builds its rows there, and the title describes them.
        self.ctx(|ctx| screen.render(f, body, ctx));

        let (title, right) = screen.title(self.pr.as_ref(), &self.viewed);
        let spinner = if screen.loading(self.pr.as_ref()) {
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

        if let Some(choice) = &self.choice {
            f.render_widget(
                Paragraph::new(Span::styled(format!(" {}", choice.label()), p.key())),
                bottom,
            );
        } else if let Some(prompt) = &self.prompt {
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
    (
        "!",
        "shell, with RCC_REPO, RCC_PR and the commits set; exit to return",
    ),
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
            comments: std::sync::Mutex::new(vec![CommentGroup {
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
            }]),
            commits: vec![
                commit("s1", "wire key through api", &["c0"]),
                commit("c0", "add seen-set to ledger", &["d1"]),
            ],
            commit_files: [(
                "c0".to_string(),
                vec![FileChange {
                    before: None,
                    after: blob("n2", "README.md"),
                    kind: ChangeKind::Added,
                }],
            )]
            .into(),
            events: vec![ActivityEvent {
                date: Utc::now() - chrono::Duration::hours(2),
                actor: "alice".into(),
                description: "created this PR".into(),
            }],
            ..Default::default()
        }
    }

    fn commit(id: &str, msg: &str, parents: &[&str]) -> CommitInfo {
        CommitInfo {
            id: id.into(),
            message: format!("{msg}\n\nbody"),
            author: "alice".into(),
            date: Utc::now(),
            parents: parents.iter().map(|p| p.to_string()).collect(),
        }
    }

    fn app(
        repo: Option<&str>,
        pr: Option<&str>,
    ) -> (App, UnboundedReceiver<Msg>, std::path::PathBuf) {
        app_with(Arc::new(fake()), repo, pr)
    }

    fn app_with(
        api: Arc<FakeApi>,
        repo: Option<&str>,
        pr: Option<&str>,
    ) -> (App, UnboundedReceiver<Msg>, std::path::PathBuf) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let hl = Highlighter::new(crate::highlight::DEFAULT_THEME).ok();
        let spawner = Spawner {
            api,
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
            Settings::default(),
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
        // Then keep going until things go quiet (writes trigger comment reloads).
        while let Ok(Some(m)) =
            tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
        {
            app.on_msg(m);
        }
        screen(app);
    }

    fn screen(app: &mut App) -> String {
        screen_w(app, 100)
    }

    fn screen_w(app: &mut App, width: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(width, 30)).unwrap();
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
                '\u{1b}' => KeyCode::Esc,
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

    use crate::api::fake::Call;

    /// Opens PR 7 in the pager with the cursor on the first match of `find`.
    async fn pager_at(
        find: &str,
    ) -> (
        App,
        UnboundedReceiver<Msg>,
        std::path::PathBuf,
        Arc<FakeApi>,
    ) {
        let api = Arc::new(fake());
        let (mut app, mut rx, dir) = app_with(api.clone(), Some("svc"), Some("7"));
        settle(&mut app, &mut rx).await;
        press(&mut app, "\n");
        screen(&mut app);
        press(&mut app, &format!("/{find}\n"));
        screen(&mut app);
        (app, rx, dir, api)
    }

    fn calls(api: &FakeApi) -> Vec<Call> {
        api.calls.lock().unwrap().clone()
    }

    /// Answers the pending editor session as if the user typed `text` above the scissors.
    fn type_in_editor(app: &mut App, text: &str) {
        let req = app.take_edit().expect("editor should open");
        let saved = format!("{text}{}", req.template);
        app.finish_edit(req, Ok(saved));
    }

    #[tokio::test]
    async fn inline_comment_on_added_line() {
        let (mut app, mut rx, dir, api) = pager_at("if seen").await;
        press(&mut app, "c");
        let req = app.take_edit().expect("editor should open");
        assert!(
            req.template.contains("src/ledger.rs line 2 (new version)"),
            "{}",
            req.template
        );
        assert!(
            req.template.contains("# >         2 +     if seen() {"),
            "{}",
            req.template
        );
        let saved = format!("Looks **good**{}", req.template);
        app.finish_edit(req, Ok(saved));
        settle(&mut app, &mut rx).await;
        let Call::Post(target, text) = &calls(&api)[0] else {
            panic!("{:?}", calls(&api))
        };
        assert_eq!(text, "Looks **good**");
        assert_eq!(
            target.location,
            Some(Location {
                path: "src/ledger.rs".into(),
                line: 2,
                side: Side::After
            })
        );
        assert_eq!(
            (target.before_commit.as_str(), target.after_commit.as_str()),
            ("d1", "s1")
        );
        let s = screen(&mut app);
        assert!(s.contains("Looks **good**"), "{s}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn inline_comment_on_deleted_line_uses_old_side() {
        let (mut app, mut rx, dir, api) = pager_at("push();").await;
        // First match is the deleted "    push();" line (old line 2).
        press(&mut app, "c");
        type_in_editor(&mut app, "why?");
        settle(&mut app, &mut rx).await;
        let Call::Post(target, _) = &calls(&api)[0] else {
            panic!()
        };
        assert_eq!(
            target.location,
            Some(Location {
                path: "src/ledger.rs".into(),
                line: 2,
                side: Side::Before
            })
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn reply_edit_delete_react() {
        let (mut app, mut rx, dir, api) = pager_at("BTreeSet").await;
        press(&mut app, "r");
        let req = app.take_edit().unwrap();
        assert!(req.template.contains("bob wrote"), "{}", req.template);
        app.finish_edit(req, Ok("HashSet is fine".into()));
        settle(&mut app, &mut rx).await;
        assert_eq!(
            calls(&api)[0],
            Call::Reply("c1".into(), "HashSet is fine".into())
        );
        assert!(screen(&mut app).contains("HashSet is fine"));

        // The cursor stays on bob's comment across the reload.
        press(&mut app, "e");
        let req = app.take_edit().unwrap();
        assert!(
            req.template.starts_with("Should this be a BTreeSet?"),
            "{}",
            req.template
        );
        let edited = req.template.replace("BTreeSet?", "BTreeSet??");
        app.finish_edit(req, Ok(edited));
        settle(&mut app, &mut rx).await;
        assert_eq!(
            calls(&api)[1],
            Call::Update("c1".into(), "Should this be a BTreeSet??".into())
        );

        press(&mut app, "+");
        assert!(
            screen(&mut app).contains("React: 1"),
            "{}",
            screen(&mut app)
        );
        press(&mut app, "8");
        settle(&mut app, &mut rx).await;
        assert_eq!(calls(&api)[2], Call::React("c1".into(), ":eyes:".into()));

        press(&mut app, "d");
        assert!(screen(&mut app).contains("Delete this comment by bob? (y/N)"));
        press(&mut app, "n");
        assert!(screen(&mut app).contains("Cancelled."));
        press(&mut app, "d");
        press(&mut app, "y");
        settle(&mut app, &mut rx).await;
        assert_eq!(calls(&api)[3], Call::Delete("c1".into()));
        assert!(screen(&mut app).contains("(deleted)"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn empty_message_cancels_and_failed_post_keeps_draft() {
        let (mut app, mut rx, dir, api) = pager_at("if seen").await;
        press(&mut app, "c");
        type_in_editor(&mut app, "");
        assert!(screen(&mut app).contains("Cancelled (empty message)."));
        assert!(calls(&api).is_empty());

        *api.fail_writes.lock().unwrap() = Some("AccessDenied".into());
        press(&mut app, "c");
        type_in_editor(&mut app, "my precious words");
        settle(&mut app, &mut rx).await;
        let s = screen(&mut app);
        assert!(
            s.contains("Failed: AccessDenied") && s.contains("kept"),
            "{s}"
        );

        *api.fail_writes.lock().unwrap() = None;
        press(&mut app, "c");
        let req = app.take_edit().unwrap();
        assert!(
            req.template.starts_with("my precious words"),
            "{}",
            req.template
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn general_comment_from_overview_and_comment_targets() {
        let api = Arc::new(fake());
        let (mut app, mut rx, dir) = app_with(api.clone(), Some("svc"), Some("7"));
        settle(&mut app, &mut rx).await;
        press(&mut app, "r");
        assert!(screen(&mut app).contains("Move the cursor onto a comment first."));
        press(&mut app, "C");
        type_in_editor(&mut app, "LGTM");
        settle(&mut app, &mut rx).await;
        let Call::Post(target, text) = &calls(&api)[0] else {
            panic!()
        };
        assert_eq!((target.location.clone(), text.as_str()), (None, "LGTM"));
        let s = screen(&mut app);
        assert!(s.contains("Discussion (1)") && s.contains("LGTM"), "{s}");
        // The new comment is selectable: reply to it.
        press(&mut app, "G");
        press(&mut app, "r");
        let req = app.take_edit().unwrap();
        assert!(req.template.contains("me wrote"), "{}", req.template);
        let _ = std::fs::remove_dir_all(dir);
    }

    async fn overview(api: &Arc<FakeApi>) -> (App, UnboundedReceiver<Msg>, std::path::PathBuf) {
        let (mut app, mut rx, dir) = app_with(api.clone(), Some("svc"), Some("7"));
        settle(&mut app, &mut rx).await;
        (app, rx, dir)
    }

    #[tokio::test]
    async fn overview_shows_merge_status_commits_and_timeline() {
        let api = Arc::new(fake());
        let (mut app, mut rx, dir) = overview(&api).await;
        let s = screen(&mut app);
        assert!(s.contains("Merge: no conflicts with main"), "{s}");
        assert!(
            s.contains("Commits (2)") && s.contains("c0 add seen-set to ledger"),
            "{s}"
        );
        // Oldest first: c0 before s1.
        assert!(s.find("c0 add seen").unwrap() < s.find("s1 wire key").unwrap());

        press(&mut app, "t");
        settle(&mut app, &mut rx).await;
        let s = screen(&mut app);
        assert!(s.contains("created this PR"), "{s}");
        assert!(
            s.contains("commented on src/ledger.rs:2: Should this be a BTreeSet?"),
            "{s}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn commit_view_shows_only_that_commit() {
        let api = Arc::new(fake());
        let (mut app, mut rx, dir) = overview(&api).await;
        // Cursor starts on "All changes"; down past two files, a blank and the heading.
        press(&mut app, "jjjjj\n");
        settle(&mut app, &mut rx).await;
        let s = screen(&mut app);
        assert!(s.contains("commit c0 · 1/1 README.md"), "{s}");
        assert!(!s.contains("ledger.rs"), "{s}");
        press(&mut app, "c");
        assert!(screen(&mut app).contains("Comments are shown in the All changes view"));
        press(&mut app, "v");
        assert!(screen(&mut app).contains("Viewed marks apply to the All changes view."));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn approve_and_revoke() {
        let api = Arc::new(fake());
        let (mut app, mut rx, dir) = overview(&api).await;
        press(&mut app, "a");
        assert!(screen(&mut app).contains("Approve PR #7? (y/N)"));
        press(&mut app, "y");
        settle(&mut app, &mut rx).await;
        press(&mut app, "A");
        assert!(screen(&mut app).contains("Revoke your approval of PR #7? (y/N)"));
        press(&mut app, "x"); // anything but y cancels
        press(&mut app, "A");
        press(&mut app, "y");
        settle(&mut app, &mut rx).await;
        assert_eq!(calls(&api), vec![Call::Approve(true), Call::Approve(false)]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn squash_merge_uses_editor_message() {
        let api = Arc::new(fake());
        let (mut app, mut rx, dir) = overview(&api).await;
        press(&mut app, "M");
        assert!(
            screen(&mut app).contains("Merge into main: 1 fast-forward  2 squash  3 three-way")
        );
        press(&mut app, "2");
        settle(&mut app, &mut rx).await;
        let req = app
            .take_edit()
            .expect("editor should open for the merge message");
        assert!(
            req.template
                .starts_with("Add idempotency keys\n\nAdds idempotency keys."),
            "{}",
            req.template
        );
        let msg = req
            .template
            .replacen("Add idempotency keys", "Idempotency keys (#7)", 1);
        app.finish_edit(req, Ok(msg));
        settle(&mut app, &mut rx).await;
        assert_eq!(
            calls(&api),
            vec![Call::Merge(
                MergeStrategy::Squash,
                Some("Idempotency keys (#7)\n\nAdds idempotency keys.".into())
            )]
        );
        let s = screen(&mut app);
        assert!(s.contains("· merged ·"), "PR should reload as merged:\n{s}");
        press(&mut app, "M");
        assert!(screen(&mut app).contains("This PR is merged."));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn fast_forward_confirms_and_empty_message_cancels_merge() {
        let api = Arc::new(fake());
        let (mut app, mut rx, dir) = overview(&api).await;
        press(&mut app, "M3");
        settle(&mut app, &mut rx).await;
        let req = app.take_edit().unwrap();
        app.finish_edit(req, Ok(String::new()));
        assert!(screen(&mut app).contains("Cancelled (empty message)."));

        press(&mut app, "M1");
        settle(&mut app, &mut rx).await;
        assert!(screen(&mut app).contains("Fast-forward main to feature? (y/N)"));
        press(&mut app, "y");
        settle(&mut app, &mut rx).await;
        assert_eq!(
            calls(&api),
            vec![Call::Merge(MergeStrategy::FastForward, None)]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn conflicts_block_merge() {
        let api = Arc::new(fake());
        *api.merge_check.lock().unwrap() = Some(MergeCheck {
            mergeable: false,
            conflicts: vec!["src/ledger.rs".into()],
        });
        let (mut app, mut rx, dir) = overview(&api).await;
        assert!(screen(&mut app).contains("Merge: conflicts in 1 file(s): src/ledger.rs"));
        press(&mut app, "M3");
        settle(&mut app, &mut rx).await;
        let s = screen(&mut app);
        assert!(s.contains("Conflicts in 1 file: src/ledger.rs"), "{s}");
        assert!(app.take_edit().is_none());

        *api.merge_check.lock().unwrap() = Some(MergeCheck {
            mergeable: false,
            conflicts: vec![],
        });
        press(&mut app, "M1");
        settle(&mut app, &mut rx).await;
        assert!(screen(&mut app).contains("Can't fast-forward: main has moved on."));
        assert!(calls(&api).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn close_pr() {
        let api = Arc::new(fake());
        let (mut app, mut rx, dir) = overview(&api).await;
        press(&mut app, "\n");
        screen(&mut app);
        // Also works from the pager.
        press(&mut app, "X");
        assert!(screen(&mut app).contains("Close PR #7 without merging? (y/N)"));
        press(&mut app, "y");
        settle(&mut app, &mut rx).await;
        assert_eq!(calls(&api), vec![Call::Close]);
        press(&mut app, "q");
        assert!(screen(&mut app).contains("· closed ·"));
        // Back on the PR list, it reloads: the closed PR is gone from "open".
        press(&mut app, "q");
        settle(&mut app, &mut rx).await;
        let s = screen(&mut app);
        assert!(
            s.contains("No pull requests match.") && !s.contains("Add idempotency"),
            "{s}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn overview_cursor_survives_late_rows() {
        let api = Arc::new(fake());
        let (mut app, mut rx, dir) = app_with(api, Some("svc"), Some("7"));
        // Collect everything, then deliver approvals and the merge check last.
        let mut late = vec![];
        let mut early = vec![];
        while let Ok(Some(m)) =
            tokio::time::timeout(std::time::Duration::from_millis(300), rx.recv()).await
        {
            match m {
                Msg::Approvals { .. } | Msg::MergeCheck { .. } => late.push(m),
                m => early.push(m),
            }
        }
        early.into_iter().for_each(|m| app.on_msg(m));
        screen(&mut app); // cursor placed on "All changes"
        late.into_iter().for_each(|m| app.on_msg(m));
        screen(&mut app);
        press(&mut app, "j\n"); // first file
        let s = screen(&mut app);
        assert!(s.contains("1/2 src/ledger.rs"), "{s}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn split_view_pairs_lines_when_wide_enough() {
        let (mut app, mut rx, dir) = app(Some("svc"), Some("7"));
        settle(&mut app, &mut rx).await;
        press(&mut app, "\n");
        screen(&mut app);
        press(&mut app, "s");
        let s = screen(&mut app);
        assert!(
            s.contains("Side by side needs 120 columns (this is 100)"),
            "{s}"
        );
        assert!(!s.contains("· split"), "{s}");

        let s = screen_w(&mut app, 140);
        assert!(s.contains("· split"), "{s}");
        // The removed line sits beside its re-indented copy, not the inserted `if`.
        let row = s.lines().find(|l| l.matches("push();").count() == 2);
        assert!(row.is_some(), "{s}");
        let row = row.unwrap();
        assert!(
            row.find("push();").unwrap() < row.find('│').unwrap(),
            "{row}"
        );
        let if_row = s.lines().find(|l| l.contains("if seen() {")).unwrap();
        assert!(!if_row.contains("push();"), "{if_row}");
        // Context lines appear on both sides.
        assert!(
            s.lines().any(|l| l.matches("fn apply() {").count() == 2),
            "{s}"
        );

        // Changed words keep their stronger color in side-by-side cells.
        assert!(split_has_word_marks(&mut app, 140));

        press(&mut app, "s");
        let s = screen_w(&mut app, 140);
        assert!(s.contains("Unified view.") && !s.contains("· split"), "{s}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn pipe_sends_patch_and_remembers_command() {
        let (mut app, mut rx, dir) = app(Some("svc"), Some("7"));
        settle(&mut app, &mut rx).await;
        press(&mut app, "\n");
        screen(&mut app);
        press(&mut app, "|less -R\n");
        let Some(Run::Pipe { cmd, input }) = app.take_run() else {
            panic!("expected a pipe");
        };
        assert_eq!(cmd, "less -R");
        assert!(
            input.starts_with("diff --git a/src/ledger.rs b/src/ledger.rs\n"),
            "{input}"
        );
        assert!(input.contains("+    if seen() {\n"), "{input}");
        assert!(input.contains("diff --git a/README.md b/README.md\nnew file mode 100644\n"));

        press(&mut app, "|");
        assert!(screen(&mut app).contains("Pipe diff to: less -R"));
        press(&mut app, "\u{1b}");
        app.finish_run(Ok(Some(2)));
        assert!(screen(&mut app).contains("Command exited with status 2."));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn shell_gets_pr_variables() {
        let (mut app, mut rx, dir) = app(Some("svc"), Some("7"));
        settle(&mut app, &mut rx).await;
        press(&mut app, "!");
        let Some(Run::Shell { env }) = app.take_run() else {
            panic!("expected a shell");
        };
        assert!(env.contains(&("RCC_REPO".into(), "svc".into())), "{env:?}");
        assert!(env.contains(&("RCC_PR".into(), "7".into())), "{env:?}");
        assert!(env.iter().any(|(k, _)| k == "RCC_SOURCE_COMMIT"), "{env:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Whether any cell is drawn in the "changed word" color.
    fn split_has_word_marks(app: &mut App, width: u16) -> bool {
        let mut t = Terminal::new(TestBackend::new(width, 30)).unwrap();
        t.draw(|f| app.render(f)).unwrap();
        let emph = Palette { color: true }.add_emph().bg;
        t.backend()
            .buffer()
            .content()
            .iter()
            .any(|c| Some(c.bg) == emph)
    }
}
