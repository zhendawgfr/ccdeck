//! Application state: spaces, sessions, focus, key handling, and syncing with Claude Code.

use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::mpsc::Sender,
    thread,
    time::{Duration, Instant, SystemTime},
};

use alacritty_terminal::term::TermMode;
use anyhow::Result;
use ratatui::{
    crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind},
    layout::{Position, Rect},
};
use serde_json::{json, Value};

use crate::{
    bridge, history,
    info::{self, GitInfo, McpEntry, McpStatus},
    keys,
    pane::{Pane, SpawnSpec},
    state, AppEvent,
};

pub struct Space {
    pub name: String,
    pub dir: PathBuf,
    pub last_session: Option<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    /// Restored from the last run; Claude starts (resumes) when the session is opened.
    Dormant,
    Starting,
    Idle,
    Working,
    Permission,
    Waiting,
    Done,
    Exited,
}

pub struct Session {
    pub id: u64,
    /// Unique across ccdeck instances; names the session's state files.
    pub key: String,
    pub space: usize,
    pub claude_sid: String,
    /// None while dormant.
    pub claude: Option<Pane>,
    pub shell: Option<Pane>,
    pub status: Status,
    pub tool: Option<String>,
    pub term_title: Option<String>,
    pub prompt_title: Option<String>,
    /// Name given with "rename"; wins over everything else.
    pub custom_title: Option<String>,
    pub cwd: PathBuf,
    /// Where Claude was started (its first SessionStart cwd): where `--resume` finds the transcript.
    pub launch_dir: Option<PathBuf>,
    pub worktree: Option<PathBuf>,
    pub follow_target: Option<PathBuf>,
    pub followed: Option<PathBuf>,
    pub attention: bool,
    pub notice: Option<String>,
    pub statusline: Option<Value>,
    events_offset: u64,
    status_mtime: Option<SystemTime>,
}

impl Session {
    /// Claude is not running: never started (dormant) or exited.
    pub fn stopped(&self) -> bool {
        self.claude.as_ref().is_none_or(|p| p.exited)
    }

    pub fn title(&self) -> String {
        self.custom_title
            .clone()
            .or_else(|| self.term_title.clone())
            .or_else(|| self.prompt_title.clone())
            .unwrap_or_else(|| format!("session {}", self.id))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Focus {
    Sidebar,
    Claude,
    Shell,
    Info,
}

pub enum Overlay {
    None,
    Help,
    Palette { query: String, cursor: usize },
    Rename { id: u64, input: String },
    /// Theme picker; moving the cursor previews, Esc restores `original`.
    Themes { cursor: usize, original: usize },
    Projects { query: String, cursor: usize, known: Vec<history::Project> },
    ConfirmClose(u64),
    ConfirmQuit,
    /// Waiting for the key to use as leader; `error` explains the last refused key.
    LeaderPick { error: Option<String> },
    Resume { space: usize, items: Vec<history::PastSession>, query: String, cursor: usize },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SidebarRow {
    Space(usize),
    Session(u64),
}

#[derive(Clone, Copy, Debug)]
pub enum Action {
    FocusLeft,
    FocusRight,
    FocusUp,
    FocusDown,
    NextSession,
    PrevSession,
    Space(usize),
    New,
    NewWorktree,
    Resume,
    Close,
    ToggleShell,
    ToggleInfo,
    ToggleSidebar,
    Zoom,
    ToggleFollow,
    McpHealth,
    GitRefresh,
    Help,
    Palette,
    Quit,
    Focus(Focus),
    Session(u64),
    Rename,
    OpenProject,
    Theme,
    ScrollMode,
    Diff,
    Leader,
}

/// One row of the "open project" picker.
pub struct ProjectRow {
    pub path: PathBuf,
    pub label: String,
    pub detail: String,
}

fn expand_tilde(s: &str) -> PathBuf {
    match s.strip_prefix('~') {
        Some(rest) => bridge::home().join(rest.trim_start_matches('/')),
        None => PathBuf::from(s),
    }
}

/// Line editing shared by the text prompts. Returns false for keys it doesn't handle.
fn edit_input(input: &mut String, key: &KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Backspace if alt || ctrl => delete_word(input),
        KeyCode::Backspace => {
            input.pop();
        }
        KeyCode::Char('u') if ctrl => input.clear(),
        KeyCode::Char('w') if ctrl => delete_word(input),
        KeyCode::Char(c) if !ctrl && !alt => input.push(c),
        _ => return false,
    }
    true
}

fn delete_word(input: &mut String) {
    let trimmed = input.trim_end_matches([' ', '/']).len();
    input.truncate(trimmed);
    let cut = input.rfind([' ', '/']).map(|i| i + 1).unwrap_or(0);
    input.truncate(cut);
}

/// One row of the command palette.
pub struct PaletteItem {
    pub label: String,
    pub detail: String,
    pub hint: String,
    pub action: Action,
}

/// Case-insensitive subsequence match. Higher is better; None when `needle` doesn't match.
fn fuzzy_score(hay: &str, needle: &str) -> Option<i32> {
    let hay: Vec<char> = hay.to_lowercase().chars().collect();
    let needle: Vec<char> = needle.to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    let Some(&first) = needle.first() else { return Some(0) };
    // Greedy from every occurrence of the first char; keep the best (strings are short).
    (0..hay.len())
        .filter(|&i| hay[i] == first)
        .filter_map(|start| {
            let mut score = 0;
            let mut pos = start;
            let mut prev: Option<usize> = None;
            for &nc in &needle {
                while pos < hay.len() && hay[pos] != nc {
                    pos += 1;
                }
                if pos == hay.len() {
                    return None;
                }
                score += 1;
                if prev.is_some_and(|p| p + 1 == pos) {
                    score += 5; // consecutive
                }
                if pos == 0 || !hay[pos - 1].is_alphanumeric() {
                    score += 3; // word start
                }
                prev = Some(pos);
                pos += 1;
            }
            Some(score)
        })
        .max()
}

/// Keys after the leader (Ctrl+Space).
fn leader_action(c: char) -> Option<Action> {
    Some(match c {
        'h' => Action::FocusLeft,
        'l' => Action::FocusRight,
        'k' => Action::FocusUp,
        'j' => Action::FocusDown,
        '.' | ']' | 'J' => Action::NextSession,
        ',' | '[' | 'K' => Action::PrevSession,
        '1'..='9' => Action::Space(c as usize - '1' as usize),
        'n' => Action::New,
        'w' => Action::NewWorktree,
        'r' => Action::Resume,
        'x' => Action::Close,
        's' => Action::ToggleShell,
        'i' => Action::ToggleInfo,
        'b' => Action::ToggleSidebar,
        'z' => Action::Zoom,
        'f' => Action::ToggleFollow,
        'm' => Action::McpHealth,
        'p' => Action::Palette,
        'e' => Action::Rename,
        'o' => Action::OpenProject,
        't' => Action::Theme,
        'u' | 'v' => Action::ScrollMode,
        'd' => Action::Diff,
        '?' | '/' => Action::Help,
        'q' => Action::Quit,
        _ => return None,
    })
}

/// Direct Alt bindings. Only keys Claude Code itself does not bind (it uses many meta+letter).
fn alt_action(c: char) -> Option<Action> {
    Some(match c {
        'H' => Action::FocusLeft,
        'L' => Action::FocusRight,
        'K' => Action::FocusUp,
        'J' => Action::FocusDown,
        '.' => Action::NextSession,
        ',' => Action::PrevSession,
        '1'..='9' => Action::Space(c as usize - '1' as usize),
        _ => return None,
    })
}

#[derive(Default, Clone, Copy)]
pub struct Rects {
    pub claude: (u16, u16),
    pub shell: (u16, u16),
}

/// Where things were drawn in the last frame, for mouse hit-testing. Panes are (frame, text area).
#[derive(Default, Clone, Copy)]
pub struct Regions {
    pub sidebar: Option<(Rect, Rect, usize)>, // frame, list area, first row shown
    pub claude: Option<(Rect, Rect)>,
    pub shell: Option<(Rect, Rect)>,
    pub info: Option<Rect>,
    /// Clickable "± diff" buttons (info panel, status bar).
    pub diff_buttons: [Option<Rect>; 2],
    /// Status bar: "☰ menu" (opens the palette) and the "leader key taken" warning.
    pub menu_button: Option<Rect>,
    pub leader_warning: Option<Rect>,
    pub popup: Option<Rect>,
    pub list: Option<(Rect, usize)>, // popup list area, first item shown
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Claude,
    Shell,
}

/// A mouse press in a pane owns the following drags and the release.
#[derive(Clone, Copy)]
struct Grab {
    target: Target,
    /// Forwarded to the app inside (it turned mouse reporting on); else ccdeck selects text.
    report: bool,
    button: u8,
    anchor: (u16, u16),
    clicks: u8,
}

/// Pane id of the diff view (no session has id 0).
const DIFF_PANE: u64 = 0;

/// The diff view: `hunk diff` (or `git diff | less`) over the Claude and shell panes.
pub struct DiffView {
    pub pane: Pane,
    pub dir: PathBuf,
    pub tool: &'static str,
}

/// What to show once the first frame has laid out the panes.
pub enum Start {
    Session(u64),
    Space(usize),
}

/// The best matches first, as indexes into `items` (ties keep their order).
pub fn resume_matches(items: &[history::PastSession], query: &str) -> Vec<usize> {
    let mut scored: Vec<(i32, usize)> =
        items.iter().enumerate().filter_map(|(i, p)| fuzzy_score(&p.title, query).map(|s| (s, i))).collect();
    if !query.trim().is_empty() {
        scored.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
    }
    scored.into_iter().map(|(_, i)| i).collect()
}

pub struct App {
    pub spaces: Vec<Space>,
    pub sessions: Vec<Session>,
    pub current: Option<u64>,
    pub current_space: usize,
    pub focus: Focus,
    pub show_sidebar: bool,
    pub show_info: bool,
    pub show_shell: bool,
    pub zoom: bool,
    pub follow: bool,
    /// The terminal reports Cmd+K (kitty keyboard protocol). Terminal.app, and most terminals
    /// behind tmux, never pass Cmd keys on: tips then point at Ctrl+Space p instead.
    pub cmd_k: bool,
    /// macOS keeps Ctrl+Space (the default leader) for switching input sources. Shown in the
    /// status bar until a leader press arrives, which proves the key works after all.
    pub leader_warning: bool,
    /// A leader press arrived in this run. Until then the palette lists "Leader key…" near the
    /// top: someone who opens it with the mouse may have no working leader.
    leader_used: bool,
    pub sidebar_cursor: usize,
    pub overlay: Overlay,
    pub leader: bool,
    pub scroll_mode: bool,
    pub diff: Option<DiffView>,
    pub flash: Option<(String, Instant)>,
    pub git: HashMap<PathBuf, GitInfo>,
    pub pr: HashMap<PathBuf, (String, Option<String>)>,
    pub mcp: HashMap<PathBuf, Vec<McpEntry>>,
    pub mcp_health: HashMap<PathBuf, Vec<McpStatus>>,
    pub mcp_checking: HashSet<PathBuf>,
    pub rects: Rects,
    pub regions: Regions,
    grab: Option<Grab>,
    last_click: Option<(Instant, u16, u16, u8)>,
    saved: String,
    pub frame: u64,
    pub quit: bool,
    git_inflight: HashSet<PathBuf>,
    git_last: HashMap<PathBuf, Instant>,
    pr_last: HashMap<PathBuf, Instant>,
    tx: Sender<AppEvent>,
    next_id: u64,
    settings: PathBuf,
    pub claude_bin: String,
    shell_bin: String,
    pub titles: HashMap<String, String>,
}

impl App {
    pub fn new(prepared: bridge::Prepared, tx: Sender<AppEvent>) -> App {
        App {
            spaces: Vec::new(),
            sessions: Vec::new(),
            current: None,
            current_space: 0,
            focus: Focus::Sidebar,
            show_sidebar: true,
            show_info: true,
            show_shell: true,
            zoom: false,
            follow: true,
            cmd_k: false,
            leader_warning: false,
            leader_used: false,
            sidebar_cursor: 0,
            overlay: Overlay::None,
            leader: false,
            scroll_mode: false,
            diff: None,
            flash: None,
            git: HashMap::new(),
            pr: HashMap::new(),
            mcp: HashMap::new(),
            mcp_health: HashMap::new(),
            mcp_checking: HashSet::new(),
            rects: Rects { claude: (100, 30), shell: (100, 10) },
            regions: Regions::default(),
            grab: None,
            last_click: None,
            saved: String::new(),
            frame: 0,
            quit: false,
            git_inflight: HashSet::new(),
            git_last: HashMap::new(),
            pr_last: HashMap::new(),
            tx,
            next_id: 1,
            settings: prepared.settings,
            claude_bin: prepared.claude_bin,
            shell_bin: std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into()),
            titles: bridge::load_titles(),
        }
    }

    // -----------------------------------------------------------------------------------------
    // Queries
    // -----------------------------------------------------------------------------------------

    pub fn session(&self, id: u64) -> Option<&Session> {
        self.sessions.iter().find(|s| s.id == id)
    }

    fn session_mut(&mut self, id: u64) -> Option<&mut Session> {
        self.sessions.iter_mut().find(|s| s.id == id)
    }

    /// The session shells follow Claude's directory (zsh and fish; see bridge::ShellKind).
    pub fn shell_follows(&self) -> bool {
        bridge::ShellKind::of(&self.shell_bin).follows()
    }

    pub fn current_session(&self) -> Option<&Session> {
        self.current.and_then(|id| self.session(id))
    }

    fn current_session_mut(&mut self) -> Option<&mut Session> {
        let id = self.current?;
        self.session_mut(id)
    }

    pub fn sessions_in(&self, space: usize) -> impl Iterator<Item = &Session> {
        self.sessions.iter().filter(move |s| s.space == space)
    }

    pub fn sidebar_rows(&self) -> Vec<SidebarRow> {
        let mut rows = Vec::new();
        for (i, _) in self.spaces.iter().enumerate() {
            rows.push(SidebarRow::Space(i));
            rows.extend(self.sessions_in(i).map(|s| SidebarRow::Session(s.id)));
        }
        rows
    }

    pub fn any_working(&self) -> bool {
        self.sessions.iter().any(|s| matches!(s.status, Status::Working | Status::Starting))
    }

    fn focused_pane(&self) -> Option<&Pane> {
        if let (Some(d), Focus::Claude | Focus::Shell) = (&self.diff, self.focus) {
            return Some(&d.pane);
        }
        let s = self.current_session()?;
        match self.focus {
            Focus::Claude => s.claude.as_ref(),
            Focus::Shell => s.shell.as_ref(),
            _ => None,
        }
    }


    pub fn sidebar_visible(&self) -> bool {
        self.show_sidebar && !self.zoom
    }

    pub fn info_visible(&self) -> bool {
        self.show_info && !self.zoom
    }

    fn flash(&mut self, msg: impl Into<String>) {
        self.flash = Some((msg.into(), Instant::now()));
    }

    // -----------------------------------------------------------------------------------------
    // Session lifecycle
    // -----------------------------------------------------------------------------------------

    fn new_session(&mut self, space: usize, worktree: bool, resume: Option<String>) {
        let (sid, flag) = match resume {
            Some(sid) => (sid, "--resume"),
            None => (uuid::Uuid::new_v4().to_string(), "--session-id"),
        };
        let dir = self.spaces[space].dir.clone();
        let id = self.push_session(space, sid.clone(), dir.clone());
        if !self.spawn_claude(id, &dir, vec![flag.into(), sid], worktree) {
            self.sessions.retain(|s| s.id != id);
            return;
        }
        self.select_session(id);
        self.set_focus(Focus::Claude);
    }

    /// Add a session without starting Claude (status Dormant).
    fn push_session(&mut self, space: usize, sid: String, cwd: PathBuf) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.sessions.push(Session {
            id,
            key: format!("{}-{}", std::process::id(), id),
            space,
            custom_title: self.titles.get(&sid).cloned(),
            claude_sid: sid,
            claude: None,
            shell: None,
            status: Status::Dormant,
            tool: None,
            term_title: None,
            prompt_title: None,
            cwd,
            launch_dir: None,
            worktree: None,
            follow_target: None,
            followed: None,
            attention: false,
            notice: None,
            statusline: None,
            events_offset: 0,
            status_mtime: None,
        });
        id
    }

