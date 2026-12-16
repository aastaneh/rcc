//! rcc — review AWS CodeCommit pull requests in the terminal.

mod api;
mod app;
mod compose;
mod diff;
mod editor;
mod highlight;
mod input;
mod model;
mod screens;
mod tasks;
mod threads;
mod ui;
mod viewed;

use anyhow::Result;
use app::App;
use clap::{CommandFactory, Parser};
use std::sync::Arc;
use std::time::Duration;

#[derive(Parser, Debug)]
#[command(version, about = "Review AWS CodeCommit pull requests in the terminal", after_help = AFTER_HELP)]
struct Cli {
    /// Repository to open directly (skips the repository list)
    repo: Option<String>,
    /// Pull request id to open directly (needs REPO)
    pr: Option<String>,
    /// AWS profile (defaults to AWS_PROFILE or "default")
    #[arg(long)]
    profile: Option<String>,
    /// AWS region (defaults to AWS_REGION or the profile's region)
    #[arg(long)]
    region: Option<String>,
    /// Unchanged lines shown around each change (z toggles full files)
    #[arg(short = 'U', long = "context", default_value_t = 3, value_name = "N")]
    context: usize,
    /// Syntax highlighting theme
    #[arg(long, default_value = highlight::DEFAULT_THEME)]
    theme: String,
    /// List available themes and exit
    #[arg(long)]
    list_themes: bool,
    /// Turn off syntax highlighting
    #[arg(long)]
    no_highlight: bool,
    /// Print a shell completion script and exit
    #[arg(long, value_name = "SHELL")]
    completions: Option<clap_complete::Shell>,
}

const AFTER_HELP: &str = "Press ? inside rcc for keybindings. Set NO_COLOR to turn colors off.";

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    if let Some(shell) = cli.completions {
        clap_complete::generate(shell, &mut Cli::command(), "rcc", &mut std::io::stdout());
        return Ok(());
    }
    if cli.list_themes {
        for t in highlight::theme_names() {
            println!("{t}");
        }
        return Ok(());
    }
    if cli.pr.is_some() && cli.repo.is_none() {
        anyhow::bail!("a PR id needs a repository: rcc <repo> <pr>");
    }

    let color = std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty());
    let highlighter = if cli.no_highlight || !color {
        None
    } else {
        Some(highlight::Highlighter::new(&cli.theme).map_err(anyhow::Error::msg)?)
    };

    let api = api::AwsApi::new(cli.profile.as_deref(), cli.region.as_deref()).await;
    let profile = cli
        .profile
        .clone()
        .or_else(|| std::env::var("AWS_PROFILE").ok())
        .unwrap_or_else(|| "default".into());
    let header = format!("{profile}@{}", api.region());

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let spawner = tasks::Spawner {
        api: Arc::new(api),
        tx,
        highlighter: Arc::new(highlighter),
    };
    let mut app = App::new(
        spawner,
        viewed::ViewedStore::load(),
        ui::Palette { color },
        cli.context,
        header,
        cli.repo,
        cli.pr,
    );

    let mut terminal = ratatui::init();
    let mut input = input::Input::start();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    let result: Result<()> = async {
        loop {
            terminal.draw(|f| app.render(f))?;
            tokio::select! {
                ev = input.events.recv() => match ev {
                    Some(Ok(ev)) => app.on_event(ev),
                    Some(Err(e)) => return Err(e.into()),
                    None => break,
                },
                Some(msg) = rx.recv() => {
                    app.on_msg(msg);
                    // Apply everything that's queued before redrawing.
                    while let Ok(msg) = rx.try_recv() {
                        app.on_msg(msg);
                    }
                }
                _ = tick.tick(), if app.loading() => {}
            }
            if app.quit {
                break;
            }
            if let Some(req) = app.take_edit() {
                // Hand the terminal to the editor: stop reading keys, leave raw mode.
                input.pause();
                ratatui::restore();
                let result = tokio::task::block_in_place(|| editor::edit(&req.template));
                // A fresh Terminal has an empty buffer, so the next draw repaints
                // everything. (terminal.clear() would query the cursor position, which
                // times out here.)
                terminal = ratatui::init();
                input.resume();
                app.finish_edit(req, result);
            }
        }
        Ok(())
    }
    .await;
    ratatui::restore();
    result
}
