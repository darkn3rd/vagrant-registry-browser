mod actions;
mod api;
mod app;
mod console;
mod jobs;
mod pattern;
mod ui;

use anyhow::Result;
use clap::Parser;
use crossterm::event::{self, Event, KeyEventKind};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

/// Terminal UI for browsing the public Vagrant box registry.
#[derive(Parser, Debug)]
#[command(
    name = "vrb",
    version = concat!(env!("CARGO_PKG_VERSION"), " (Vagrant Registry Browser)"),
    about = "vrb (Vagrant Registry Browser): terminal UI for browsing the public Vagrant box registry"
)]
struct Cli {
    /// Initial search query.
    #[arg(default_value = "")]
    query: String,

    /// Start by listing all boxes of this user / organization.
    #[arg(short, long)]
    user: Option<String>,

    /// Directory that downloaded .box files go under.
    #[arg(short, long, default_value = "boxes")]
    download_dir: PathBuf,

    /// Path to the vagrant-registry-export binary (default: look on PATH).
    #[arg(long)]
    export_bin: Option<PathBuf>,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    if let Some(code) = console::relaunch_if_needed()? {
        std::process::exit(code);
    }
    let client = api::Client::new()?;
    let (tx, rx) = mpsc::channel();
    let mut app = app::App::new(client, tx, cli.query, cli.download_dir);
    if let Some(b) = cli.export_bin {
        app.export_bin = Some(b);
    }
    app.start(cli.user);

    let mut terminal = ratatui::init();
    let res = run(&mut terminal, &mut app, &rx);
    ratatui::restore();
    res
}

fn run(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut app::App,
    rx: &mpsc::Receiver<jobs::Msg>,
) -> Result<()> {
    while !app.quit {
        terminal.draw(|f| ui::draw(f, app))?;
        if event::poll(Duration::from_millis(100))?
            && let Event::Key(k) = event::read()?
        {
            // Windows also reports key releases.
            if k.kind == KeyEventKind::Press {
                app.on_key(k);
            }
        }
        while let Ok(m) = rx.try_recv() {
            app.on_msg(m);
        }
    }
    Ok(())
}
