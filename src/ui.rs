//! Drawing. Every pane is a "card": its own background tint, a colored label chip, and an
//! accent border when focused. Colors come from the active theme (see theme.rs).

use std::path::Path;

use alacritty_terminal::{
    term::{cell::Flags, Term},
    vte::ansi::{Color as AColor, CursorShape, NamedColor},
};
use ratatui::{
    buffer::Buffer,
    layout::{Constraint, Flex, Layout, Rect},
    style::{Color, Modifier, Style, Stylize},
    text::{Line, Span},
    widgets::{Block, BorderType, Clear, Padding, Paragraph, Wrap},
    Frame,
};
use serde_json::Value;
use unicode_width::UnicodeWidthStr;

use crate::{
    app::{App, Focus, Overlay, SidebarRow, Status},
    bridge::home,
    history,
    pane::Listener,
    theme::{self, Theme},
};

fn th() -> &'static Theme {
    theme::current()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Sidebar,
    Claude,
    Shell,
    Info,
    Diff,
}

const SIDEBAR_W: u16 = 30;
const INFO_W: u16 = 42;
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub fn draw(f: &mut Frame, app: &mut App) {
    app.frame = app.frame.wrapping_add(1);
    app.regions = Default::default();
    f.render_widget(Block::new().style(Style::new().bg(th().crust)), f.area());
    let [main, status] = Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(f.area());

    let show_info = app.info_visible() && main.width >= 100;
    let mut constraints = Vec::new();
    if app.sidebar_visible() {
        constraints.push(Constraint::Length(SIDEBAR_W));
    }
    constraints.push(Constraint::Fill(1));
    if show_info {
        constraints.push(Constraint::Length(INFO_W));
    }
    let cols = Layout::horizontal(constraints).spacing(1).split(main);
    let mut i = 0;
    if app.sidebar_visible() {
        app.regions.sidebar = Some(draw_sidebar(f, app, cols[0]));
        i = 1;
    }
    draw_center(f, app, cols[i]);
    if show_info {
        app.regions.diff_buttons[0] = draw_info(f, app, cols[i + 1]);
        app.regions.info = Some(cols[i + 1]);
    }
    let st = draw_status(f, app, status);
    app.regions.diff_buttons[1] = st.diff;
    app.regions.menu_button = st.menu;
    app.regions.leader_warning = st.warning;
    if let Some((popup, list)) = draw_overlay(f, app, main) {
        app.regions.popup = Some(popup);
        app.regions.list = list;
    }
}

/// Popup frame.
fn pane_block(title: Line<'_>, focused: bool) -> Block<'_> {
    let t = th();
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(if focused { t.accent } else { t.border }))
        .style(Style::new().bg(t.panel).fg(t.fg))
        .title(title)
}

/// A pane: label chip in the pane's accent color, its own background tint, accent border
/// when focused. Claude and shell differ in all three, so they never look alike.
fn card(kind: Kind, extra: Vec<Span<'_>>, focused: bool) -> Block<'_> {
    let t = th();
    let (accent, bg, label) = match kind {
        Kind::Claude => (t.claude, t.claude_bg, " ✻ CLAUDE "),
        Kind::Shell => (t.shell, t.shell_bg, " ❯ SHELL "),
        Kind::Sidebar => (t.accent, t.panel, " ◆ SPACES "),
        Kind::Info => (t.title, t.panel, " ◆ INFO "),
        Kind::Diff => (t.warn, t.claude_bg, " ± DIFF "),
    };
    let chip = if focused {
        Span::styled(label, Style::new().fg(t.on_accent).bg(accent).add_modifier(Modifier::BOLD))
    } else {
        Span::styled(label, Style::new().fg(accent).bg(t.surface))
    };
    let mut spans = vec![chip];
    spans.extend(extra);
    spans.push(Span::raw(" "));
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(if focused { accent } else { t.border }))
        .style(Style::new().bg(bg).fg(t.fg))
        .padding(Padding::horizontal(1))
        .title(Line::from(spans))
}

fn status_glyph(status: Status, frame: u64) -> (String, Color) {
    match status {
        Status::Dormant => ("◇".into(), th().muted),
        Status::Starting => ("◌".into(), th().muted),
        Status::Idle => ("○".into(), th().muted),
        Status::Working => (SPINNER[(frame / 2) as usize % SPINNER.len()].into(), th().info),
        Status::Permission => ("?".into(), th().warn),
        Status::Waiting => ("◉".into(), th().warn),
        Status::Done => ("✓".into(), th().ok),
        Status::Exited => ("✗".into(), th().err),
    }
}

fn status_label(status: Status) -> &'static str {
    match status {
        Status::Dormant => "saved · resumes when opened",
        Status::Starting => "starting",
        Status::Idle => "idle",
        Status::Working => "working",
        Status::Permission => "needs permission",
        Status::Waiting => "waiting for you",
        Status::Done => "done",
        Status::Exited => "exited · Enter resumes",
    }
}

fn truncate(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_string();
    }
    let mut out = String::new();
    for c in s.chars() {
        if out.width() + 1 >= width {
            break;
        }
        out.push(c);
    }
    out.push('…');
    out
}

/// Keep the end of `s` (the distinctive part of worktree names that share a prefix).
fn truncate_left(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_string();
    }
    let mut tail: Vec<char> = Vec::new();
    for c in s.chars().rev() {
        if tail.len() + 1 >= width {
            break;
        }
        tail.push(c);
    }
    let tail: String = tail.into_iter().rev().collect();
    format!("…{tail}")
}