    /// Start (or restart) the session's Claude in `dir`, plus its shell.
    fn spawn_claude(&mut self, id: u64, dir: &Path, mut args: Vec<String>, worktree: bool) -> bool {
        args.extend(["--settings".to_string(), self.settings.to_string_lossy().into_owned()]);
        if worktree {
            args.push("--worktree".to_string()); // last, so it takes no value
        }
        let (cols, rows) = self.rects.claude;
        let (bin, tx) = (self.claude_bin.clone(), self.tx.clone());
        let Some(s) = self.session_mut(id) else { return false };
        // Fresh hook/status files for the new process.
        bridge::remove_session_files(&s.key);
        s.events_offset = 0;
        s.status_mtime = None;
        let spawned = Pane::spawn(
            SpawnSpec {
                id: id << 1,
                program: &bin,
                args,
                cwd: dir,
                env: vec![(bridge::PANE_ENV.to_string(), s.key.clone())],
                cols,
                rows,
            },
            tx,
        );
        match spawned {
            Ok(p) => {
                s.claude = Some(p);
                s.status = Status::Starting;
                s.cwd = dir.to_path_buf();
                s.launch_dir = None; // set by SessionStart
                s.followed = None;
            }
            Err(e) => {
                self.flash(format!("failed to start claude: {e}"));
                return false;
            }
        }
        self.ensure_shell(id);
        true
    }

    /// Start a dormant or exited session again: resume its conversation when Claude saved one.
    fn wake(&mut self, id: u64) {
        let Some(s) = self.session(id) else { return };
        if !s.stopped() {
            return;
        }
        let sid = s.claude_sid.clone();
        let space_dir = self.spaces[s.space].dir.clone();
        let mut candidates: Vec<PathBuf> = s.launch_dir.iter().cloned().collect();
        candidates.push(space_dir.clone());
        let (dir, flag) = match history::resume_dir(&sid, &candidates) {
            Some(dir) => (dir, "--resume"),
            // Never got a prompt, so there is nothing to resume: start it under the same id.
            None => (candidates.into_iter().find(|d| d.is_dir()).unwrap_or(space_dir), "--session-id"),
        };
        self.spawn_claude(id, &dir, vec![flag.into(), sid], false);
    }

    fn ensure_shell(&mut self, id: u64) {
        let (cols, rows) = self.rects.shell;
        let shell_bin = self.shell_bin.clone();
        let tx = self.tx.clone();
        let Some(s) = self.session_mut(id) else { return };
        if s.shell.as_ref().is_some_and(|p| !p.exited) {
            return;
        }
        // A new shell starts where Claude currently works.
        let cwd = s.followed.clone().unwrap_or_else(|| s.cwd.clone());
        let _ = fs::write(bridge::cwd_path(&s.key), cwd.to_string_lossy().as_bytes());
        let spawned = Pane::spawn(
            SpawnSpec {
                id: (id << 1) | 1,
                program: &shell_bin,
                args: bridge::ShellKind::of(&shell_bin).args(),
                cwd: &cwd,
                env: bridge::shell_env(&s.key, &shell_bin),
                cols,
                rows,
            },
            tx,
        );
        if let Ok(p) = spawned {
            s.shell = Some(p);
        }
    }

