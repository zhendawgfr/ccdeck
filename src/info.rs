//! Data for the right-hand info panel: git state, pull request, MCP servers.
//! Everything here blocks, so callers run it on a background thread.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde_json::Value;

use crate::bridge::home;

#[derive(Default, Clone, Debug)]
pub struct GitInfo {
    pub is_repo: bool,
    pub branch: String,
    pub upstream: Option<String>,
    pub ahead: i64,
    pub behind: i64,
    pub staged: usize,
    pub modified: usize,
    pub untracked: usize,
    pub conflicts: usize,
    pub log: Vec<String>,
    pub worktrees: Vec<(PathBuf, String)>,
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn git_info(dir: &Path) -> GitInfo {
    let mut info = GitInfo::default();
    let Some(status) = git(dir, &["status", "--porcelain=v2", "--branch"]) else { return info };
    info.is_repo = true;
    for line in status.lines() {
        if let Some(head) = line.strip_prefix("# branch.head ") {
            info.branch = head.to_string();
        } else if let Some(up) = line.strip_prefix("# branch.upstream ") {
            info.upstream = Some(up.to_string());
        } else if let Some(ab) = line.strip_prefix("# branch.ab ") {
            let mut it = ab.split_whitespace();
            info.ahead = it.next().and_then(|a| a.parse().ok()).unwrap_or(0);
            info.behind = it.next().and_then(|b| b.trim_start_matches('-').parse().ok()).unwrap_or(0);
        } else if line.starts_with("1 ") || line.starts_with("2 ") {
            let xy = line.as_bytes().get(2..4).unwrap_or(b"..");
            info.staged += (xy[0] != b'.') as usize;
            info.modified += (xy[1] != b'.') as usize;
        } else if line.starts_with("u ") {
            info.conflicts += 1;
        } else if line.starts_with("? ") {
            info.untracked += 1;
        }
    }
    info.log = git(dir, &["log", "--oneline", "--no-decorate", "--no-color", "-n", "6"])
        .map(|s| s.lines().map(str::to_string).collect())
        .unwrap_or_default();
    if let Some(wt) = git(dir, &["worktree", "list", "--porcelain"]) {
        let mut path: Option<PathBuf> = None;
        for line in wt.lines() {
            if let Some(p) = line.strip_prefix("worktree ") {
                path = Some(PathBuf::from(p));
            } else if let Some(b) = line.strip_prefix("branch ") {
                if let Some(p) = path.take() {
                    info.worktrees.push((p, b.trim_start_matches("refs/heads/").to_string()));
                }
            } else if line == "detached" {
                if let Some(p) = path.take() {
                    info.worktrees.push((p, "(detached)".into()));
                }
            }
        }
    }
    info
}

/// `#123 OPEN title`, via the GitHub CLI. None when there is no PR or gh is unavailable.
pub fn pr_info(dir: &Path) -> Option<String> {
    let out = Command::new("gh")
        .current_dir(dir)
        .args(["pr", "view", "--json", "number,state,title,isDraft"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let v: Value = serde_json::from_slice(&out.stdout).ok()?;
    let state = if v["isDraft"].as_bool() == Some(true) { "DRAFT" } else { v["state"].as_str()? };
    Some(format!("#{} {} {}", v["number"], state, v["title"].as_str().unwrap_or("")))
}

#[derive(Clone, Debug)]
pub struct McpEntry {
    pub name: String,
    pub scope: &'static str,
}

/// MCP servers configured for `dir`, from Claude Code's config files.
/// (Plugin and claude.ai connectors are not listed there; `claude mcp list` shows those.)
pub fn mcp_config(dir: &Path) -> Vec<McpEntry> {
    let mut out = Vec::new();
    let mut push = |v: &Value, scope: &'static str| {
        if let Some(obj) = v.as_object() {
            for name in obj.keys() {
                out.push(McpEntry { name: name.clone(), scope });
            }
        }
    };
    if let Some(cfg) = fs::read_to_string(home().join(".claude.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
    {
        push(&cfg["mcpServers"], "user");
        push(&cfg["projects"][dir.to_string_lossy().as_ref()]["mcpServers"], "local");
    }
    if let Some(proj) = fs::read_to_string(dir.join(".mcp.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
    {
        push(&proj["mcpServers"], "project");
    }
    out
}

#[derive(Clone, Debug)]
pub struct McpStatus {
    pub name: String,
    /// "ok", "fail", "auth" or "?"
    pub state: &'static str,
}

/// Runs `claude mcp list` (slow: it connects to every server).
pub fn mcp_health(claude_bin: &str, dir: &Path) -> Vec<McpStatus> {
    let Ok(out) = Command::new(claude_bin)
        .current_dir(dir)
        .args(["mcp", "list"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            // Server rows look like `name: <command or url> - ✓ Connected`.
            let (name, rest) = line.split_once(": ")?;
            let (_, tail) = rest.rsplit_once(" - ")?;
            let state = if tail.contains('✓') {
                "ok"
            } else if tail.contains('✗') {
                "fail"
            } else if tail.to_lowercase().contains("auth") {
                "auth"
            } else {
                "?"
            };
            Some(McpStatus { name: name.trim().to_string(), state })
        })
        .collect()
}
