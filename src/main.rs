//! ccdeck — a keyboard-driven cockpit for Claude Code.
//!
//! ┌ spaces ─┬──── claude ────┬ info ┐
//! │         ├──── shell ─────┤      │
//! └─────────┴────────────────┴──────┘

mod app;
mod bridge;
mod history;
mod info;
mod keys;
mod leader;
mod pane;
mod state;
mod theme;
mod ui;

use std::{
    io::{self, Write},
    path::PathBuf,
    sync::{atomic::Ordering, mpsc},
    thread,
    time::{Duration, Instant},
};

use anyhow::Result;
use base64::Engine;
use ratatui::{
    backend::CrosstermBackend,
    crossterm::{
        event::{
            self, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
            EnableFocusChange, EnableMouseCapture, Event, KeyboardEnhancementFlags, MouseEventKind,
            PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
        },
        execute,
        terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
    },
    Terminal,
};

pub enum AppEvent {
    Input(Event),
    Wakeup,
    Title(u64, String),
    Bell(u64),
    Clipboard(String),
    Exited(u64),
    Git(PathBuf, info::GitInfo),
    Pr(PathBuf, String, Option<String>),
    McpHealth(PathBuf, Vec<info::McpStatus>),
}

const USAGE: &str = "\
ccdeck — keyboard-driven cockpit for Claude Code

usage: ccdeck [DIR...]       reopen the last spaces and sessions, plus spaces for DIRs
                            (first run: ~/.config/ccdeck/spaces, else the current directory)
       ccdeck keys           show the key events your terminal sends (check Cmd+K, Alt, ...)
       ccdeck hook           (internal) Claude Code hook handler
       ccdeck statusline     (internal) status line wrapper

Ctrl+Space ? inside the app lists all keys.";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("hook") => return bridge::run_hook(),
        Some("statusline") => return bridge::run_statusline(),
        Some("keys") => return key_test(),
        Some("-h" | "--help") => {
            println!("{USAGE}");
            return Ok(());
        }
        _ => {}
    }
    let dirs = app::cli_dirs(&args[1..])?;
    theme::load();
    leader::load();
    let prepared = bridge::prepare()?;
    run(dirs, prepared)
}

fn setup_terminal(mouse: bool) -> Result<bool> {
    terminal::enable_raw_mode()?;
    let mut out = io::stdout();
    execute!(out, EnterAlternateScreen, EnableBracketedPaste, EnableFocusChange)?;
    if mouse {
        // Wheel, clicks and drags come to ccdeck, which routes them to the pane under the pointer.
        execute!(out, EnableMouseCapture)?;
    }
    // Disambiguated keys (Shift+Enter, Ctrl+I vs Tab, Alt combos) when the terminal supports it.
    let enhanced = matches!(terminal::supports_keyboard_enhancement(), Ok(true));
    if enhanced {
        execute!(out, PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES))?;
    }
    Ok(enhanced)
}

fn restore_terminal(enhanced: bool) {
    let mut out = io::stdout();
    if enhanced {
        let _ = execute!(out, PopKeyboardEnhancementFlags);
    }
    let _ = execute!(out, DisableMouseCapture, DisableFocusChange, DisableBracketedPaste, LeaveAlternateScreen);
    let _ = terminal::disable_raw_mode();
}

/// Print what ccdeck receives for each key press and mouse action, to check terminal setup
/// (Cmd+K, Alt, mouse wheel through tmux/herdr, ...).
fn key_test() -> Result<()> {
    let enhanced = setup_terminal(true)?;
    let mut out = io::stdout();
    write!(
        out,
        "kitty keyboard protocol: {}\r\npress keys; Cmd+K should show `Char('k')` with SUPER. Scroll and click: \
         mouse events should show up too. Ctrl+C quits.\r\n\r\n",
        if enhanced { "on" } else { "OFF (terminal did not answer; Cmd keys cannot arrive)" }
    )?;
    out.flush()?;
    loop {
        let ev = event::read()?;
        if let Event::Mouse(m) = ev {
            if m.kind != MouseEventKind::Moved {
                write!(out, "mouse {:?} at {},{}  modifiers={:?}\r\n", m.kind, m.column, m.row, m.modifiers)?;
                out.flush()?;
            }
            continue;
        }
        if let Event::Key(k) = ev {
            if k.kind == event::KeyEventKind::Release {
                continue;
            }
            let ok = if k.modifiers.contains(event::KeyModifiers::SUPER) && k.code == event::KeyCode::Char('k') {
                "   <- Cmd+K OK, ccdeck will open the palette"
            } else {
                ""
            };
            write!(out, "{:?}  modifiers={:?}{ok}\r\n", k.code, k.modifiers)?;
            out.flush()?;
            if k.code == event::KeyCode::Char('c') && k.modifiers.contains(event::KeyModifiers::CONTROL) {
                break;
            }
        }
    }
    restore_terminal(enhanced);
    Ok(())
}