    fn close_session(&mut self, id: u64) {
        let Some(idx) = self.sessions.iter().position(|s| s.id == id) else { return };
        let s = self.sessions.remove(idx);
        bridge::remove_session_files(&s.key);
        let space = s.space;
        drop(s); // kills claude + shell
        for sp in &mut self.spaces {
            if sp.last_session == Some(id) {
                sp.last_session = None;
            }
        }
        if self.current == Some(id) {
            let next = self.sessions_in(space).last().map(|s| s.id);
            self.current = None;
            if let Some(n) = next {
                self.select_session(n);
            } else {
                self.set_focus(Focus::Sidebar);
            }
        }
        self.clamp_cursor();
    }

    fn select_session(&mut self, id: u64) {
        let Some((space, status)) = self.session(id).map(|s| (s.space, s.status)) else { return };
        if status == Status::Dormant {
            self.wake(id);
        }
        if self.current != Some(id) {
            if let Some(p) = self.focused_pane() {
                p.focus_changed(false);
            }
        }
        self.current = Some(id);
        self.current_space = space;
        self.spaces[space].last_session = Some(id);
        if let Some(s) = self.session_mut(id) {
            s.attention = false;
            if s.status == Status::Done {
                s.status = Status::Idle;
            }
        }
        if let Some(pos) = self.sidebar_rows().iter().position(|r| *r == SidebarRow::Session(id)) {
            self.sidebar_cursor = pos;
        }
        self.ensure_mcp_config(space);
    }

    fn switch_space(&mut self, space: usize) {
        if space >= self.spaces.len() {
            return;
        }
        self.current_space = space;
        let target = self.spaces[space]
            .last_session
            .filter(|id| self.session(*id).is_some())
            .or_else(|| self.sessions_in(space).next().map(|s| s.id));
        match target {
            Some(id) => self.select_session(id),
            None => {
                self.current = None;
                if let Some(pos) = self.sidebar_rows().iter().position(|r| *r == SidebarRow::Space(space)) {
                    self.sidebar_cursor = pos;
                }
                self.set_focus(Focus::Sidebar);
                self.ensure_mcp_config(space);
            }
        }
    }

    fn cycle_session(&mut self, delta: isize) {
        let order: Vec<u64> = (0..self.spaces.len())
            .flat_map(|sp| self.sessions_in(sp).map(|s| s.id).collect::<Vec<_>>())
            .collect();
        if order.is_empty() {
            return;
        }
        let pos = self.current.and_then(|c| order.iter().position(|id| *id == c)).unwrap_or(0) as isize;
        let next = (pos + delta).rem_euclid(order.len() as isize) as usize;
        self.select_session(order[next]);
        if self.focus == Focus::Sidebar {
            self.set_focus(Focus::Claude);
        }
    }

    fn set_focus(&mut self, focus: Focus) {
        if focus == self.focus {
            return;
        }
        if let Some(p) = self.focused_pane() {
            p.focus_changed(false);
        }
        self.focus = focus;
        if focus == Focus::Shell {
            if let Some(id) = self.current {
                self.ensure_shell(id);
            }
        }
        if let Some(p) = self.focused_pane() {
            p.focus_changed(true);
        }
    }

    fn clamp_cursor(&mut self) {
        let n = self.sidebar_rows().len();
        self.sidebar_cursor = self.sidebar_cursor.min(n.saturating_sub(1));
    }

    fn cursor_space(&self) -> usize {
        match self.sidebar_rows().get(self.sidebar_cursor) {
            Some(SidebarRow::Space(i)) => *i,
            Some(SidebarRow::Session(id)) => self.session(*id).map(|s| s.space).unwrap_or(0),
            None => self.current_space,
        }
    }

    // -----------------------------------------------------------------------------------------
    // Input
    // -----------------------------------------------------------------------------------------

    pub fn on_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        // Cmd+K (reported as SUPER by terminals speaking the kitty keyboard protocol).
        if key.modifiers.contains(KeyModifiers::SUPER) && matches!(key.code, KeyCode::Char('k' | 'K')) {
            self.leader = false;
            self.overlay = match self.overlay {
                Overlay::Palette { .. } => Overlay::None,
                _ => Overlay::Palette { query: String::new(), cursor: 0 },
            };
            return;
        }
        if !matches!(self.overlay, Overlay::None) {
            self.overlay_key(key);
            return;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);

        let is_leader = crate::leader::current().matches(&key);
        if self.scroll_mode && !self.leader && !is_leader && self.scroll_mode_key(key) {
            return;
        }
        if self.leader {
            self.leader = false;
            if is_leader {
                // Leader twice sends the key itself to the pane.
                if let Some(p) = self.focused_pane() {
                    if let Some(bytes) = keys::encode(&key, p.mode().contains(TermMode::APP_CURSOR)) {
                        p.write(bytes);
                    }
                }
                return;
            }
            match key.code {
                KeyCode::Char(c) => match leader_action(c) {
                    Some(a) => self.run(a),
                    None => self.flash(format!("no binding: {c}")),
                },
                KeyCode::Left => self.run(Action::FocusLeft),
                KeyCode::Right => self.run(Action::FocusRight),
                KeyCode::Up => self.run(Action::FocusUp),
                KeyCode::Down => self.run(Action::FocusDown),
                _ => {}
            }
            return;
        }
        if is_leader {
            self.leader = true;
            self.leader_warning = false;
            self.leader_used = true;
            return;
        }
        if alt && !ctrl {
            if let KeyCode::Char(c) = key.code {
                let c = if shift { c.to_ascii_uppercase() } else { c };
                if let Some(a) = alt_action(c) {
                    self.run(a);
                    return;
                }
            }
        }
        if (alt || shift) && matches!(key.code, KeyCode::PageUp | KeyCode::PageDown) {
            return self.scroll_by(key.code == KeyCode::PageUp, None);
        }