pub fn short_path_str(p: &Path) -> String {
    match p.strip_prefix(home()) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

fn short_path(p: &Path, width: usize) -> String {
    let s = short_path_str(p);
    if s.width() <= width {
        return s;
    }
    truncate_left(&s, width)
}

// ---------------------------------------------------------------------------------------------
// Sidebar
// ---------------------------------------------------------------------------------------------

/// Returns (frame, list area, first row shown) for mouse hit-testing.
fn draw_sidebar(f: &mut Frame, app: &App, area: Rect) -> (Rect, Rect, usize) {
    let focused = app.focus == Focus::Sidebar;
    let block = card(Kind::Sidebar, vec![], focused);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let width = inner.width as usize;

    let rows = app.sidebar_rows();
    let visible = inner.height as usize;
    let start = app.sidebar_cursor.saturating_sub(visible.saturating_sub(1));
    let mut lines = Vec::new();
    for (idx, row) in rows.iter().enumerate().skip(start).take(visible) {
        let selected = focused && idx == app.sidebar_cursor;
        let mut line = match row {
            SidebarRow::Space(i) => {
                let sp = &app.spaces[*i];
                let current = *i == app.current_space;
                let n = app.sessions_in(*i).count();
                let num = if *i < 9 { format!("{}", i + 1) } else { " ".into() };
                Line::from(vec![
                    Span::styled(format!(" {num} "), Style::new().fg(if current { th().title } else { th().muted })),
                    Span::styled(
                        truncate(&sp.name, width.saturating_sub(8)),
                        Style::new().fg(if current { th().fg } else { th().muted }).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(if n > 0 { format!(" {n}") } else { String::new() }, Style::new().fg(th().muted)),
                ])
            }
            SidebarRow::Session(id) => {
                let Some(s) = app.session(*id) else { continue };
                let current = app.current == Some(*id);
                let (glyph, color) = status_glyph(s.status, app.frame);
                let marker = if current { "▌" } else { " " };
                let right = s.tool.clone().unwrap_or_default();
                let title_w = width.saturating_sub(6 + right.width().min(10));
                let mut title_style = Style::new().fg(if current { th().fg } else { th().muted });
                if s.attention || current {
                    title_style = title_style.add_modifier(Modifier::BOLD);
                }
                if s.attention && !current {
                    title_style = title_style.fg(th().fg);
                }
                let title = truncate(&s.title(), title_w);
                let pad = width.saturating_sub(4 + title.width() + right.width().min(10));
                Line::from(vec![
                    Span::styled(format!(" {marker}"), Style::new().fg(th().accent)),
                    Span::styled(format!("{glyph} "), Style::new().fg(color)),
                    Span::styled(title, title_style),
                    Span::raw(" ".repeat(pad)),
                    Span::styled(truncate(&right, 10), Style::new().fg(th().muted)),
                ])
            }
        };
        if selected {
            // Accent bar across the row: visible in every theme.
            for span in &mut line.spans {
                span.style = span.style.fg(th().on_accent).bg(th().accent);
            }
            line = line.style(Style::new().fg(th().on_accent).bg(th().accent).add_modifier(Modifier::BOLD));
        }
        lines.push(line);
    }
    if app.sessions.is_empty() && lines.len() + 3 < visible {
        lines.push(Line::raw(""));
        lines.push(Line::styled("  n  new session", Style::new().fg(th().muted)));
        lines.push(Line::styled("  w  new in worktree", Style::new().fg(th().muted)));
        lines.push(Line::styled("  r  resume", Style::new().fg(th().muted)));
    }
    f.render_widget(Paragraph::new(lines), inner);
    (area, inner, start)
}

// ---------------------------------------------------------------------------------------------
// Center: claude + shell
// ---------------------------------------------------------------------------------------------

fn draw_center(f: &mut Frame, app: &mut App, area: Rect) {
    let (claude_area, shell_area) = if app.show_shell {
        let shell_h = (area.height * 30 / 100).max(6).min(area.height.saturating_sub(8));
        let [a, b] = Layout::vertical([Constraint::Fill(1), Constraint::Length(shell_h)]).spacing(1).areas(area);
        (a, Some(b))
    } else {
        (area, None)
    };
    if app.diff.is_some() {
        draw_diff(f, app, area);
        return;
    }
    let Some(id) = app.current else {
        // Still record the pane sizes, so the next session starts at its real size.
        let claude_inner = card(Kind::Claude, vec![], false).inner(claude_area);
        let shell_inner = shell_area.map(|sa| card(Kind::Shell, vec![], false).inner(sa));
        app.apply_layout((claude_inner.width, claude_inner.height), shell_inner.map(|r| (r.width, r.height)));
        draw_empty(f, app, area);
        return;
    };

    let (title, status, cwd) = {
        let s = app.session(id).unwrap();
        (s.title(), s.status, s.followed.clone().unwrap_or_else(|| s.cwd.clone()))
    };
    let (glyph, color) = status_glyph(status, app.frame);
    let mut extra = vec![
        Span::styled(format!(" {glyph} "), Style::new().fg(color)),
        Span::styled(
            truncate(&title, claude_area.width.saturating_sub(if status == Status::Exited { 46 } else { 22 }) as usize),
            Style::new().fg(th().fg).add_modifier(Modifier::BOLD),
        ),
    ];
    if status == Status::Exited {
        extra.push(Span::styled("  exited · Enter resumes", Style::new().fg(th().warn)));
    }
    let claude_block = card(Kind::Claude, extra, app.focus == Focus::Claude);
    let claude_inner = claude_block.inner(claude_area);
    f.render_widget(claude_block, claude_area);
    app.regions.claude = Some((claude_area, claude_inner));

    let shell_inner = shell_area.map(|sa| {
        let follow = match (app.shell_follows(), app.follow) {
            (false, _) => "follow: zsh/fish only",
            (true, true) => "follow ●",
            (true, false) => "follow ○",
        };
        let block = card(
            Kind::Shell,
            vec![
                Span::styled(format!(" {}", short_path(&cwd, sa.width.saturating_sub(30) as usize)), Style::new().fg(th().fg)),
                Span::styled(format!("  {follow}"), Style::new().fg(if app.follow && app.shell_follows() { th().ok } else { th().muted })),
            ],
            app.focus == Focus::Shell,
        );
        let inner = block.inner(sa);
        f.render_widget(block, sa);
        app.regions.shell = Some((sa, inner));
        inner
    });

    app.apply_layout(
        (claude_inner.width, claude_inner.height),
        shell_inner.map(|r| (r.width, r.height)),
    );

    let focus = app.focus;
    let s = app.session(id).unwrap();
    match s.claude.as_ref() {
        Some(c) => {
            let cursor = render_term(&c.term.lock(), claude_inner, f.buffer_mut(), th().claude_bg);
            if focus == Focus::Claude && !c.exited {
                if let Some(c) = cursor {
                    f.set_cursor_position(c);
                }
            }
        }
        None => f.render_widget(
            Paragraph::new(Line::styled(" not running · press Enter to resume", Style::new().fg(th().muted))),
            claude_inner,
        ),
    }
    if let Some(inner) = shell_inner {
        match s.shell.as_ref() {
            Some(sh) => {
                let cursor = render_term(&sh.term.lock(), inner, f.buffer_mut(), th().shell_bg);
                if focus == Focus::Shell {
                    if let Some(c) = cursor {
                        f.set_cursor_position(c);
                    }
                }
            }
            None => f.render_widget(
                Paragraph::new(Line::styled(" shell exited · focus it to restart", Style::new().fg(th().muted))),
                inner,
            ),
        }
    }
}

/// The diff view covers the Claude and shell panes until it is closed (q, or Ctrl+Space d).
fn draw_diff(f: &mut Frame, app: &mut App, area: Rect) {
    let Some(d) = app.diff.as_ref() else { return };
    let focused = matches!(app.focus, Focus::Claude | Focus::Shell);
    let block = card(
        Kind::Diff,
        vec![
            Span::styled(format!(" {} ", d.tool), Style::new().fg(th().fg).add_modifier(Modifier::BOLD)),
            Span::styled(short_path(&d.dir, area.width.saturating_sub(50) as usize), Style::new().fg(th().muted)),
            Span::styled(crate::leader::tip("  q or ^Space d closes"), Style::new().fg(th().muted)),
        ],
        focused,
    );
    let inner = block.inner(area);
    f.render_widget(block, area);
    app.regions.claude = Some((area, inner));
    app.resize_diff((inner.width, inner.height));
    let d = app.diff.as_ref().unwrap();
    let cursor = render_term(&d.pane.term.lock(), inner, f.buffer_mut(), th().claude_bg);
    if focused {
        if let Some(c) = cursor {
            f.set_cursor_position(c);
        }
    }
}

/// The "± diff" button (info panel GIT header, status bar). Clicking it opens or closes the diff.
fn diff_button(app: &App) -> Span<'static> {
    let open = app.diff.is_some();
    Span::styled(
        if open { " ± close diff " } else { " ± diff " },
        Style::new().fg(th().on_accent).bg(th().warn).add_modifier(Modifier::BOLD),
    )
}

fn draw_empty(f: &mut Frame, app: &App, area: Rect) {
    let block = card(Kind::Claude, vec![], false);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let space = app.spaces.get(app.current_space).map(|s| s.name.as_str()).unwrap_or("");
    let mut text = vec![
        Line::styled(format!("no session in {space}"), Style::new().fg(th().fg).add_modifier(Modifier::BOLD)),
        Line::raw(""),
    ];
    let keys = [
        (if app.cmd_k { "⌘K" } else { "Ctrl+Space p" }, "all commands (or click ☰ menu)"),
        ("Ctrl+Space n", "new session"),
        ("Ctrl+Space w", "new session in a git worktree"),
        ("Ctrl+Space o", "new session in another project"),
        ("Ctrl+Space r", "resume a past session"),
        ("Ctrl+Space ?", "key reference"),
    ]
    .map(|(k, v)| (crate::leader::tip(k), v));
    let kw = keys.iter().map(|(k, _)| k.chars().count()).max().unwrap_or(0);
    text.extend(keys.into_iter().map(|(k, v)| {
        Line::from(vec![Span::styled(format!("{k:<kw$}"), Style::new().fg(th().accent)), Span::raw(format!("  {v}"))])
    }));
    let h = text.len() as u16;
    let w = text.iter().map(Line::width).max().unwrap_or(0) as u16;
    let [mid] = Layout::vertical([Constraint::Length(h)]).flex(Flex::Center).areas(inner);
    let [mid] = Layout::horizontal([Constraint::Length(w)]).flex(Flex::Center).areas(mid);
    f.render_widget(Paragraph::new(text).style(Style::new().fg(th().muted)), mid);
}

/// Emulator color -> screen color. Default colors become the pane's tint / theme text color,
/// ANSI 0-15 come from the theme's palette.
fn map_color(c: AColor, t: &Theme, fg: Color, bg: Color) -> Color {
    let ansi = |i: usize| match t.ansi {
        Some(a) => a[i],
        None => Color::Indexed(i as u8),
    };
    match c {
        AColor::Spec(rgb) => Color::Rgb(rgb.r, rgb.g, rgb.b),
        AColor::Indexed(i) if i < 16 => ansi(i as usize),
        AColor::Indexed(i) => Color::Indexed(i),
        AColor::Named(NamedColor::Background) => bg,
        AColor::Named(n) => {
            let v = n as usize;
            if v < 16 {
                return ansi(v);
            }
            match n {
                NamedColor::DimBlack => ansi(0),
                NamedColor::DimRed => ansi(1),
                NamedColor::DimGreen => ansi(2),
                NamedColor::DimYellow => ansi(3),
                NamedColor::DimBlue => ansi(4),
                NamedColor::DimMagenta => ansi(5),
                NamedColor::DimCyan => ansi(6),
                NamedColor::DimWhite => ansi(7),
                _ => fg,
            }
        }
    }
}

/// Copy the emulator's visible grid into the ratatui buffer. Returns the cursor position
/// when the app shows a cursor and the view is not scrolled back.
fn render_term(term: &Term<Listener>, area: Rect, buf: &mut Buffer, bg: Color) -> Option<(u16, u16)> {
    let t = th();
    let content = term.renderable_content();
    let offset = content.display_offset as i32;
    let selection = content.selection;
    for indexed in content.display_iter {
        let row = indexed.point.line.0 + offset;
        let col = indexed.point.column.0 as u16;
        if row < 0 || row as u16 >= area.height || col >= area.width {
            continue;
        }
        let cell = indexed.cell;
        if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            continue;
        }
        let mut style = Style::new().fg(map_color(cell.fg, t, t.fg, bg)).bg(map_color(cell.bg, t, t.fg, bg));
        let fl = cell.flags;
        if fl.contains(Flags::BOLD) {
            style = style.add_modifier(Modifier::BOLD);
        }
        if fl.contains(Flags::DIM) {
            style = style.add_modifier(Modifier::DIM);
        }
        if fl.contains(Flags::ITALIC) {
            style = style.add_modifier(Modifier::ITALIC);
        }
        if fl.intersects(Flags::ALL_UNDERLINES) {
            style = style.add_modifier(Modifier::UNDERLINED);
        }
        // Text selected with the mouse shows inverted.
        let selected = selection.is_some_and(|r| r.contains(indexed.point));
        if fl.contains(Flags::INVERSE) != selected {
            style = style.add_modifier(Modifier::REVERSED);
        }
        if fl.contains(Flags::STRIKEOUT) {
            style = style.add_modifier(Modifier::CROSSED_OUT);
        }
        let target = &mut buf[(area.x + col, area.y + row as u16)];
        let ch = if fl.contains(Flags::HIDDEN) { ' ' } else { cell.c };
        match cell.zerowidth() {
            Some(extra) => {
                let mut s = String::with_capacity(8);
                s.push(ch);
                s.extend(extra.iter());
                target.set_symbol(&s);
            }
            None => {
                target.set_char(ch);
            }
        }
        target.set_style(style);
    }
    let cursor = content.cursor;
    if offset != 0 || cursor.shape == CursorShape::Hidden {
        return None;
    }
    let row = cursor.point.line.0 + offset;
    let col = cursor.point.column.0 as u16;
    (row >= 0 && (row as u16) < area.height && col < area.width).then(|| (area.x + col, area.y + row as u16))
}

