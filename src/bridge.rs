//! Glue between ccdeck and the Claude Code processes it hosts.
//!
//! * `ccdeck hook` – registered for Claude Code hook events; appends one JSON line per event
//!   to `<state>/sessions/<pane>.events.jsonl` (append-only, so concurrent hooks never race).
//! * `ccdeck statusline` – registered as the status line; snapshots the payload to
//!   `<pane>.status.json`, then runs the user's own status line command.
//! * `prepare()` – writes the `--settings` file and the zsh integration, and cleans the
//!   environment inherited by child processes.

use std::{
    collections::HashMap,
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use serde_json::{json, Value};

pub const PANE_ENV: &str = "CCDECK_PANE";
const ORIG_STATUSLINE_ENV: &str = "CCDECK_ORIG_STATUSLINE";

pub fn home() -> PathBuf {
    env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

pub fn state_dir() -> PathBuf {
    env::var_os("CCDECK_STATE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".cache/ccdeck"))
}

fn sessions_dir() -> PathBuf {
    state_dir().join("sessions")
}

pub fn events_path(key: &str) -> PathBuf {
    sessions_dir().join(format!("{key}.events.jsonl"))
}

pub fn status_path(key: &str) -> PathBuf {
    sessions_dir().join(format!("{key}.status.json"))
}

pub fn cwd_path(key: &str) -> PathBuf {
    sessions_dir().join(format!("{key}.cwd"))
}

pub fn settings_path() -> PathBuf {
    state_dir().join("settings.json")
}

pub fn zsh_dir() -> PathBuf {
    state_dir().join("zsh")
}

fn fish_integration_path() -> PathBuf {
    state_dir().join("fish").join("ccdeck.fish")
}

/// The session shell, as far as following Claude's directory goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellKind {
    Zsh,
    Fish,
    Other,
}

impl ShellKind {
    pub fn of(shell: &str) -> Self {
        match Path::new(shell).file_name().and_then(|n| n.to_str()) {
            Some("zsh") => Self::Zsh,
            Some("fish") => Self::Fish,
            _ => Self::Other,
        }
    }

    /// Whether ccdeck's integration is loaded, so the shell follows Claude and handles SIGUSR1.
    /// Never signal any other shell: SIGUSR1's default action terminates it (bash, fish, sh…).
    pub fn follows(self) -> bool {
        self != Self::Other
    }

    /// Arguments that start an interactive login shell with ccdeck's integration loaded.
    /// zsh gets it through ZDOTDIR (see `shell_env`), fish through `--init-command`, which runs
    /// after the user's config.fish.
    pub fn args(self) -> Vec<String> {
        match self {
            Self::Fish => vec![
                "-l".into(),
                "-C".into(),
                format!("source {}", fish_quote(&fish_integration_path().to_string_lossy())),
            ],
            Self::Zsh | Self::Other => vec!["-l".into()],
        }
    }
}

fn titles_path() -> PathBuf {
    state_dir().join("titles.json")
}

/// Session names given in ccdeck, keyed by Claude session id.
pub fn load_titles() -> HashMap<String, String> {
    fs::read_to_string(titles_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_titles(titles: &HashMap<String, String>) {
    let path = titles_path();
    let tmp = path.with_extension("tmp");
    if let Ok(bytes) = serde_json::to_vec_pretty(titles) {
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
}

pub fn remove_session_files(key: &str) {
    for p in [events_path(key), status_path(key), cwd_path(key)] {
        let _ = fs::remove_file(p);
    }
}

fn now_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Single-quote for fish, where `\` and `'` are escaped with a backslash inside single quotes.
fn fish_quote(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}

fn truncate(s: &str, max: usize) -> String {
    let line = s.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    if line.chars().count() <= max {
        line.to_string()
    } else {
        let mut out: String = line.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

// ---------------------------------------------------------------------------------------------
// `ccdeck hook`
// ---------------------------------------------------------------------------------------------

pub fn run_hook() -> Result<()> {
    // Never print anything on stdout: for some events Claude Code feeds stdout back into the
    // conversation. Always exit 0 so ccdeck can never block Claude.
    let Ok(key) = env::var(PANE_ENV) else { return Ok(()) };
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).ok();
    let v: Value = serde_json::from_str(&input).unwrap_or(Value::Null);
    let event = v["hook_event_name"].as_str().unwrap_or("").to_string();

    let mut out = json!({
        "t": now_ms() as u64,
        "e": event,
        "sid": v["session_id"],
        "cwd": v["cwd"],
    });
    match event.as_str() {
        "PreToolUse" | "PermissionRequest" => out["tool"] = v["tool_name"].clone(),
        "PostToolUse" => {
            out["tool"] = v["tool_name"].clone();
            if v["tool_name"] == "Bash" {
                let cmd = v["tool_input"]["command"].as_str().unwrap_or("");
                let cwd = v["cwd"].as_str().unwrap_or("");
                if let Some(p) = parse_worktree_add(cmd, Path::new(cwd)) {
                    out["worktree"] = json!(p.to_string_lossy());
                }
            }
        }
        "Notification" => {
            out["msg"] = json!(truncate(v["message"].as_str().unwrap_or(""), 160));
            out["ntype"] = v["notification_type"].clone();
        }
        "UserPromptSubmit" => out["prompt"] = json!(truncate(v["prompt"].as_str().unwrap_or(""), 80)),
        "CwdChanged" => out["new_cwd"] = v["new_cwd"].clone(),
        "SessionStart" => out["source"] = v["source"].clone(),
        _ => {}
    }

    let path = events_path(&key);
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let mut line = serde_json::to_vec(&out)?;
    line.push(b'\n');
    // One write() on an O_APPEND file: concurrent hooks interleave whole lines.
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(&line);
    }
    Ok(())
}

/// Best effort: find the path argument of `git worktree add` inside a shell command line.
pub fn parse_worktree_add(cmd: &str, cwd: &Path) -> Option<PathBuf> {
    let idx = cmd.find("worktree add")?;
    let rest = &cmd[idx + "worktree add".len()..];
    let with_value = ["-b", "-B", "--reason", "--orphan"];
    let mut skip_next = false;
    for tok in rest.split_whitespace() {
        if matches!(tok, "&&" | "||" | ";" | "|") {
            break;
        }
        if skip_next {
            skip_next = false;
            continue;
        }
        if with_value.contains(&tok) {
            skip_next = true;
            continue;
        }
        if tok.starts_with('-') {
            continue;
        }
        let tok = tok.trim_matches(|c| c == '"' || c == '\'').trim_end_matches(';');
        if tok.is_empty() {
            return None;
        }
        let p = PathBuf::from(tok.replacen('~', &home().to_string_lossy(), 1));
        let p = if p.is_absolute() { p } else { cwd.join(p) };
        return Some(p.canonicalize().unwrap_or_else(|_| normalize(&p)));
    }
    None
}

/// Resolve `.` and `..` without touching the filesystem.
fn normalize(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// `ccdeck statusline`
// ---------------------------------------------------------------------------------------------

pub fn run_statusline() -> Result<()> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).ok();

    if let Ok(key) = env::var(PANE_ENV) {
        let path = status_path(&key);
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let tmp = path.with_extension(format!("tmp{}", std::process::id()));
        if fs::write(&tmp, &input).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }

    match env::var(ORIG_STATUSLINE_ENV) {
        Ok(cmd) if !cmd.trim().is_empty() => {
            let mut child = Command::new("/bin/sh")
                .arg("-c")
                .arg(&cmd)
                .stdin(Stdio::piped())
                .stdout(Stdio::inherit())
                .stderr(Stdio::null())
                .spawn()?;
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(input.as_bytes());
            }
            let _ = child.wait();
        }
        _ => {
            let v: Value = serde_json::from_str(&input).unwrap_or(Value::Null);
            let model = v["model"]["display_name"].as_str().unwrap_or("claude");
            match v["context_window"]["used_percentage"].as_f64() {
                Some(p) => println!("{model} · ctx {p:.0}%"),
                None => println!("{model}"),
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Startup preparation
// ---------------------------------------------------------------------------------------------

pub struct Prepared {
    pub settings: PathBuf,
    pub claude_bin: String,
}

pub fn prepare() -> Result<Prepared> {
    let state = state_dir();
    fs::create_dir_all(sessions_dir()).with_context(|| format!("create {}", state.display()))?;

    // Absolute, but symlinks kept: under Homebrew this stays `/opt/homebrew/bin/ccdeck` instead
    // of the versioned Cellar path, which `brew upgrade` deletes under running Claude sessions.
    let exe = std::path::absolute(env::current_exe()?)?;
    let exe_q = shell_quote(&exe.to_string_lossy());
    let hook_cmd = format!("{exe_q} hook");

    // Keep the user's own status line: ccdeck's wrapper snapshots the payload, then runs it.
    let user_settings: Value = fs::read_to_string(home().join(".claude/settings.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    let mut status_line = json!({ "type": "command", "padding": 0 });
    if let Some(obj) = user_settings["statusLine"].as_object() {
        if obj.get("type").and_then(Value::as_str) == Some("command") {
            if let Some(cmd) = obj.get("command").and_then(Value::as_str) {
                env::set_var(ORIG_STATUSLINE_ENV, cmd);
            }
            for (k, val) in obj {
                status_line[k] = val.clone();
            }
        }
    }
    status_line["command"] = json!(format!("{exe_q} statusline"));

    let hook = |matcher: Option<&str>| {
        let mut entry = json!({ "hooks": [{ "type": "command", "command": hook_cmd, "timeout": 5 }] });
        if let Some(m) = matcher {
            entry["matcher"] = json!(m);
        }
        json!([entry])
    };
    let settings = json!({
        "hooks": {
            "SessionStart": hook(None),
            "UserPromptSubmit": hook(None),
            "PreToolUse": hook(Some("*")),
            "PostToolUse": hook(Some("*")),
            "PermissionRequest": hook(Some("*")),
            "Notification": hook(None),
            "Stop": hook(None),
            "SessionEnd": hook(None),
            "CwdChanged": hook(None),
        },
        "statusLine": status_line,
    });
    let settings_file = settings_path();
    fs::write(&settings_file, serde_json::to_vec_pretty(&settings)?)?;

    write_zsh_integration()?;
    write_fish_integration()?;
    sweep_stale_sessions();
    sanitize_env();

    let claude_bin = which("claude").unwrap_or_else(|| "claude".into());
    Ok(Prepared { settings: settings_file, claude_bin })
}

/// State files are named `<ccdeck pid>-<session>`; drop those of ccdeck processes that are gone.
/// (A closing Claude's SessionEnd hook can re-create a file after ccdeck removed it.)
fn sweep_stale_sessions() {
    let Ok(entries) = fs::read_dir(sessions_dir()) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(pid) = name.split('-').next().and_then(|p| p.parse::<libc::pid_t>().ok()) else { continue };
        let alive = unsafe { libc::kill(pid, 0) } == 0
            || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
        if !alive {
            let _ = fs::remove_file(e.path());
        }
    }
}

pub fn which(bin: &str) -> Option<String> {
    let path = env::var_os("PATH")?;
    env::split_paths(&path)
        .map(|d| d.join(bin))
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
}

/// Child processes run inside ccdeck's emulator, not the outer terminal / multiplexer:
/// do not let them believe otherwise.
fn sanitize_env() {
    let drop_prefixes = ["HERDR_", "ZELLIJ", "GHOSTTY_SURFACE", "KITTY_", "WEZTERM_", "ITERM_"];
    let drop_exact = [
        "TMUX", "TMUX_PANE", "TERMINFO", "TERM_SESSION_ID", "STY", "WINDOWID",
        // Markers of a parent Claude Code session (when ccdeck is launched from inside one).
        "CLAUDECODE", "CLAUDE_PID", "CLAUDE_EFFORT", "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_CODE_EXECPATH",
        "CLAUDE_CODE_SESSION_ID", "CLAUDE_CODE_SESSION_ATTENDED", "CLAUDE_CODE_CHILD_SESSION",
        "CLAUDE_CODE_CHILD_NOTES_DIR", "CLAUDE_CODE_MESSAGING_SOCKET", "CLAUDE_CODE_MESSAGING_TOKEN",
    ];
    for (k, _) in env::vars_os() {
        let k = k.to_string_lossy().into_owned();
        if drop_exact.contains(&k.as_str()) || drop_prefixes.iter().any(|p| k.starts_with(p)) {
            env::remove_var(&k);
        }
    }
    env::set_var("TERM", "xterm-256color");
    env::set_var("COLORTERM", "truecolor");
    env::set_var("TERM_PROGRAM", "ccdeck");
    env::set_var("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
}

/// zsh shell integration, injected through ZDOTDIR without touching the user's dotfiles
/// (the same trick Ghostty / kitty use). It makes the shell follow Claude's working directory:
/// ccdeck writes the target dir into `$CCDECK_CWD_FILE`, then sends SIGUSR1 when the shell sits
/// at its prompt. A busy shell picks the change up at its next prompt (precmd).
fn write_zsh_integration() -> Result<()> {
    let dir = zsh_dir();
    fs::create_dir_all(&dir)?;
    let integration = dir.join("ccdeck.zsh");
    fs::write(
        dir.join(".zshenv"),
        format!(
            r#"# ccdeck bootstrap: restore the user's ZDOTDIR, load their .zshenv, then the integration.
if [[ -n ${{CCDECK_USER_ZDOTDIR-}} ]]; then export ZDOTDIR=$CCDECK_USER_ZDOTDIR; else unset ZDOTDIR; fi
[[ -r ${{ZDOTDIR:-$HOME}}/.zshenv ]] && builtin source ${{ZDOTDIR:-$HOME}}/.zshenv
[[ -o interactive ]] && builtin source {}
"#,
            shell_quote(&integration.to_string_lossy())
        ),
    )?;
    fs::write(
        &integration,
        r#"# ccdeck: follow Claude Code's working directory.
_ccdeck_follow() {
  [[ -n ${CCDECK_CWD_FILE-} && -r $CCDECK_CWD_FILE ]] || return 0
  local d
  d=$(<"$CCDECK_CWD_FILE") || return 0
  [[ -n $d && $d != ${_ccdeck_last-} ]] || return 0
  _ccdeck_last=$d
  [[ -d $d && $d != $PWD ]] || return 0
  builtin cd -- "$d" && return 10
  return 0
}
TRAPUSR1() {
  _ccdeck_follow
  if (( $? == 10 )) && zle; then
    local f
    for f in $precmd_functions; do [[ $f == _ccdeck_follow ]] || $f; done
    zle reset-prompt
  fi
  return 0
}
_ccdeck_precmd() { _ccdeck_follow; return 0 }
autoload -Uz add-zsh-hook
add-zsh-hook precmd _ccdeck_precmd
"#,
    )?;
    Ok(())
}

/// fish version of the zsh integration above, sourced through `fish -C` (see `ShellKind::args`).
/// Signal handlers run while fish waits at its prompt; `fish_prompt` fires before each prompt.
fn write_fish_integration() -> Result<()> {
    let path = fish_integration_path();
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(
        &path,
        r#"# ccdeck: follow Claude Code's working directory.
status is-interactive; or exit
function __ccdeck_follow
    set -q CCDECK_CWD_FILE; and test -r "$CCDECK_CWD_FILE"; or return 1
    set -l d (command cat -- "$CCDECK_CWD_FILE" 2>/dev/null)
    test -n "$d"; and test "$d" != "$__ccdeck_last"; or return 1
    set -g __ccdeck_last "$d"
    test -d "$d"; and test "$d" != "$PWD"; or return 1
    builtin cd -- "$d"
end
function __ccdeck_on_usr1 --on-signal SIGUSR1
    __ccdeck_follow; and commandline -f repaint
end
function __ccdeck_on_prompt --on-event fish_prompt
    __ccdeck_follow
end
"#,
    )?;
    Ok(())
}

/// Environment for a session's shell pane.
pub fn shell_env(key: &str, shell: &str) -> Vec<(String, String)> {
    let mut env = vec![
        (PANE_ENV.to_string(), key.to_string()),
        ("CCDECK_CWD_FILE".to_string(), cwd_path(key).to_string_lossy().into_owned()),
    ];
    if ShellKind::of(shell) == ShellKind::Zsh {
        let user_zdotdir = env::var("ZDOTDIR").unwrap_or_default();
        env.push(("CCDECK_USER_ZDOTDIR".into(), user_zdotdir));
        env.push(("ZDOTDIR".into(), zsh_dir().to_string_lossy().into_owned()));
    }
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_kinds() {
        assert_eq!(ShellKind::of("/bin/zsh"), ShellKind::Zsh);
        assert_eq!(ShellKind::of("/opt/homebrew/bin/fish"), ShellKind::Fish);
        assert_eq!(ShellKind::of("fish"), ShellKind::Fish);
        assert_eq!(ShellKind::of("/bin/bash"), ShellKind::Other);
        assert_eq!(ShellKind::of("/usr/local/bin/nu"), ShellKind::Other);
        assert!(!ShellKind::Other.follows(), "SIGUSR1 kills shells without the integration");
        assert_eq!(ShellKind::Other.args(), ["-l"]);
        assert_eq!(ShellKind::Fish.args()[..2], ["-l", "-C"]);
    }

    #[test]
    fn fish_quoting() {
        assert_eq!(fish_quote("/a b/c"), "'/a b/c'");
        assert_eq!(fish_quote("it's"), r"'it\'s'");
        assert_eq!(fish_quote(r"a\b"), r"'a\\b'");
    }

    #[test]
    fn worktree_add_parsing() {
        let cwd = Path::new("/repo");
        assert_eq!(
            parse_worktree_add("git worktree add -b feat/x ../wt-x main", cwd),
            Some(PathBuf::from("/wt-x"))
        );
        assert_eq!(
            parse_worktree_add("cd /r && git -C /r worktree add /abs/wt && ls", cwd),
            Some(PathBuf::from("/abs/wt"))
        );
        assert_eq!(parse_worktree_add("git worktree list", cwd), None);
    }
}