        match self.focus {
            Focus::Sidebar => self.sidebar_key(key),
            Focus::Info => self.info_key(key),
            Focus::Claude if self.current_session().is_some_and(Session::stopped) => {
                if key.code == KeyCode::Enter {
                    if let Some(id) = self.current {
                        self.wake(id);
                    }
                }
            }
            Focus::Claude | Focus::Shell => {
                if let Some(p) = self.focused_pane() {
                    let app_cursor = p.mode().contains(TermMode::APP_CURSOR);
                    if let Some(bytes) = keys::encode(&key, app_cursor) {
                        p.clear_selection();
                        p.scroll_to_bottom();
                        p.write(bytes);
                    }
                }
            }
        }
    }

    pub fn on_paste(&mut self, text: String) {
        if let Some(p) = self.focused_pane() {
            p.scroll_to_bottom();
            p.paste(&text);
        }
    }

    /// The pane keyboard scrolling acts on: the focused one, else Claude's.
    fn scroll_pane(&self) -> Option<&Pane> {
        self.focused_pane().or_else(|| self.current_session()?.claude.as_ref())
    }

    /// Scroll `lines` up or down (None: half a page). Full-screen apps (Claude Code) keep their
    /// own history, so they get mouse-wheel notches (or PgUp/PgDn) instead of ccdeck's scrollback.
    fn scroll_by(&mut self, up: bool, lines: Option<u16>) {
        let Some(p) = self.scroll_pane() else { return };
        let n = lines.unwrap_or(p.rows / 2).max(1);
        let mode = p.mode();
        if !mode.contains(TermMode::ALT_SCREEN) {
            p.scroll(if up { n as i32 } else { -(n as i32) });
        } else if mode.intersects(TermMode::MOUSE_MODE) {
            let wheel = if up { keys::WHEEL_UP } else { keys::WHEEL_DOWN };
            let sgr = mode.contains(TermMode::SGR_MOUSE);
            let (col, row) = (p.cols / 2, p.rows / 2);
            for _ in 0..n {
                if let Some(b) = keys::mouse_report(sgr, wheel, true, col, row, KeyModifiers::NONE) {
                    p.write(b);
                }
            }
        } else if lines.is_none() {
            p.write(if up { b"\x1b[5~".to_vec() } else { b"\x1b[6~".to_vec() });
        } else {
            p.write((if up { "\x1b[A" } else { "\x1b[B" }).repeat(n as usize).into_bytes());
        }
    }

    /// Scroll mode (Ctrl+Space u): j/k and arrows by line, u/d and PgUp/PgDn by half a page,
    /// Esc/q/Enter leaves. Any other key leaves and goes to the pane as usual.
    fn scroll_mode_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Char('k') | KeyCode::Up => self.scroll_by(true, Some(1)),
            KeyCode::Char('j') | KeyCode::Down => self.scroll_by(false, Some(1)),
            KeyCode::Char('K') => self.scroll_by(true, Some(5)),
            KeyCode::Char('J') => self.scroll_by(false, Some(5)),
            KeyCode::Char('u' | 'b') | KeyCode::PageUp => self.scroll_by(true, None),
            KeyCode::Char('d' | 'f' | ' ') | KeyCode::PageDown => self.scroll_by(false, None),
            KeyCode::Esc | KeyCode::Char('q' | 'i') | KeyCode::Enter => {
                self.scroll_mode = false;
                if let Some(p) = self.scroll_pane() {
                    p.scroll_to_bottom();
                }
            }
            _ => {
                self.scroll_mode = false;
                return false;
            }
        }
        true
    }

    fn run(&mut self, action: Action) {
        let has_session = self.current.is_some();
        match action {
            Action::FocusLeft => match self.focus {
                Focus::Info if has_session => self.set_focus(Focus::Claude),
                Focus::Claude | Focus::Shell if self.sidebar_visible() => self.set_focus(Focus::Sidebar),
                Focus::Info if self.sidebar_visible() => self.set_focus(Focus::Sidebar),
                _ => {}
            },
            Action::FocusRight => match self.focus {
                Focus::Sidebar if has_session => self.set_focus(Focus::Claude),
                Focus::Sidebar | Focus::Claude | Focus::Shell if self.info_visible() => {
                    self.set_focus(Focus::Info)
                }
                _ => {}
            },
            Action::FocusDown => {
                if self.focus == Focus::Claude && self.show_shell {
                    self.set_focus(Focus::Shell)
                }
            }
            Action::FocusUp => {
                if self.focus == Focus::Shell {
                    self.set_focus(Focus::Claude)
                }
            }
            Action::NextSession => self.cycle_session(1),
            Action::PrevSession => self.cycle_session(-1),
            Action::Space(i) => self.switch_space(i),
            Action::New => {
                let sp = if self.focus == Focus::Sidebar { self.cursor_space() } else { self.current_space };
                self.new_session(sp, false, None)
            }
            Action::NewWorktree => {
                let sp = if self.focus == Focus::Sidebar { self.cursor_space() } else { self.current_space };
                self.new_session(sp, true, None)
            }
            Action::Resume => {
                let sp = if self.focus == Focus::Sidebar { self.cursor_space() } else { self.current_space };
                let live: HashSet<&str> = self.sessions.iter().map(|s| s.claude_sid.as_str()).collect();
                let items: Vec<_> = history::list(&self.spaces[sp].dir, 60)
                    .into_iter()
                    .filter(|p| !live.contains(p.sid.as_str()))
                    .map(|mut p| {
                        if let Some(t) = self.titles.get(&p.sid) {
                            p.title = t.clone();
                        }
                        p
                    })
                    .collect();
                if items.is_empty() {
                    self.flash(format!("no past sessions for {}", self.spaces[sp].name));
                } else {
                    self.overlay = Overlay::Resume { space: sp, items, query: String::new(), cursor: 0 };
                }
            }
            Action::Close => {
                let target = match (self.focus, self.sidebar_rows().get(self.sidebar_cursor)) {
                    (Focus::Sidebar, Some(SidebarRow::Session(id))) => Some(*id),
                    (Focus::Sidebar, Some(SidebarRow::Space(i))) => {
                        let i = *i;
                        if self.sessions_in(i).next().is_some() {
                            self.flash("close the space's sessions first");
                        } else if self.spaces.len() == 1 {
                            self.flash("the last space stays");
                        } else {
                            self.remove_space(i);
                        }
                        return;
                    }
                    _ => self.current,
                };
                if let Some(id) = target {
                    self.overlay = Overlay::ConfirmClose(id);
                }
            }
            Action::ToggleShell => {
                self.show_shell = !self.show_shell;
                if !self.show_shell && self.focus == Focus::Shell {
                    self.set_focus(Focus::Claude);
                }
            }
            Action::ToggleInfo => {
                self.show_info = !self.show_info;
                if !self.info_visible() && self.focus == Focus::Info {
                    self.set_focus(Focus::Claude);
                }
            }
            Action::ToggleSidebar => {
                self.show_sidebar = !self.show_sidebar;
                if !self.sidebar_visible() && self.focus == Focus::Sidebar && has_session {
                    self.set_focus(Focus::Claude);
                }
            }
            Action::Zoom => {
                self.zoom = !self.zoom;
                if self.zoom && matches!(self.focus, Focus::Sidebar | Focus::Info) && has_session {
                    self.set_focus(Focus::Claude);
                }
            }
            Action::ToggleFollow => {
                self.follow = !self.follow;
                if self.follow {
                    for s in &mut self.sessions {
                        s.followed = None; // re-sync on next tick
                    }
                }
                self.flash(if self.follow { "follow: on" } else { "follow: off" });
            }
            Action::McpHealth => self.check_mcp_health(),
            Action::GitRefresh => self.git_last.clear(),
            Action::Help => self.overlay = Overlay::Help,
            Action::Palette => self.overlay = Overlay::Palette { query: String::new(), cursor: 0 },
            Action::Focus(f) => {
                let ok = match f {
                    Focus::Sidebar => self.sidebar_visible(),
                    Focus::Info => self.info_visible(),
                    Focus::Claude => has_session,
                    Focus::Shell => has_session && self.show_shell,
                };
                if ok {
                    self.set_focus(f);
                }
            }
            Action::Session(id) => {
                self.select_session(id);
                self.set_focus(Focus::Claude);
            }
            Action::Rename => {
                let target = match (self.focus, self.sidebar_rows().get(self.sidebar_cursor)) {
                    (Focus::Sidebar, Some(SidebarRow::Session(id))) => Some(*id),
                    _ => self.current,
                };
                if let Some(id) = target {
                    let input = self.session(id).and_then(|s| s.custom_title.clone()).unwrap_or_default();
                    self.overlay = Overlay::Rename { id, input };
                }
            }
            Action::Theme => {
                let i = crate::theme::index();
                self.overlay = Overlay::Themes { cursor: i, original: i };
            }
            Action::OpenProject => {
                self.overlay = Overlay::Projects { query: String::new(), cursor: 0, known: history::known_projects() };
            }
            Action::Diff => self.toggle_diff(),
            Action::Leader => self.overlay = Overlay::LeaderPick { error: None },
            Action::ScrollMode => {
                if self.scroll_pane().is_some() {
                    self.scroll_mode = true;
                }
            }
            Action::Quit => {
                if self.sessions.is_empty() {
                    self.quit = true;
                } else {
                    self.overlay = Overlay::ConfirmQuit;
                }
            }
        }
    }

    fn sidebar_key(&mut self, key: KeyEvent) {
        let rows = self.sidebar_rows();
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => {
                self.sidebar_cursor = (self.sidebar_cursor + 1).min(rows.len().saturating_sub(1))
            }
            KeyCode::Char('k') | KeyCode::Up => self.sidebar_cursor = self.sidebar_cursor.saturating_sub(1),
            KeyCode::Char('g') => self.sidebar_cursor = 0,
            KeyCode::Char('G') => self.sidebar_cursor = rows.len().saturating_sub(1),
            KeyCode::Enter | KeyCode::Char('l') | KeyCode::Right => match rows.get(self.sidebar_cursor) {
                Some(SidebarRow::Session(id)) => {
                    let id = *id;
                    self.select_session(id);
                    self.set_focus(Focus::Claude);
                }
                Some(SidebarRow::Space(i)) => {
                    let i = *i;
                    if self.sessions_in(i).next().is_some() {
                        self.switch_space(i);
                        self.set_focus(Focus::Claude);
                    } else {
                        self.new_session(i, false, None);
                    }
                }
                None => {}
            },
            KeyCode::Char(c @ '1'..='9') => self.switch_space(c as usize - '1' as usize),
            KeyCode::Char('n') => self.run(Action::New),
            KeyCode::Char('w') => self.run(Action::NewWorktree),
            KeyCode::Char('r') => self.run(Action::Resume),
            KeyCode::Char('x') | KeyCode::Char('d') => self.run(Action::Close),
            KeyCode::Char('e') => self.run(Action::Rename),
            KeyCode::Char('o') => self.run(Action::OpenProject),
            KeyCode::Char('?') => self.run(Action::Help),
            KeyCode::Char('q') => self.run(Action::Quit),
            KeyCode::Esc if self.current.is_some() => self.set_focus(Focus::Claude),
            _ => {}
        }
    }

    fn info_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('m') => self.check_mcp_health(),
            KeyCode::Char('g') => self.git_last.clear(),
            KeyCode::Char('d') => self.toggle_diff(),
            KeyCode::Esc | KeyCode::Char('h') if self.current.is_some() => self.set_focus(Focus::Claude),
            _ => {}
        }
    }

    fn overlay_key(&mut self, key: KeyEvent) {
        let overlay = std::mem::replace(&mut self.overlay, Overlay::None);
        match overlay {
            Overlay::Help => {} // any key closes
            Overlay::Themes { mut cursor, original } => {
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                let n = crate::theme::THEMES.len();
                match key.code {
                    KeyCode::Esc | KeyCode::Char('q') => {
                        crate::theme::set(original);
                        return;
                    }
                    KeyCode::Enter => {
                        crate::theme::set(cursor);
                        crate::theme::save();
                        self.flash(format!("theme: {}", crate::theme::current().name));
                        return;
                    }
                    KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => cursor = (cursor + 1) % n,
                    KeyCode::Char('n') if ctrl => cursor = (cursor + 1) % n,
                    KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => cursor = (cursor + n - 1) % n,
                    KeyCode::Char('p') if ctrl => cursor = (cursor + n - 1) % n,
                    _ => {}
                }
                crate::theme::set(cursor); // live preview
                self.overlay = Overlay::Themes { cursor, original };
            }
            Overlay::Rename { id, mut input } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => self.rename_session(id, input.trim()),
                _ => {
                    edit_input(&mut input, &key);
                    self.overlay = Overlay::Rename { id, input };
                }
            },
            Overlay::Projects { mut query, mut cursor, known } => {
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                match key.code {
                    KeyCode::Esc => return,
                    KeyCode::Enter => {
                        let rows = self.project_rows(&query, &known);
                        match rows.get(cursor) {
                            Some(row) => {
                                let path = row.path.clone();
                                self.open_project(path);
                            }
                            None => self.flash("no such directory"),
                        }
                        return;
                    }
                    KeyCode::Tab => {
                        // Complete into the selected directory and keep browsing from there.
                        if let Some(row) = self.project_rows(&query, &known).get(cursor) {
                            query = format!("{}/", crate::ui::short_path_str(&row.path));
                            cursor = 0;
                        }
                    }
                    KeyCode::Down => cursor += 1,
                    KeyCode::Char('n' | 'j') if ctrl => cursor += 1,
                    KeyCode::Up | KeyCode::BackTab => cursor = cursor.saturating_sub(1),
                    KeyCode::Char('p' | 'k') if ctrl => cursor = cursor.saturating_sub(1),
                    _ => {
                        if edit_input(&mut query, &key) {
                            cursor = 0;
                        }
                    }
                }
                let n = self.project_rows(&query, &known).len();
                cursor = cursor.min(n.saturating_sub(1));
                self.overlay = Overlay::Projects { query, cursor, known };
            }
            Overlay::Palette { mut query, mut cursor } => {
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                match key.code {
                    KeyCode::Esc => return,
                    KeyCode::Enter => {
                        if let Some(item) = self.palette_matches(&query).into_iter().nth(cursor) {
                            self.run(item.action);
                        }
                        return;
                    }
                    KeyCode::Down | KeyCode::Tab => cursor += 1,
                    KeyCode::Char('n' | 'j') if ctrl => cursor += 1,
                    KeyCode::Up | KeyCode::BackTab => cursor = cursor.saturating_sub(1),
                    KeyCode::Char('p' | 'k') if ctrl => cursor = cursor.saturating_sub(1),
                    KeyCode::Char('u') if ctrl => {
                        query.clear();
                        cursor = 0;
                    }
                    KeyCode::Backspace => {
                        query.pop();
                        cursor = 0;
                    }
                    KeyCode::Char(c) if !ctrl => {
                        query.push(c);
                        cursor = 0;
                    }
                    _ => {}
                }
                let n = self.palette_matches(&query).len();
                cursor = cursor.min(n.saturating_sub(1));
                self.overlay = Overlay::Palette { query, cursor };
            }
            Overlay::ConfirmClose(id) => {
                if matches!(key.code, KeyCode::Char('y') | KeyCode::Enter) {
                    self.close_session(id);
                }
            }
            Overlay::ConfirmQuit => {
                if matches!(key.code, KeyCode::Char('y') | KeyCode::Enter) {
                    self.quit = true;
                }
            }
            Overlay::LeaderPick { .. } => {
                let picked = match key.code {
                    KeyCode::Esc => return,
                    KeyCode::Backspace if key.modifiers.is_empty() => Ok(crate::leader::DEFAULT),
                    _ => crate::leader::Leader::from_key(&key),
                };
                match picked {
                    Ok(l) => {
                        crate::leader::set(l);
                        self.leader_warning = false;
                        match crate::leader::save() {
                            Ok(()) => self.flash(format!("leader: {}", l.label())),
                            Err(e) => self.flash(format!("leader: {} (not saved: {e})", l.label())),
                        }
                    }
                    Err(e) => self.overlay = Overlay::LeaderPick { error: Some(e) },
                }
            }
            Overlay::Resume { space, items, mut query, mut cursor } => {
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                match key.code {
                    KeyCode::Esc => return,
                    KeyCode::Enter => {
                        let pick = resume_matches(&items, &query).get(cursor).map(|&i| &items[i]);
                        if let Some(p) = pick {
                            let (sid, title) = (p.sid.clone(), p.title.clone());
                            self.new_session(space, false, Some(sid));
                            if let Some(s) = self.current_session_mut() {
                                s.prompt_title = Some(title);
                            }
                        }
                        return;
                    }
                    KeyCode::Down | KeyCode::Tab => cursor += 1,
                    KeyCode::Char('n' | 'j') if ctrl => cursor += 1,
                    KeyCode::Up | KeyCode::BackTab => cursor = cursor.saturating_sub(1),
                    KeyCode::Char('p' | 'k') if ctrl => cursor = cursor.saturating_sub(1),
                    KeyCode::PageDown => cursor += 10,
                    KeyCode::PageUp => cursor = cursor.saturating_sub(10),
                    _ => {
                        if edit_input(&mut query, &key) {
                            cursor = 0;
                        }
                    }
                }
                let n = resume_matches(&items, &query).len();
                cursor = cursor.min(n.saturating_sub(1));
                self.overlay = Overlay::Resume { space, items, query, cursor };
            }
            Overlay::None => {}
        }
    }

    // -----------------------------------------------------------------------------------------
    // Mouse
    // -----------------------------------------------------------------------------------------

    /// Returns whether anything changed (plain pointer motion usually changes nothing).
    pub fn on_mouse(&mut self, m: MouseEvent) -> bool {
        if !matches!(self.overlay, Overlay::None) {
            return self.overlay_mouse(m);
        }
        if let (Some(g), MouseEventKind::Drag(_) | MouseEventKind::Up(_)) = (self.grab, m.kind) {
            return self.pane_mouse(g.target, m);
        }
        let pos = Position::new(m.column, m.row);
        let r = self.regions;
        if m.kind == MouseEventKind::Down(MouseButton::Left) {
            if r.diff_buttons.iter().flatten().any(|b| b.contains(pos)) {
                self.toggle_diff();
                return true;
            }
            if r.menu_button.is_some_and(|b| b.contains(pos)) {
                self.run(Action::Palette);
                return true;
            }
            if r.leader_warning.is_some_and(|b| b.contains(pos)) {
                self.run(Action::Leader);
                return true;
            }
        }
        if r.claude.is_some_and(|(f, _)| f.contains(pos)) {
            self.pane_mouse(Target::Claude, m)
        } else if r.shell.is_some_and(|(f, _)| f.contains(pos)) {
            self.pane_mouse(Target::Shell, m)
        } else if r.sidebar.is_some_and(|(f, _, _)| f.contains(pos)) {
            self.sidebar_mouse(m)
        } else if r.info.is_some_and(|f| f.contains(pos)) && m.kind == MouseEventKind::Down(MouseButton::Left) {
            self.set_focus(Focus::Info);
            true
        } else {
            false
        }
    }

    fn pane_mouse(&mut self, target: Target, m: MouseEvent) -> bool {
        use MouseEventKind as K;
        let area = match target {
            Target::Claude => self.regions.claude,
            Target::Shell => self.regions.shell,
        };
        let Some((_, inner)) = area else { return false };
        if inner.is_empty() {
            return false;
        }
        // Pane-relative cell, clamped so drags past the edge stay inside.
        let col = m.column.clamp(inner.x, inner.right() - 1) - inner.x;
        let row = m.row.clamp(inner.y, inner.bottom() - 1) - inner.y;
        if let K::Down(_) = m.kind {
            let focus = if target == Target::Claude { Focus::Claude } else { Focus::Shell };
            self.set_focus(focus);
        }
        // Borrow the pane through the `sessions` field so the other fields stay writable.
        let current = self.current;
        let session = current.and_then(|id| self.sessions.iter().find(|s| s.id == id));
        let pane = match &self.diff {
            Some(d) => Some(&d.pane), // the diff view covers both panes
            None => session.and_then(|s| match target {
                Target::Claude => s.claude.as_ref(),
                Target::Shell => s.shell.as_ref(),
            }),
        };
        let Some(p) = pane else { return matches!(m.kind, K::Down(_)) };
        let mode = p.mode();
        let reporting = mode.intersects(TermMode::MOUSE_MODE);
        let sgr = mode.contains(TermMode::SGR_MOUSE);
        let report = |button: u8, pressed: bool| {
            if let Some(b) = keys::mouse_report(sgr, button, pressed, col, row, m.modifiers) {
                p.write(b);
            }
        };
        let button_code = |b: MouseButton| match b {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
        };
        match m.kind {
            K::ScrollUp | K::ScrollDown => {
                let up = m.kind == K::ScrollUp;
                if reporting {
                    report(if up { keys::WHEEL_UP } else { keys::WHEEL_DOWN }, true);
                } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
                    let app_cursor = mode.contains(TermMode::APP_CURSOR);
                    let arrow = match (up, app_cursor) {
                        (true, true) => b"\x1bOA",
                        (true, false) => b"\x1b[A",
                        (false, true) => b"\x1bOB",
                        (false, false) => b"\x1b[B",
                    };
                    p.write(arrow.repeat(3));
                } else {
                    p.scroll(if up { 3 } else { -3 });
                }
                true
            }
            K::ScrollLeft | K::ScrollRight if reporting => {
                report(if m.kind == K::ScrollLeft { keys::WHEEL_LEFT } else { keys::WHEEL_RIGHT }, true);
                false
            }
            K::Down(b) => {
                // Count multi-clicks: double selects a word, triple a line.
                let now = Instant::now();
                let clicks = match self.last_click {
                    Some((t, c, r, n)) if (c, r) == (col, row) && now.duration_since(t) < Duration::from_millis(400) => {
                        n % 3 + 1
                    }
                    _ => 1,
                };
                self.last_click = Some((now, col, row, clicks));
                let report_it = reporting;
                if report_it {
                    report(button_code(b), true);
                } else {
                    p.clear_selection();
                    if b == MouseButton::Left && clicks > 1 {
                        p.select((col, row), (col, row), clicks);
                    }
                }
                self.grab = Some(Grab { target, report: report_it, button: button_code(b), anchor: (col, row), clicks });
                true
            }
            K::Drag(_) => {
                let Some(g) = self.grab else { return false };
                if g.report {
                    if mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) {
                        report(g.button + keys::MOTION, true);
                    }
                    return false;
                }
                if g.button == keys::BTN_LEFT {
                    p.select(g.anchor, (col, row), g.clicks);
                    return true;
                }
                false
            }
            K::Up(_) => {
                let Some(g) = self.grab.take() else { return false };
                if g.report {
                    report(g.button, false);
                    return false;
                }
                // Copy the selection to the system clipboard (OSC 52 through the outer terminal).
                if let Some(text) = p.selection_text() {
                    let n = text.chars().count();
                    let _ = self.tx.send(AppEvent::Clipboard(text));
                    self.flash = Some((format!("copied {n} characters"), Instant::now()));
                }
                true
            }
            K::Moved => {
                if mode.contains(TermMode::MOUSE_MOTION) {
                    report(keys::BTN_NONE + keys::MOTION, true);
                }
                false
            }
            _ => false,
        }
    }

    fn sidebar_mouse(&mut self, m: MouseEvent) -> bool {
        let Some((_, list, start)) = self.regions.sidebar else { return false };
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let idx = start + m.row.saturating_sub(list.y) as usize;
                match (m.row >= list.y).then(|| self.sidebar_rows().get(idx).copied()).flatten() {
                    Some(SidebarRow::Session(id)) => {
                        self.select_session(id);
                        self.set_focus(Focus::Claude);
                    }
                    Some(SidebarRow::Space(i)) => {
                        self.switch_space(i);
                        self.sidebar_cursor = idx;
                        self.set_focus(Focus::Sidebar);
                    }
                    None => self.set_focus(Focus::Sidebar),
                }
                true
            }
            MouseEventKind::ScrollDown => {
                let n = self.sidebar_rows().len();
                self.sidebar_cursor = (self.sidebar_cursor + 1).min(n.saturating_sub(1));
                true
            }
            MouseEventKind::ScrollUp => {
                self.sidebar_cursor = self.sidebar_cursor.saturating_sub(1);
                true
            }
            _ => false,
        }
    }

    /// Lists in popups: hover highlights, click picks, wheel moves. A click outside closes.
    fn overlay_mouse(&mut self, m: MouseEvent) -> bool {
        let pos = Position::new(m.column, m.row);
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let in_list = self
            .regions
            .list
            .filter(|(r, _)| r.contains(pos))
            .map(|(r, start)| start + (m.row - r.y) as usize);
        let is_list = matches!(
            self.overlay,
            Overlay::Palette { .. } | Overlay::Projects { .. } | Overlay::Themes { .. } | Overlay::Resume { .. }
        );
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(i) = in_list {
                    if self.set_overlay_cursor(i).is_some() {
                        self.overlay_key(key(KeyCode::Enter));
                    }
                } else if self.regions.popup.is_none_or(|r| !r.contains(pos)) {
                    self.overlay_key(key(KeyCode::Esc));
                }
                true
            }
            MouseEventKind::Moved => in_list.and_then(|i| self.set_overlay_cursor(i)).unwrap_or(false),
            MouseEventKind::ScrollDown if is_list => {
                self.overlay_key(key(KeyCode::Down));
                true
            }
            MouseEventKind::ScrollUp if is_list => {
                self.overlay_key(key(KeyCode::Up));
                true
            }
            _ => false,
        }
    }

    /// Point a popup list at row `i`: None when there is no such row, else whether it moved.
    fn set_overlay_cursor(&mut self, i: usize) -> Option<bool> {
        let n = match &self.overlay {
            Overlay::Palette { query, .. } => self.palette_matches(query).len(),
            Overlay::Projects { query, known, .. } => self.project_rows(query, known).len(),
            Overlay::Themes { .. } => crate::theme::THEMES.len(),
            Overlay::Resume { items, query, .. } => resume_matches(items, query).len(),
            _ => 0,
        };
        if i >= n {
            return None;
        }
        let cursor = match &mut self.overlay {
            Overlay::Palette { cursor, .. }
            | Overlay::Projects { cursor, .. }
            | Overlay::Themes { cursor, .. }
            | Overlay::Resume { cursor, .. } => cursor,
            _ => return None,
        };
        if *cursor == i {
            return Some(false);
        }
        *cursor = i;
        if matches!(self.overlay, Overlay::Themes { .. }) {
            crate::theme::set(i); // live preview, as with the arrow keys
        }
        Some(true)
    }

    // -----------------------------------------------------------------------------------------
    // Rename, projects, spaces
    // -----------------------------------------------------------------------------------------

    fn rename_session(&mut self, id: u64, name: &str) {
        let Some(s) = self.session_mut(id) else { return };
        let sid = s.claude_sid.clone();
        if name.is_empty() {
            s.custom_title = None;
            self.titles.remove(&sid);
        } else {
            s.custom_title = Some(name.to_string());
            self.titles.insert(sid, name.to_string());
        }
        bridge::save_titles(&self.titles);
    }

    /// Rows for the project picker. A query starting with `/`, `~` or `.` browses the
    /// filesystem; anything else fuzzy-filters the projects Claude Code knows about.
    pub fn project_rows(&self, query: &str, known: &[history::Project]) -> Vec<ProjectRow> {
        let space_of = |p: &Path| self.spaces.iter().position(|s| s.dir == p);
        let detail_for = |p: &Path, last: Option<SystemTime>| match space_of(p) {
            Some(i) => format!("space {}", i + 1),
            None => last.map(history::ago).unwrap_or_default(),
        };
        if query.starts_with(['/', '~', '.']) {
            let base = if query.starts_with('.') {
                self.spaces[self.current_space].dir.join(query)
            } else {
                expand_tilde(query)
            };
            let (parent, prefix) = if query.ends_with('/') {
                (base.clone(), String::new())
            } else {
                let parent = base.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("/"));
                let prefix = base.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                (parent, prefix)
            };
            let mut rows = Vec::new();
            if base.is_dir() {
                let path = base.canonicalize().unwrap_or(base.clone());
                rows.push(ProjectRow {
                    label: crate::ui::short_path_str(&path),
                    detail: space_of(&path).map(|i| format!("space {}", i + 1)).unwrap_or_else(|| "open here".into()),
                    path,
                });
            }
            let mut dirs: Vec<PathBuf> = fs::read_dir(&parent)
                .map(|rd| {
                    rd.flatten()
                        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                        .map(|e| e.path())
                        .filter(|p| {
                            let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                            name.starts_with(&prefix) && (!name.starts_with('.') || prefix.starts_with('.'))
                        })
                        .collect()
                })
                .unwrap_or_default();
            dirs.sort();
            for path in dirs.into_iter().take(200) {
                if rows.iter().any(|r| r.path == path) {
                    continue;
                }
                rows.push(ProjectRow { label: crate::ui::short_path_str(&path), detail: detail_for(&path, None), path });
            }
            return rows;
        }
        let mut scored: Vec<(i32, ProjectRow)> = known
            .iter()
            .filter_map(|p| {
                let label = crate::ui::short_path_str(&p.path);
                fuzzy_score(&label, query).map(|score| {
                    (score, ProjectRow { detail: detail_for(&p.path, p.last), label, path: p.path.clone() })
                })
            })
            .collect();
        if !query.trim().is_empty() {
            scored.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
        }
        scored.into_iter().map(|(_, r)| r).collect()
    }

    /// Start a session in `dir`, adding it as a space if it isn't one yet.
    fn open_project(&mut self, dir: PathBuf) {
        let dir = dir.canonicalize().unwrap_or(dir);
        if !dir.is_dir() {
            self.flash(format!("not a directory: {}", dir.display()));
            return;
        }
        let idx = self.add_space(dir);
        self.new_session(idx, false, None);
    }

    fn remove_space(&mut self, i: usize) {
        self.spaces.remove(i);
        for s in &mut self.sessions {
            if s.space > i {
                s.space -= 1;
            }
        }
        if self.current_space >= i && self.current_space > 0 {
            self.current_space -= 1;
        }
        self.clamp_cursor();
    }

    // -----------------------------------------------------------------------------------------
    // Command palette
    // -----------------------------------------------------------------------------------------

    fn palette_items(&self) -> Vec<PaletteItem> {
        let item = |label: &str, hint: &str, action: Action| PaletteItem {
            label: label.to_string(),
            detail: String::new(),
            hint: hint.to_string(),
            action,
        };
        let space_name = self.spaces.get(self.current_space).map(|s| s.name.as_str()).unwrap_or("");
        let mut items = vec![
            PaletteItem {
                label: "New session".into(),
                detail: space_name.into(),
                hint: "^Space n".into(),
                action: Action::New,
            },
            PaletteItem {
                label: "New session in git worktree".into(),
                detail: format!("{space_name} · claude -w"),
                hint: "^Space w".into(),
                action: Action::NewWorktree,
            },
            PaletteItem {
                label: "New session in other project…".into(),
                detail: "any directory".into(),
                hint: "^Space o".into(),
                action: Action::OpenProject,
            },
            PaletteItem {
                label: "Rename session".into(),
                detail: self.current_session().map(|s| s.title()).unwrap_or_default(),
                hint: "^Space e".into(),
                action: Action::Rename,
            },
            PaletteItem {
                label: "Resume past session…".into(),
                detail: space_name.into(),
                hint: "^Space r".into(),
                action: Action::Resume,
            },
        ];
        // Live sessions: the palette doubles as a session switcher.
        for s in &self.sessions {
            if self.current == Some(s.id) {
                continue;
            }
            let space = self.spaces.get(s.space).map(|sp| sp.name.as_str()).unwrap_or("");
            items.push(PaletteItem {
                label: format!("Go to: {}", s.title()),
                detail: format!("{space} · {:?}", s.status).to_lowercase(),
                hint: String::new(),
                action: Action::Session(s.id),
            });
        }
        for (i, sp) in self.spaces.iter().enumerate() {
            items.push(PaletteItem {
                label: format!("Space: {}", sp.name),
                detail: crate::ui::short_path_str(&sp.dir),
                hint: if i < 9 { format!("Alt+{}", i + 1) } else { String::new() },
                action: Action::Space(i),
            });
        }
        items.extend([
            item("Next session", "Alt+.", Action::NextSession),
            item("Previous session", "Alt+,", Action::PrevSession),
            item("Scroll mode (j/k, u/d, esc)", "^Space u", Action::ScrollMode),
            item(if self.diff.is_some() { "Close diff" } else { "Show diff (hunk)" }, "^Space d", Action::Diff),
            item("Close session", "^Space x", Action::Close),
            item("Focus Claude", "^Space h/l", Action::Focus(Focus::Claude)),
            item("Focus shell", "^Space j", Action::Focus(Focus::Shell)),
            item("Focus sidebar", "Alt+H", Action::Focus(Focus::Sidebar)),
            item("Focus info panel", "Alt+L", Action::Focus(Focus::Info)),
            item(if self.show_shell { "Hide shell" } else { "Show shell" }, "^Space s", Action::ToggleShell),
            item(if self.show_info { "Hide info panel" } else { "Show info panel" }, "^Space i", Action::ToggleInfo),
            item(if self.show_sidebar { "Hide sidebar" } else { "Show sidebar" }, "^Space b", Action::ToggleSidebar),
            item(if self.zoom { "Unzoom" } else { "Zoom Claude" }, "^Space z", Action::Zoom),
            item(
                if self.follow { "Shell follows Claude: turn off" } else { "Shell follows Claude: turn on" },
                "^Space f",
                Action::ToggleFollow,
            ),
            PaletteItem {
                label: "Theme…".into(),
                detail: crate::theme::current().name.into(),
                hint: "^Space t".into(),
                action: Action::Theme,
            },
            item("Check MCP server health", "^Space m", Action::McpHealth),
            item("Refresh git info", "", Action::GitRefresh),
            item("Key reference", "^Space ?", Action::Help),
            item("Quit ccdeck", "^Space q", Action::Quit),
        ]);
        let leader = PaletteItem {
            label: "Leader key…".into(),
            detail: crate::leader::current().label(),
            hint: String::new(),
            action: Action::Leader,
        };
        if self.leader_used {
            let at = items.iter().position(|it| matches!(it.action, Action::Theme)).map_or(items.len(), |i| i + 1);
            items.insert(at, leader);
        } else {
            items.insert(1.min(items.len()), leader);
        }
        items
    }

    /// Palette rows matching `query`, best first (ties keep their natural order).
    pub fn palette_matches(&self, query: &str) -> Vec<PaletteItem> {
        let mut scored: Vec<(i32, PaletteItem)> = self
            .palette_items()
            .into_iter()
            .filter_map(|it| {
                let hay = format!("{} {}", it.label, it.detail);
                fuzzy_score(&hay, query).map(|s| (s, it))
            })
            .collect();
        if !query.trim().is_empty() {
            scored.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
        }
        scored
            .into_iter()
            .map(|(_, it)| PaletteItem { hint: crate::leader::tip(&it.hint), ..it })
            .collect()
    }

    // -----------------------------------------------------------------------------------------
    // Events from panes and workers
    // -----------------------------------------------------------------------------------------

    pub fn on_title(&mut self, pane: u64, title: String) {
        if pane & 1 == 1 {
            return;
        }
        if let Some(s) = self.session_mut(pane >> 1) {
            // Claude Code prefixes its title with a status glyph; keep only the text.
            let t = title.trim_start_matches(|c: char| !c.is_alphanumeric()).trim();
            s.term_title = (!t.is_empty() && t != "Claude Code").then(|| t.to_string());
        }
    }

    pub fn on_bell(&mut self, pane: u64) {
        let current = self.current;
        if let Some(s) = self.session_mut(pane >> 1) {
            if current != Some(s.id) {
                s.attention = true;
            }
        }
    }

    pub fn on_exit(&mut self, pane: u64) {
        if pane == DIFF_PANE {
            self.diff = None; // quit with q in hunk / less
            return;
        }
        let Some(s) = self.session_mut(pane >> 1) else { return };
        if pane & 1 == 1 {
            if let Some(p) = s.shell.as_mut() {
                p.exited = true;
            }
            s.shell = None; // respawned on next focus
            if self.focus == Focus::Shell && self.current == Some(pane >> 1) {
                self.set_focus(Focus::Claude);
            }
        } else {
            if let Some(p) = s.claude.as_mut() {
                p.exited = true;
            }
            s.status = Status::Exited;
        }
    }

    pub fn on_git(&mut self, dir: PathBuf, info: GitInfo) {
        self.git_inflight.remove(&dir);
        let branch = info.branch.clone();
        let stale = match (self.pr.get(&dir), self.pr_last.get(&dir)) {
            (Some((b, _)), Some(t)) => *b != branch || t.elapsed() > Duration::from_secs(60),
            _ => true,
        };
        if info.is_repo && stale {
            self.pr_last.insert(dir.clone(), Instant::now());
            let tx = self.tx.clone();
            let d = dir.clone();
            thread::spawn(move || {
                let pr = info::pr_info(&d);
                let _ = tx.send(AppEvent::Pr(d, branch, pr));
            });
        }
        self.git.insert(dir, info);
    }

    pub fn on_pr(&mut self, dir: PathBuf, branch: String, pr: Option<String>) {
        self.pr.insert(dir, (branch, pr));
    }

    pub fn on_mcp_health(&mut self, dir: PathBuf, list: Vec<McpStatus>) {
        self.mcp_checking.remove(&dir);
        self.mcp_health.insert(dir, list);
    }

    fn ensure_mcp_config(&mut self, space: usize) {
        let dir = self.spaces[space].dir.clone();
        self.mcp.entry(dir).or_insert_with_key(|d| info::mcp_config(d));
    }

    fn check_mcp_health(&mut self) {
        let dir = self.spaces[self.current_space].dir.clone();
        if !self.mcp_checking.insert(dir.clone()) {
            return;
        }
        self.flash("checking MCP servers… (claude mcp list)");
        let tx = self.tx.clone();
        let bin = self.claude_bin.clone();
        thread::spawn(move || {
            let list = info::mcp_health(&bin, &dir);
            let _ = tx.send(AppEvent::McpHealth(dir, list));
        });
    }

    /// Periodic work: read hook events + status line snapshots, follow cwd, refresh git.
    pub fn tick(&mut self) {
        let mut titles_changed = false;
        for s in &mut self.sessions {
            let sid = s.claude_sid.clone();
            read_events(s);
            read_statusline(s);
            if s.claude_sid != sid {
                if let Some(t) = &s.custom_title {
                    self.titles.insert(s.claude_sid.clone(), t.clone());
                    titles_changed = true;
                }
            }
        }
        if titles_changed {
            bridge::save_titles(&self.titles);
        }
        if self.follow {
            let signal = self.shell_follows();
            for s in &mut self.sessions {
                sync_follow(s, signal);
            }
        }
        if let Some(dir) = self.current_session().map(|s| s.cwd.clone()) {
            let due = self.git_last.get(&dir).is_none_or(|t| t.elapsed() > Duration::from_secs(3));
            if due && self.git_inflight.insert(dir.clone()) {
                self.git_last.insert(dir.clone(), Instant::now());
                let tx = self.tx.clone();
                thread::spawn(move || {
                    let info = info::git_info(&dir);
                    let _ = tx.send(AppEvent::Git(dir, info));
                });
            }
        }
        if self.flash.as_ref().is_some_and(|(_, t)| t.elapsed() > Duration::from_secs(4)) {
            self.flash = None;
        }
        self.save_state();
    }

    // -----------------------------------------------------------------------------------------
    // Saved state (see state.rs)
    // -----------------------------------------------------------------------------------------

    fn snapshot(&self) -> Value {
        let spaces: Vec<Value> = self
            .spaces
            .iter()
            .enumerate()
            .map(|(i, sp)| {
                let sessions: Vec<Value> = self
                    .sessions_in(i)
                    .map(|s| {
                        json!({
                            "sid": s.claude_sid,
                            "dir": s.launch_dir.as_ref().map(|d| d.to_string_lossy()),
                            "title": s.term_title.as_ref().or(s.prompt_title.as_ref()),
                        })
                    })
                    .collect();
                json!({ "dir": sp.dir.to_string_lossy(), "sessions": sessions })
            })
            .collect();
        json!({
            "version": 1,
            "spaces": spaces,
            "current_space": self.current_space,
            "current_sid": self.current_session().map(|s| &s.claude_sid),
            "show_shell": self.show_shell,
            "show_info": self.show_info,
            "show_sidebar": self.show_sidebar,
            "follow": self.follow,
        })
    }

    /// Write the state file when something in it changed.
    pub fn save_state(&mut self) {
        let Ok(text) = serde_json::to_string_pretty(&self.snapshot()) else { return };
        if text != self.saved {
            state::save(&text);
            self.saved = text;
        }
    }

    fn add_space(&mut self, dir: PathBuf) -> usize {
        match self.spaces.iter().position(|s| s.dir == dir) {
            Some(i) => i,
            None => {
                self.spaces.push(Space { name: space_name(&dir), dir, last_session: None });
                self.spaces.len() - 1
            }
        }
    }

    /// Spaces and sessions from the last run (sessions stay dormant), plus the directories
    /// given on the command line. Without either: `~/.config/ccdeck/spaces`, else the cwd.
    pub fn restore(&mut self, saved: Option<Value>, cli: Vec<PathBuf>) -> Start {
        let mut current: Option<u64> = None;
        let mut current_space = 0;
        if let Some(st) = &saved {
            let want_sid = st["current_sid"].as_str();
            for sp in st["spaces"].as_array().into_iter().flatten() {
                let dir = PathBuf::from(sp["dir"].as_str().unwrap_or(""));
                if !dir.is_dir() {
                    continue; // folder gone
                }
                let space = self.add_space(dir.clone());
                for ss in sp["sessions"].as_array().into_iter().flatten() {
                    let Some(sid) = ss["sid"].as_str().filter(|s| !s.is_empty()) else { continue };
                    let launch = ss["dir"].as_str().map(PathBuf::from);
                    let id = self.push_session(space, sid.to_string(), launch.clone().unwrap_or(dir.clone()));
                    if let Some(s) = self.session_mut(id) {
                        s.launch_dir = launch;
                        s.prompt_title = ss["title"].as_str().map(str::to_string);
                    }
                    if want_sid == Some(sid) {
                        current = Some(id);
                    }
                }
            }
            let flag = |k: &str, default: bool| st[k].as_bool().unwrap_or(default);
            self.show_shell = flag("show_shell", true);
            self.show_info = flag("show_info", true);
            self.show_sidebar = flag("show_sidebar", true);
            self.follow = flag("follow", true);
            current_space = st["current_space"].as_u64().unwrap_or(0) as usize;
        }
        let mut dirs = cli;
        let from_cli = !dirs.is_empty();
        if dirs.is_empty() && self.spaces.is_empty() {
            dirs = config_dirs();
        }
        if dirs.is_empty() && self.spaces.is_empty() {
            dirs.extend(std::env::current_dir().ok());
        }
        let first_new = dirs.into_iter().map(|d| self.add_space(d)).next();
        match (from_cli, first_new, current) {
            (true, Some(i), _) => Start::Space(i),
            (_, _, Some(id)) => Start::Session(id),
            _ => Start::Space(current_space.min(self.spaces.len().saturating_sub(1))),
        }
    }

    /// Open what `restore` picked. Called after the first frame so Claude starts at its real size.
    pub fn start(&mut self, start: Start) {
        match start {
            Start::Session(id) => {
                self.select_session(id);
                self.set_focus(Focus::Claude);
            }
            Start::Space(i) => {
                self.switch_space(i);
                if self.current.is_some() {
                    self.set_focus(Focus::Claude);
                }
            }
        }
    }

    /// Resize the visible panes to the rectangles the UI just laid out.
    pub fn resize_diff(&mut self, size: (u16, u16)) {
        if let Some(d) = self.diff.as_mut() {
            d.pane.resize(size.0, size.1);
        }
    }

    /// Ctrl+Space d: open the diff of the directory the current session works in, or close it.
    fn toggle_diff(&mut self) {
        if self.diff.take().is_some() {
            return;
        }
        let dir = match self.current_session() {
            Some(s) => s.cwd.clone(),
            None => self.spaces[self.current_space].dir.clone(),
        };
        let status = std::process::Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&dir)
            .stderr(std::process::Stdio::null())
            .output();
        match status {
            Ok(o) if !o.status.success() => return self.flash("not a git repository"),
            Ok(o) if o.stdout.is_empty() => return self.flash("no changes: working tree clean"),
            Err(e) => return self.flash(format!("git: {e}")),
            Ok(_) => {}
        }
        let (program, args, tool) = match bridge::which("hunk") {
            Some(h) => (h, vec!["diff".to_string()], "hunk"),
            None => (
                "/bin/sh".to_string(),
                vec![
                    "-c".to_string(),
                    "{ git -c color.ui=always diff HEAD 2>/dev/null || git -c color.ui=always diff; \
                     git ls-files --others --exclude-standard | sed 's/^/new file: /'; } | less -R"
                        .to_string(),
                ],
                "git diff",
            ),
        };
        let (cols, rows) = self.rects.claude;
        let spawned = Pane::spawn(
            SpawnSpec { id: DIFF_PANE, program: &program, args, cwd: &dir, env: Vec::new(), cols, rows },
            self.tx.clone(),
        );
        match spawned {
            Ok(pane) => {
                self.diff = Some(DiffView { pane, dir, tool });
                if !matches!(self.focus, Focus::Claude | Focus::Shell) {
                    self.focus = Focus::Claude;
                }
            }
            Err(e) => self.flash(format!("failed to start {tool}: {e}")),
        }
    }

    pub fn apply_layout(&mut self, claude: (u16, u16), shell: Option<(u16, u16)>) {
        self.rects.claude = claude;
        if let Some(sh) = shell {
            self.rects.shell = sh;
        }
        if let Some(s) = self.current_session_mut() {
            if let Some(p) = s.claude.as_mut() {
                p.resize(claude.0, claude.1);
            }
            if let (Some(p), Some(sh)) = (s.shell.as_mut(), shell) {
                p.resize(sh.0, sh.1);
            }
        }
    }
}