// ---------------------------------------------------------------------------------------------
// Info panel
// ---------------------------------------------------------------------------------------------

fn section(title: &str) -> Line<'static> {
    Line::styled(format!(" {title}"), Style::new().fg(th().title).add_modifier(Modifier::BOLD))
}

fn kv(key: &str, value: Vec<Span<'static>>) -> Line<'static> {
    let mut spans = vec![Span::styled(format!("  {key:<9}"), Style::new().fg(th().muted))];
    spans.extend(value);
    Line::from(spans)
}

fn bar(pct: f64, width: usize) -> Vec<Span<'static>> {
    let filled = ((pct / 100.0) * width as f64).round().clamp(0.0, width as f64) as usize;
    let color = if pct >= 80.0 {
        th().err
    } else if pct >= 50.0 {
        th().warn
    } else {
        th().ok
    };
    vec![
        Span::styled("▰".repeat(filled), Style::new().fg(color)),
        Span::styled("▱".repeat(width - filled), Style::new().fg(th().border)),
        Span::styled(format!(" {pct:.0}%"), Style::new().fg(th().fg)),
    ]
}

/// Returns where the "± diff" button landed.
fn draw_info(f: &mut Frame, app: &App, area: Rect) -> Option<Rect> {
    let block = card(Kind::Info, vec![], app.focus == Focus::Info);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let w = inner.width as usize;
    let mut button_rect = None;
    let mut lines: Vec<Line> = Vec::new();

    if let Some(s) = app.current_session() {
        lines.push(section("SESSION"));
        let (glyph, color) = status_glyph(s.status, app.frame);
        let mut st = vec![
            Span::styled(format!("{glyph} "), Style::new().fg(color)),
            Span::styled(status_label(s.status), Style::new().fg(color)),
        ];
        if let Some(t) = &s.tool {
            st.push(Span::styled(format!(" · {t}"), Style::new().fg(th().fg)));
        }
        lines.push(kv("status", st));
        let sl = s.statusline.clone().unwrap_or(Value::Null);
        if let Some(m) = sl["model"]["display_name"].as_str() {
            let mut v = vec![Span::styled(m.to_string(), Style::new().fg(th().fg))];
            if let Some(e) = sl["effort"]["level"].as_str() {
                v.push(Span::styled(format!(" · {e}"), Style::new().fg(th().muted)));
            }
            lines.push(kv("model", v));
        }
        if let Some(p) = sl["context_window"]["used_percentage"].as_f64() {
            lines.push(kv("context", bar(p, 12)));
        }
        if let Some(c) = sl["cost"]["total_cost_usd"].as_f64() {
            let add = sl["cost"]["total_lines_added"].as_i64().unwrap_or(0);
            let del = sl["cost"]["total_lines_removed"].as_i64().unwrap_or(0);
            lines.push(kv(
                "cost",
                vec![
                    Span::styled(format!("${c:.2}"), Style::new().fg(th().fg)),
                    Span::styled(format!("  +{add}"), Style::new().fg(th().ok)),
                    Span::styled(format!(" -{del}"), Style::new().fg(th().err)),
                ],
            ));
        }
        if let Some(p) = sl["rate_limits"]["five_hour"]["used_percentage"].as_f64() {
            lines.push(kv("5h limit", bar(p, 12)));
        }
        if let Some(p) = sl["rate_limits"]["seven_day"]["used_percentage"].as_f64() {
            lines.push(kv("7d limit", bar(p, 12)));
        }
        if s.statusline.is_none() {
            lines.push(kv("usage", vec![Span::styled("waiting for status line…", Style::new().fg(th().muted))]));
        }
        lines.push(kv("cwd", vec![Span::styled(short_path(&s.cwd, w.saturating_sub(12)), Style::new().fg(th().fg))]));
        if let Some(wt) = &s.worktree {
            lines.push(kv("worktree", vec![Span::styled(short_path(wt, w.saturating_sub(12)), Style::new().fg(th().info))]));
        }
        if let Some(n) = &s.notice {
            lines.push(kv("notice", vec![Span::styled(truncate(n, w.saturating_sub(12)), Style::new().fg(th().warn))]));
        }
        lines.push(Line::raw(""));

        // Git
        // GIT header with a clickable diff button.
        let git_row = lines.len() as u16;
        let button = diff_button(app);
        let bx = inner.x + 6;
        button_rect = (git_row < inner.height)
            .then(|| Rect { x: bx, y: inner.y + git_row, width: (button.width() as u16).min(inner.width.saturating_sub(6)), height: 1 });
        lines.push(Line::from(vec![
            Span::styled(" GIT  ", Style::new().fg(th().title).add_modifier(Modifier::BOLD)),
            button,
            Span::styled(crate::leader::tip(" ^Space d"), Style::new().fg(th().muted)),
        ]));
        match app.git.get(&s.cwd) {
            Some(g) if g.is_repo => {
                let mut v = vec![Span::styled(format!("⎇ {}", g.branch), Style::new().fg(th().info).add_modifier(Modifier::BOLD))];
                if g.ahead > 0 {
                    v.push(Span::styled(format!(" ↑{}", g.ahead), Style::new().fg(th().ok)));
                }
                if g.behind > 0 {
                    v.push(Span::styled(format!(" ↓{}", g.behind), Style::new().fg(th().err)));
                }
                if g.upstream.is_none() {
                    v.push(Span::styled(" (no upstream)", Style::new().fg(th().muted)));
                }
                lines.push(Line::from([vec![Span::raw("  ")], v].concat()));
                let mut c = Vec::new();
                if g.staged > 0 {
                    c.push(Span::styled(format!("●{} staged ", g.staged), Style::new().fg(th().ok)));
                }
                if g.modified > 0 {
                    c.push(Span::styled(format!("✚{} modified ", g.modified), Style::new().fg(th().warn)));
                }
                if g.untracked > 0 {
                    c.push(Span::styled(format!("?{} new ", g.untracked), Style::new().fg(th().muted)));
                }
                if g.conflicts > 0 {
                    c.push(Span::styled(format!("!{} conflicts", g.conflicts), Style::new().fg(th().err)));
                }
                if c.is_empty() {
                    c.push(Span::styled("clean", Style::new().fg(th().ok)));
                }
                lines.push(Line::from([vec![Span::raw("  ")], c].concat()));
                if let Some((_, Some(pr))) = app.pr.get(&s.cwd) {
                    lines.push(Line::from(vec![
                        Span::raw("  "),
                        Span::styled(truncate(pr, w.saturating_sub(3)), Style::new().fg(th().accent)),
                    ]));
                }
                if g.worktrees.len() > 1 {
                    lines.push(Line::styled(format!("  worktrees ({})", g.worktrees.len()), Style::new().fg(th().muted)));
                    for (p, b) in g.worktrees.iter().take(6) {
                        let here = s.cwd.starts_with(p);
                        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        let name_w = (w.saturating_sub(6) / 2).max(8);
                        lines.push(Line::from(vec![
                            Span::styled(if here { "  ▸ " } else { "    " }, Style::new().fg(th().accent)),
                            Span::styled(
                                format!("{:<name_w$}", truncate_left(&name, name_w)),
                                Style::new().fg(if here { th().fg } else { th().muted }),
                            ),
                            Span::styled(
                                format!(" {}", truncate(b, w.saturating_sub(name_w + 5))),
                                Style::new().fg(th().muted),
                            ),
                        ]));
                    }
                }
                if !g.log.is_empty() {
                    lines.push(Line::styled("  recent", Style::new().fg(th().muted)));
                    for l in g.log.iter().take(5) {
                        let (hash, msg) = l.split_once(' ').unwrap_or((l, ""));
                        lines.push(Line::from(vec![
                            Span::styled(format!("   {hash} "), Style::new().fg(th().warn)),
                            Span::styled(truncate(msg, w.saturating_sub(hash.len() + 5)), Style::new().fg(th().fg)),
                        ]));
                    }
                }
            }
            Some(_) => lines.push(Line::styled("  not a git repository", Style::new().fg(th().muted))),
            None => lines.push(Line::styled("  …", Style::new().fg(th().muted))),
        }
        lines.push(Line::raw(""));
    }

    // MCP
    let dir = app.spaces.get(app.current_space).map(|s| s.dir.clone());
    if let Some(dir) = dir {
        let checking = app.mcp_checking.contains(&dir);
        lines.push(Line::from(vec![
            Span::styled(" MCP", Style::new().fg(th().title).add_modifier(Modifier::BOLD)),
            Span::styled(if checking { "  checking…" } else { "  (m: health)" }, Style::new().fg(th().muted)),
        ]));
        let health = app.mcp_health.get(&dir);
        let state_of = |name: &str| health.and_then(|h| h.iter().find(|m| m.name == name)).map(|m| m.state);
        let glyph = |state: Option<&str>| match state {
            Some("ok") => ("✓", th().ok),
            Some("fail") => ("✗", th().err),
            Some("auth") => ("!", th().warn),
            Some(_) => ("?", th().warn),
            None => ("·", th().muted),
        };
        let configured = app.mcp.get(&dir).cloned().unwrap_or_default();
        for m in &configured {
            let (g, c) = glyph(state_of(&m.name));
            lines.push(Line::from(vec![
                Span::styled(format!("  {g} "), Style::new().fg(c)),
                Span::styled(truncate(&m.name, w.saturating_sub(14)), Style::new().fg(th().fg)),
                Span::styled(format!(" {}", m.scope), Style::new().fg(th().muted)),
            ]));
        }
        if let Some(h) = health {
            for m in h.iter().filter(|m| !configured.iter().any(|c| c.name == m.name)) {
                let (g, c) = glyph(Some(m.state));
                lines.push(Line::from(vec![
                    Span::styled(format!("  {g} "), Style::new().fg(c)),
                    Span::styled(truncate(&m.name, w.saturating_sub(6)), Style::new().fg(th().fg)),
                ]));
            }
        }
        if configured.is_empty() && health.is_none() {
            lines.push(Line::styled("  none in config files", Style::new().fg(th().muted)));
        }
    }
    f.render_widget(Paragraph::new(lines), inner);
    button_rect
}