fn run(dirs: Vec<PathBuf>, prepared: bridge::Prepared) -> Result<()> {
    let enhanced = setup_terminal(true)?;
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal(enhanced);
        default_hook(info);
    }));

    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let (tx, rx) = mpsc::channel::<AppEvent>();

    let input_tx = tx.clone();
    thread::spawn(move || {
        while let Ok(ev) = event::read() {
            if input_tx.send(AppEvent::Input(ev)).is_err() {
                break;
            }
        }
    });

    let mut app = app::App::new(prepared, tx);
    app.cmd_k = enhanced;
    app.leader_warning = leader::current() == leader::DEFAULT && leader::macos_takes_ctrl_space();
    let start = app.restore(state::load(), dirs);
    // Lay out once so the first Claude starts at its real size, then open it.
    terminal.draw(|f| ui::draw(f, &mut app))?;
    app.start(start);
    app.tick();

    const FRAME: Duration = Duration::from_millis(8); // ~120 fps cap
    const TICK: Duration = Duration::from_millis(200);
    let mut dirty = true;
    let mut last_draw = Instant::now() - FRAME;
    let mut last_tick = Instant::now();

    let result = loop {
        let animate = app.any_working();
        let timeout = if dirty {
            FRAME.saturating_sub(last_draw.elapsed())
        } else if animate {
            Duration::from_millis(50)
        } else {
            TICK
        };
        match rx.recv_timeout(timeout) {
            Ok(ev) => {
                dirty |= handle(&mut app, ev);
                while let Ok(ev) = rx.try_recv() {
                    dirty |= handle(&mut app, ev);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break Ok(()),
        }
        if last_tick.elapsed() >= TICK {
            app.tick();
            last_tick = Instant::now();
            dirty = true;
        }
        if animate && last_draw.elapsed() >= Duration::from_millis(50) {
            dirty = true;
        }
        if app.quit {
            break Ok(());
        }
        if dirty && last_draw.elapsed() >= FRAME {
            if let Err(e) = terminal.draw(|f| ui::draw(f, &mut app)) {
                break Err(e.into());
            }
            last_draw = Instant::now();
            dirty = false;
        }
    };

    app.save_state();
    drop(app); // stops every child process
    restore_terminal(enhanced);
    result
}

/// Returns whether the screen may have changed.
fn handle(app: &mut app::App, ev: AppEvent) -> bool {
    match ev {
        AppEvent::Input(Event::Key(k)) => app.on_key(k),
        AppEvent::Input(Event::Paste(text)) => app.on_paste(text),
        AppEvent::Input(Event::Mouse(m)) => {
            let changed = app.on_mouse(m);
            // Pointer motion is frequent; redraw only when it did something.
            return changed || m.kind != MouseEventKind::Moved;
        }
        AppEvent::Input(_) => {}
        AppEvent::Wakeup => pane::WAKE_PENDING.store(false, Ordering::Release),
        AppEvent::Title(pane, t) => app.on_title(pane, t),
        AppEvent::Bell(pane) => app.on_bell(pane),
        AppEvent::Clipboard(text) => {
            // Forward OSC 52 copies (e.g. Claude Code's /copy) to the real terminal.
            let b64 = base64::engine::general_purpose::STANDARD.encode(text);
            let mut out = io::stdout();
            let _ = write!(out, "\x1b]52;c;{b64}\x07");
            let _ = out.flush();
        }
        AppEvent::Exited(pane) => app.on_exit(pane),
        AppEvent::Git(dir, info) => app.on_git(dir, info),
        AppEvent::Pr(dir, branch, pr) => app.on_pr(dir, branch, pr),
        AppEvent::McpHealth(dir, list) => app.on_mcp_health(dir, list),
    }
    true
}