fn read_events(s: &mut Session) {
    let Ok(mut f) = fs::File::open(bridge::events_path(&s.key)) else { return };
    if f.seek(SeekFrom::Start(s.events_offset)).is_err() {
        return;
    }
    let mut buf = String::new();
    if f.read_to_string(&mut buf).is_err() {
        return;
    }
    // Only consume complete lines; a hook may be mid-write.
    let Some(end) = buf.rfind('\n') else { return };
    s.events_offset += end as u64 + 1;
    for line in buf[..end].lines() {
        if let Ok(v) = serde_json::from_str::<Value>(line) {
            apply_event(s, &v);
        }
    }
}

fn apply_event(s: &mut Session, v: &Value) {
    if let Some(cwd) = v["cwd"].as_str().filter(|c| !c.is_empty()) {
        set_cwd(s, PathBuf::from(cwd));
    }
    let tool = v["tool"].as_str().map(str::to_string);
    match v["e"].as_str().unwrap_or("") {
        "SessionStart" => {
            s.status = Status::Idle;
            if s.launch_dir.is_none() {
                s.launch_dir = v["cwd"].as_str().filter(|c| !c.is_empty()).map(PathBuf::from);
            }
            if let Some(sid) = v["sid"].as_str() {
                s.claude_sid = sid.to_string();
            }
        }
        "UserPromptSubmit" => {
            s.status = Status::Working;
            s.notice = None;
            if s.prompt_title.is_none() {
                s.prompt_title = v["prompt"].as_str().map(str::to_string);
            }
        }
        "PreToolUse" => {
            s.status = Status::Working;
            s.tool = tool;
        }
        "PostToolUse" => {
            s.status = Status::Working;
            s.tool = None;
            if let Some(wt) = v["worktree"].as_str() {
                let wt = PathBuf::from(wt);
                s.worktree = Some(wt.clone());
                s.follow_target = Some(wt);
            }
        }
        "PermissionRequest" => {
            s.status = Status::Permission;
            s.tool = tool;
            s.attention = true;
        }
        "Notification" => {
            let msg = v["msg"].as_str().unwrap_or("");
            s.status = if msg.contains("permission") { Status::Permission } else { Status::Waiting };
            s.notice = Some(msg.to_string());
            s.attention = true;
        }
        "Stop" => {
            s.status = Status::Done;
            s.tool = None;
            s.attention = true;
        }
        "SessionEnd" => s.status = Status::Exited,
        "CwdChanged" => {
            if let Some(c) = v["new_cwd"].as_str() {
                set_cwd(s, PathBuf::from(c));
            }
        }
        _ => {}
    }
}