// ---------------------------------------------------------------------------------------------
// Status bar + overlays
// ---------------------------------------------------------------------------------------------

/// Clickable parts of the status bar.
struct StatusRegions {
    diff: Option<Rect>,
    menu: Option<Rect>,
    warning: Option<Rect>,
}

fn draw_status(f: &mut Frame, app: &App, area: Rect) -> StatusRegions {
    let mut spans = vec![Span::styled(" ◆ ccdeck ", Style::new().fg(th().on_accent).bg(th().title).add_modifier(Modifier::BOLD))];
    // Works with the mouse alone: the way in when no key reaches ccdeck (leader taken, no Cmd+K).
    let menu = Span::styled(" ☰ menu ", Style::new().fg(th().on_accent).bg(th().accent).add_modifier(Modifier::BOLD));
    let menu_rect = Rect { x: area.x + spans[0].width() as u16, y: area.y, width: menu.width() as u16, height: 1 };
    spans.push(menu);
    if let Some(sp) = app.spaces.get(app.current_space) {
        spans.push(Span::styled(format!(" {} {} ", app.current_space + 1, sp.name), Style::new().fg(th().fg).bg(th().surface)));
    }
    if let Some(s) = app.current_session() {
        spans.push(Span::styled(format!(" {} ", truncate(&s.title(), 30)), Style::new().fg(th().muted)));
    }
    let bx = area.x + spans.iter().map(|s| s.width() as u16).sum::<u16>();
    let button = diff_button(app);
    let button_rect = Rect { x: bx, y: area.y, width: button.width() as u16, height: 1 };
    spans.push(button);
    spans.push(Span::raw(" "));
    let waiting = app
        .sessions
        .iter()
        .filter(|s| s.attention && app.current != Some(s.id))
        .count();
    if waiting > 0 {
        spans.push(Span::styled(format!(" {waiting} need you "), Style::new().fg(th().on_accent).bg(th().warn)));
    }
    let hint = if app.scroll_mode {
        Span::styled(
            " SCROLL  j/k line · J/K 5 lines · u/d half page · esc done ",
            Style::new().fg(th().on_accent).bg(th().shell),
        )
    } else if app.leader {
        Span::styled(
            " LEADER  h/j/k/l focus · n new · o project · w worktree · r resume · e rename · d diff · u scroll · x close · s/i/z panes · f follow · t theme · p palette · ? keys ",
            Style::new().fg(th().on_accent).bg(th().accent),
        )
    } else if let Some((msg, _)) = &app.flash {
        Span::styled(format!(" {msg} "), Style::new().fg(th().warn))
    } else if app.leader_warning {
        Span::styled(
            " ⚠ macOS may keep Ctrl+Space for switching keyboard layouts: click to pick another leader key ",
            Style::new().fg(th().on_accent).bg(th().warn).add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(
            crate::leader::tip(if app.cmd_k {
                " ⌘K commands · ^Space leader · Alt+1-9 space · Alt+,/. session "
            } else {
                " ^Space p commands · ^Space leader · Alt+1-9 space · Alt+,/. session "
            }),
            Style::new().fg(th().muted),
        )
    };
    let is_warning = app.leader_warning && !app.scroll_mode && !app.leader && app.flash.is_none();
    let used: usize = spans.iter().map(|s| s.width()).sum();
    let pad = (area.width as usize).saturating_sub(used + hint.width());
    spans.push(Span::raw(" ".repeat(pad)));
    let hint_x = area.x + (used + pad) as u16;
    let hint_rect = Rect { x: hint_x, y: area.y, width: (hint.width() as u16).min(area.right().saturating_sub(hint_x)), height: 1 };
    spans.push(hint);
    f.render_widget(Paragraph::new(Line::from(spans)).style(Style::new().bg(th().crust)), area);
    let fits = |r: Rect| (r.right() <= area.right()).then_some(r);
    StatusRegions {
        diff: fits(button_rect),
        menu: fits(menu_rect),
        warning: (is_warning && hint_rect.width > 0).then_some(hint_rect),
    }
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let [r] = Layout::vertical([Constraint::Length(h.min(area.height))]).flex(Flex::Center).areas(area);
    let [r] = Layout::horizontal([Constraint::Length(w.min(area.width))]).flex(Flex::Center).areas(r);
    r
}

type ListRegion = Option<(Rect, usize)>;

/// Returns the popup's rectangle and, for lists, the list area and first item shown.
fn draw_overlay(f: &mut Frame, app: &App, area: Rect) -> Option<(Rect, ListRegion)> {
    let picked = |(popup, list): (Rect, (Rect, usize))| Some((popup, Some(list)));
    match &app.overlay {
        Overlay::None => None,
        Overlay::Palette { query, cursor } => picked(draw_palette(f, app, area, query, *cursor)),
        Overlay::Themes { cursor, original } => {
            let items: Vec<PickerRow> = theme::THEMES
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    let kind = if t.ansi.is_none() {
                        "your terminal's own colors"
                    } else if t.light {
                        "light"
                    } else {
                        "dark"
                    };
                    PickerRow {
                        label: t.name.to_string(),
                        detail: kind.to_string(),
                        hint: if i == *original { "current".into() } else { String::new() },
                        swatch: vec![t.claude_bg, t.claude, t.shell, t.accent, t.title, t.warn, t.err],
                    }
                })
                .collect();
            picked(draw_picker(f, area, " theme ", " ↑↓ preview · enter keep · esc revert ", None, "", &items, *cursor, ""))
        }
        Overlay::Rename { id, input } => {
            let auto = app.session(*id).map(|s| {
                s.term_title.clone().or_else(|| s.prompt_title.clone()).unwrap_or_else(|| format!("session {}", s.id))
            });
            let r = centered(area, 64, 5);
            f.render_widget(Clear, r);
            let block = pane_block(Line::from(" rename session ").fg(th().title), true)
                .title_bottom(Line::styled(" enter save · esc cancel ", Style::new().fg(th().muted)).right_aligned());
            let inner = block.inner(r);
            f.render_widget(block, r);
            let text = vec![
                input_line(input, "name"),
                Line::styled(
                    format!("   empty = automatic: {}", truncate(&auto.unwrap_or_default(), inner.width.saturating_sub(24) as usize)),
                    Style::new().fg(th().muted),
                ),
            ];
            f.render_widget(Paragraph::new(text), inner);
            Some((r, None))
        }
        Overlay::Projects { query, cursor, known } => {
            let rows = app.project_rows(query, known);
            let items: Vec<PickerRow> =
                rows.into_iter().map(|r| PickerRow::new(r.label, String::new(), r.detail)).collect();
            picked(draw_picker(
                f,
                area,
                " open project ",
                " ↑↓ move · tab complete · enter new session · esc close ",
                Some(query),
                "filter projects · / or ~ to browse paths",
                &items,
                *cursor,
                "no match — type a path starting with / or ~",
            ))
        }
        Overlay::Help => {
            let keys: &[(&str, &str)] = &[
                if app.cmd_k {
                    ("Cmd+K", "command palette (also Ctrl+Space p)")
                } else {
                    ("Ctrl+Space p", "command palette (this terminal doesn't send Cmd+K)")
                },
                ("Ctrl+Space", "leader, then one of:"),
                ("  h j k l", "focus pane (arrows work too)"),
                ("  . / ,", "next / previous session"),
                ("  1-9", "jump to space"),
                ("  n", "new Claude session in space"),
                ("  w", "new session in a git worktree (claude -w)"),
                ("  o", "new session in another project / any path"),
                ("  r", "resume a past session"),
                ("  e", "rename session"),
                ("  t", "theme (live preview)"),
                ("  x", "close session"),
                ("  s / i / b", "toggle shell / info / sidebar"),
                ("  z", "zoom Claude"),
                ("  f", "shell follows Claude's directory on/off"),
                ("  m", "check MCP server health"),
                ("  q", "quit"),
                ("  Ctrl+Space", "send Ctrl+Space to the pane"),
                ("Alt+1-9", "jump to space"),
                ("Alt+, Alt+.", "previous / next session"),
                ("Alt+Shift+HJKL", "focus pane"),
                ("Shift/Alt+PgUp/PgDn", "scroll half a page"),
                ("  u  (after leader)", "scroll mode: j/k line · u/d half page · esc done"),
                ("  d  (after leader)", "diff of Claude's directory (hunk, else git diff); again closes"),
                ("mouse", "wheel scrolls · click focuses / opens · drag selects + copies"),
                ("Shift+drag", "your terminal's own selection"),
                ("sidebar", "j/k move · Enter open · n w o r e x (x on empty space removes it)"),
            ];
            let lines: Vec<Line> = keys
                .iter()
                .map(|(k, v)| {
                    Line::from(vec![
                        Span::styled(format!(" {:<20}", crate::leader::tip(k)), Style::new().fg(th().accent)),
                        Span::styled(crate::leader::tip(v), Style::new().fg(th().fg)),
                    ])
                })
                .collect();
            // As wide as the longest row (+ borders and a margin), within the screen.
            let width = lines.iter().map(Line::width).max().unwrap_or(0) as u16 + 3;
            let r = centered(area, width, lines.len() as u16 + 2);
            f.render_widget(Clear, r);
            f.render_widget(Paragraph::new(lines).block(pane_block(Line::from(" keys ").fg(th().title), true)), r);
            Some((r, None))
        }
        Overlay::ConfirmClose(id) => {
            let title = app.session(*id).map(|s| s.title()).unwrap_or_default();
            Some((
                confirm(
                    f,
                    area,
                    &format!("Close \"{}\"?", truncate(&title, 40)),
                    "Stops claude + shell. The transcript stays; r resumes it.",
                ),
                None,
            ))
        }
        Overlay::LeaderPick { error } => Some((draw_leader_pick(f, area, error.as_deref()), None)),
        Overlay::ConfirmQuit => Some((
            confirm(
                f,
                area,
                &format!("Quit ccdeck and stop {} session(s)?", app.sessions.len()),
                "They come back, ready to resume, when ccdeck starts again.",
            ),
            None,
        )),
        Overlay::Resume { space, items, query, cursor } => {
            let rows: Vec<PickerRow> = crate::app::resume_matches(items, query)
                .into_iter()
                .map(|i| PickerRow::new(items[i].title.clone(), String::new(), history::ago(items[i].modified)))
                .collect();
            let name = app.spaces.get(*space).map(|s| s.name.clone()).unwrap_or_default();
            picked(draw_picker(
                f,
                area,
                &format!(" resume · {name} "),
                " ↑↓ move · enter resume · esc close ",
                Some(query),
                "filter past sessions",
                &rows,
                *cursor,
                "no matching session",
            ))
        }
    }
}

