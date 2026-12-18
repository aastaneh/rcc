//! rcc — review AWS CodeCommit pull requests in the terminal.

mod api;
mod app;
mod compose;
mod config;
mod demo;
mod diff;
mod editor;
mod external;
mod highlight;
mod input;
mod model;
mod patch;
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
    /// Unchanged lines shown around each change (z toggles full files) [default: 3]
    #[arg(short = 'U', long = "context", value_name = "N")]
    context: Option<usize>,
    /// Syntax highlighting theme [default: base16-ocean.dark]
    #[arg(long)]
    theme: Option<String>,
    /// Start the diff pager side by side (s toggles)
    #[arg(long)]
    split: bool,
    /// List available themes and exit
    #[arg(long)]
    list_themes: bool,
    /// Turn off syntax highlighting
    #[arg(long)]
    no_highlight: bool,
    /// Print a shell completion script and exit
    #[arg(long, value_name = "SHELL")]
    completions: Option<clap_complete::Shell>,
    /// Print an example config file and exit
    #[arg(long)]
    print_config: bool,
    /// Use made-up data instead of AWS (for screenshots)
    #[arg(long, hide = true)]
    demo: bool,
}

const AFTER_HELP: &str = "Press ? inside rcc for keybindings. Set NO_COLOR to turn colors off.
Defaults can be set in ~/.config/rcc/config.toml (see --print-config); flags override them.";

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
    if cli.print_config {
        print!("{}", config::EXAMPLE);
        return Ok(());
    }
    if cli.pr.is_some() && cli.repo.is_none() {
        anyhow::bail!("a PR id needs a repository: rcc <repo> <pr>");
    }
    let config = config::Config::load()?;
    let profile = cli.profile.clone().or(config.profile.clone());
    let region = cli.region.clone().or(config.region.clone());
    let theme = cli
        .theme
        .clone()
        .or(config.theme.clone())
        .unwrap_or_else(|| highlight::DEFAULT_THEME.into());
    let settings = app::Settings {
        context_lines: cli.context.or(config.context).unwrap_or(3),
        split: cli.split || config.split.unwrap_or(false),
        wait_after_pipe: config.wait_after_pipe.unwrap_or(true),
    };

    let color = std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty());
    let highlighter = if cli.no_highlight || config.highlight == Some(false) || !color {
        None
    } else {
        Some(highlight::Highlighter::new(&theme).map_err(anyhow::Error::msg)?)
    };

    let (api, header, viewed): (Arc<dyn api::Api>, String, viewed::ViewedStore) = if cli.demo {
        // Viewed marks go to a throwaway file, not the user's real state.
        let path = std::env::temp_dir().join(format!("rcc-demo-{}.json", std::process::id()));
        (
            Arc::new(demo::api()),
            "demo@us-east-1".into(),
            viewed::ViewedStore::at(path),
        )
    } else {
        let api = api::AwsApi::new(profile.as_deref(), region.as_deref()).await;
        let profile = profile
            .or_else(|| std::env::var("AWS_PROFILE").ok())
            .unwrap_or_else(|| "default".into());
        let header = format!("{profile}@{}", api.region());
        (Arc::new(api), header, viewed::ViewedStore::load())
    };

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let spawner = tasks::Spawner {
        api,
        tx,
        highlighter: Arc::new(highlighter),
    };
    let mut app = App::new(
        spawner,
        viewed,
        ui::Palette { color },
        settings,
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
            if let Some(run) = app.take_run() {
                input.pause();
                ratatui::restore();
                let wait = app.wait_after_pipe();
                let result = tokio::task::block_in_place(|| external::run(&run, wait));
                terminal = ratatui::init();
                input.resume();
                app.finish_run(result);
            }
        }
        Ok(())
    }
    .await;
    ratatui::restore();
    result
}