fn set_cwd(s: &mut Session, cwd: PathBuf) {
    if s.cwd != cwd {
        s.cwd = cwd.clone();
        s.follow_target = Some(cwd);
    } else if s.follow_target.is_none() {
        s.follow_target = Some(cwd);
    }
}

fn read_statusline(s: &mut Session) {
    let path = bridge::status_path(&s.key);
    let Ok(mtime) = fs::metadata(&path).and_then(|m| m.modified()) else { return };
    if s.status_mtime == Some(mtime) {
        return;
    }
    s.status_mtime = Some(mtime);
    if let Some(v) = fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
        s.statusline = Some(v);
    }
}

/// Point the session's shell at Claude's working directory (see bridge::write_zsh_integration).
/// `signal`: the shell has ccdeck's integration and may be woken with SIGUSR1. Without it, only
/// the file is written, so a shell started later opens there.
fn sync_follow(s: &mut Session, signal: bool) {
    let Some(target) = s.follow_target.clone() else { return };
    if s.followed.as_ref() == Some(&target) || !Path::new(&target).is_dir() {
        return;
    }
    if fs::write(bridge::cwd_path(&s.key), target.to_string_lossy().as_bytes()).is_err() {
        return;
    }
    s.followed = Some(target);
    if let Some(shell) = s.shell.as_ref().filter(|_| signal) {
        if shell.at_prompt() {
            shell.signal(libc::SIGUSR1);
        }
        // Busy shell: its precmd hook applies the change at the next prompt.
    }
}