/// Row of a picker popup. `swatch` draws small color samples (theme picker).
struct PickerRow {
    label: String,
    detail: String,
    hint: String,
    swatch: Vec<Color>,
}

impl PickerRow {
    fn new(label: String, detail: String, hint: String) -> Self {
        PickerRow { label, detail, hint, swatch: Vec::new() }
    }
}

fn input_line(value: &str, placeholder: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(" › ", Style::new().fg(th().title).add_modifier(Modifier::BOLD)),
        Span::styled(value.to_string(), Style::new().fg(th().fg)),
        Span::styled("▏", Style::new().fg(th().accent)),
        Span::styled(if value.is_empty() { placeholder.to_string() } else { String::new() }, Style::new().fg(th().muted)),
    ])
}

fn draw_palette(f: &mut Frame, app: &App, area: Rect, query: &str, cursor: usize) -> (Rect, (Rect, usize)) {
    let items: Vec<PickerRow> =
        app.palette_matches(query).into_iter().map(|it| PickerRow::new(it.label, it.detail, it.hint)).collect();
    draw_picker(
        f,
        area,
        if app.cmd_k { " ⌘K commands " } else { " commands " },
        " ↑↓ move · enter run · esc close ",
        Some(query),
        "type to filter",
        &items,
        cursor,
        "no matching command",
    )
}

