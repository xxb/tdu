mod app;
mod cli;
mod clipboard;
mod delete;
mod discovery;
mod non_interactive;
mod scanner;
mod tree;
mod ui;

use crate::app::App;
use crate::cli::Cli;
use crate::scanner::ScanConfig;
use crate::tree::{resolve_absolute_path, SizeMode, UnitMode};
use clap::Parser;
use crossterm::event::{self, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use std::io::{self, IsTerminal};
use std::process;
use std::time::Duration;

fn main() {
    if let Err(err) = run() {
        eprintln!("tdu: {err}");
        process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let cli = Cli::parse();
    let excludes = cli.build_excludes()?;

    if !cli.path.exists() {
        return Err(format!("Path does not exist: '{}'", cli.path.display()));
    }

    let root = resolve_absolute_path(&cli.path);

    let size_mode = if cli.apparent_size {
        SizeMode::Apparent
    } else {
        SizeMode::Disk
    };
    let unit_mode = if cli.si {
        UnitMode::Si
    } else {
        UnitMode::Binary
    };

    let scan_config = ScanConfig {
        root,
        same_fs: cli.same_fs(),
        excludes,
        threads: cli.threads,
    };

    if cli.non_interactive || !io::stdout().is_terminal() {
        return non_interactive::run(&scan_config, size_mode, unit_mode);
    }

    run_tui(scan_config, size_mode, unit_mode)
}

fn run_tui(
    scan_config: ScanConfig,
    size_mode: SizeMode,
    unit_mode: UnitMode,
) -> Result<(), String> {
    install_panic_hook();
    enable_raw_mode().map_err(|err| format!("Failed to enable raw mode: {err}"))?;
    let mut stdout = io::stdout();
    if let Err(err) = execute!(stdout, EnterAlternateScreen) {
        let _ = disable_raw_mode();
        return Err(format!("Failed to enter alternate screen: {err}"));
    }

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = match Terminal::new(backend) {
        Ok(term) => term,
        Err(err) => {
            let _ = restore_terminal();
            return Err(format!("Failed to initialize terminal: {err}"));
        }
    };

    let mut app = App::new_scanning(scan_config, size_mode, unit_mode);
    let loop_result = run_event_loop(&mut terminal, &mut app);

    let restore_res = restore_terminal();
    loop_result?;
    if let Err(err) = restore_res {
        return Err(format!("Failed to restore terminal: {err}"));
    }
    if let Some(err) = app.exit_error {
        return Err(err);
    }

    Ok(())
}

fn run_event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
) -> Result<(), String> {
    while !app.should_quit {
        app.on_tick();
        if app.should_quit {
            break;
        }

        terminal
            .draw(|frame| ui::render(frame, app))
            .map_err(|err| format!("Terminal draw error: {err}"))?;

        if event::poll(Duration::from_millis(50))
            .map_err(|err| format!("Event poll error: {err}"))?
        {
            if let Event::Key(key) =
                event::read().map_err(|err| format!("Event read error: {err}"))?
            {
                if key.kind == KeyEventKind::Press || key.kind == KeyEventKind::Repeat {
                    let page_size = terminal
                        .size()
                        .map(|rect| rect.height.saturating_sub(6) as usize)
                        .unwrap_or(10);
                    app.handle_key(key, page_size);
                }
            }
        }
    }

    Ok(())
}

fn restore_terminal() -> io::Result<()> {
    disable_raw_mode()?;
    execute!(io::stdout(), LeaveAlternateScreen)?;
    Ok(())
}

fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic_info| {
        let _ = restore_terminal();
        default_hook(panic_info);
    }));
}