/// Folder name, or `repo/sub/dir` for a folder inside a git repository (`myrepo/app`).
fn space_name(dir: &Path) -> String {
    let base = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into());
    let root = dir.ancestors().skip(1).find(|a| a.join(".git").exists());
    match root.and_then(|r| Some((r, dir.strip_prefix(r).ok()?))) {
        Some((r, rel)) if !dir.join(".git").exists() => format!("{}/{}", base(r), rel.display()),
        _ => base(dir),
    }
}

/// Directories given on the command line.
pub fn cli_dirs(args: &[String]) -> Result<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    for a in args.iter().filter(|a| !a.starts_with('-')) {
        let d = PathBuf::from(a);
        let dir = d.canonicalize().unwrap_or(d);
        if !dir.is_dir() {
            anyhow::bail!("not a directory: {}", dir.display());
        }
        dirs.push(dir);
    }
    Ok(dirs)
}

/// `~/.config/ccdeck/spaces`: one path per line, used when there is no saved state.
fn config_dirs() -> Vec<PathBuf> {
    let Ok(text) = fs::read_to_string(bridge::home().join(".config/ccdeck/spaces")) else { return Vec::new() };
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(expand_tilde)
        .map(|d| d.canonicalize().unwrap_or(d))
        .filter(|d| d.is_dir())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::fuzzy_score;

    #[test]
    fn fuzzy() {
        assert!(fuzzy_score("New session in git worktree", "wt").is_some());
        assert!(fuzzy_score("New session", "xyz").is_none());
        assert!(fuzzy_score("Zoom Claude", "").is_some());
        // word starts and consecutive runs beat scattered matches
        assert!(fuzzy_score("New session in git worktree", "work") > fuzzy_score("Show shell now: rk", "work"));
    }
}