/// Input line + filtered list, used by the command palette and the project, theme and resume
/// pickers. Returns the popup and (list area, first item shown).
#[allow(clippy::too_many_arguments)]
fn draw_picker(
    f: &mut Frame,
    area: Rect,
    title: &str,
    footer: &str,
    query: Option<&str>,
    placeholder: &str,
    items: &[PickerRow],
    cursor: usize,
    empty: &str,
) -> (Rect, (Rect, usize)) {
    let width = 84.min(area.width.saturating_sub(4));
    let list_h = items.len().clamp(1, 14) as u16;
    let header: u16 = if query.is_some() { 2 } else { 0 };
    let height = (list_h + 2 + header).min(area.height.saturating_sub(2));
    let r = Rect {
        x: area.x + area.width.saturating_sub(width) / 2,
        y: area.y + (area.height / 6).min(area.height.saturating_sub(height)),
        width,
        height,
    };
    f.render_widget(Clear, r);
    let block = pane_block(Line::styled(title.to_string(), Style::new().fg(th().title).add_modifier(Modifier::BOLD)), true)
        .title_bottom(Line::styled(footer.to_string(), Style::new().fg(th().muted)).right_aligned());
    let inner = block.inner(r);
    f.render_widget(block, r);
    let w = inner.width as usize;

    let mut lines = match query {
        Some(q) => vec![input_line(q, placeholder), Line::styled("─".repeat(w), Style::new().fg(th().border))],
        None => Vec::new(),
    };
    if items.is_empty() {
        lines.push(Line::styled(format!("   {empty}"), Style::new().fg(th().muted)));
    }
    let visible = inner.height.saturating_sub(header) as usize;
    let start = cursor.saturating_sub(visible.saturating_sub(1));
    // Hints share one right-aligned column so swatches line up.
    let hint_col = items.iter().map(|r| r.hint.width()).max().unwrap_or(0);
    for (i, row) in items.iter().enumerate().skip(start).take(visible) {
        let selected = i == cursor;
        let hint = &format!("{:>hint_col$}", row.hint);
        let hint_w = hint_col;
        let swatch_w = if row.swatch.is_empty() { 0 } else { row.swatch.len() * 2 + 1 };
        let label = truncate(&row.label, w.saturating_sub(hint_w + swatch_w + 6));
        let detail_w = w.saturating_sub(label.width() + hint_w + swatch_w + 7);
        let detail = if row.detail.is_empty() || detail_w < 6 { String::new() } else { truncate(&row.detail, detail_w) };
        let pad = w.saturating_sub(
            3 + label.width() + if detail.is_empty() { 0 } else { detail.width() + 2 } + swatch_w + hint_w + 1,
        );
        let mut spans = vec![
            Span::styled(if selected { " ▌ " } else { "   " }, Style::new().fg(th().accent)),
            Span::styled(label, Style::new().fg(th().fg).add_modifier(if selected { Modifier::BOLD } else { Modifier::empty() })),
            Span::styled(if detail.is_empty() { String::new() } else { format!("  {detail}") }, Style::new().fg(th().muted)),
            Span::raw(" ".repeat(pad)),
        ];
        for c in &row.swatch {
            spans.push(Span::styled("██", Style::new().fg(*c)));
        }
        if !row.swatch.is_empty() {
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled(hint.clone(), Style::new().fg(if selected { th().accent } else { th().muted })));
        let line = Line::from(spans);
        lines.push(if selected { line.style(Style::new().bg(th().surface)) } else { line });
    }
    f.render_widget(Paragraph::new(lines), inner);
    let list = Rect { y: inner.y + header, height: inner.height.saturating_sub(header), ..inner };
    (r, (list, start))
}

fn draw_leader_pick(f: &mut Frame, area: Rect, error: Option<&str>) -> Rect {
    let current = crate::leader::current().label();
    let key = |k: &str| Span::styled(k.to_string(), Style::new().fg(th().accent));
    let mut text = vec![
        Line::styled("Press the key to use as leader", Style::new().fg(th().fg).add_modifier(Modifier::BOLD)),
        Line::from(vec![Span::raw("now: "), key(&current)]),
        Line::raw(""),
        Line::raw("Ctrl or Alt + a key, or an F key. Ctrl+Space is the default, but"),
        Line::raw("macOS may use it to switch keyboard layouts."),
        Line::from(vec![Span::raw("Try "), key("Ctrl+]"), Span::raw(", "), key("Ctrl+\\"), Span::raw(" or "), key("F12"), Span::raw(".")]),
        Line::raw(""),
        Line::from(vec![key("Backspace"), Span::raw(" reset to Ctrl+Space   "), key("Esc"), Span::raw(" cancel")]),
    ];
    if let Some(e) = error {
        text.push(Line::raw(""));
        text.push(Line::styled(e.to_string(), Style::new().fg(th().warn)));
    }
    let r = centered(area, 70, text.len() as u16 + 2);
    f.render_widget(Clear, r);
    f.render_widget(
        Paragraph::new(text)
            .style(Style::new().fg(th().muted))
            .wrap(Wrap { trim: true })
            .block(pane_block(Line::from(" leader key ").fg(th().title), true)),
        r,
    );
    r
}

fn confirm(f: &mut Frame, area: Rect, question: &str, detail: &str) -> Rect {
    let r = centered(area, 64, 6);
    f.render_widget(Clear, r);
    let text = vec![
        Line::styled(question.to_string(), Style::new().fg(th().fg).add_modifier(Modifier::BOLD)),
        Line::styled(detail.to_string(), Style::new().fg(th().muted)),
        Line::raw(""),
        Line::from(vec![Span::styled("y", Style::new().fg(th().ok)), Span::raw(" yes   "), Span::styled("any key", Style::new().fg(th().muted)), Span::raw(" no")]),
    ];
    f.render_widget(
        Paragraph::new(text).wrap(Wrap { trim: true }).block(pane_block(Line::from(" confirm ").fg(th().warn), true)),
        r,
    );
    r
}
