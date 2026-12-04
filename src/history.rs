//! Past Claude Code sessions for a directory, read from `~/.claude/projects/<encoded-dir>/`.

use std::{
    fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    time::SystemTime,
};

use serde_json::Value;

use crate::bridge::home;

#[derive(Clone, Debug)]
pub struct Project {
    pub path: PathBuf,
    pub last: Option<SystemTime>,
}

/// Every directory Claude Code has been used in (the `projects` keys of `~/.claude.json`),
/// most recently active first. Worktrees made by `claude -w` are left out.
pub fn known_projects() -> Vec<Project> {
    let cfg: Value = fs::read_to_string(home().join(".claude.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    let mut out: Vec<Project> = cfg["projects"]
        .as_object()
        .map(|o| {
            o.keys()
                .filter(|k| !k.contains("/.claude/worktrees/"))
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
                .map(|path| Project { last: last_activity(&path), path })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by_key(|p| std::cmp::Reverse(p.last));
    out
}

fn last_activity(dir: &Path) -> Option<SystemTime> {
    fs::read_dir(project_dir(dir))
        .ok()?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|e| e.metadata().ok()?.modified().ok())
        .max()
}

#[derive(Clone, Debug)]
pub struct PastSession {
    pub sid: String,
    pub title: String,
    pub modified: SystemTime,
}

/// Claude Code names a project's folder after its path with every non-alphanumeric
/// character replaced by '-'.
pub fn project_dir(dir: &Path) -> PathBuf {
    let encoded: String = dir
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    home().join(".claude/projects").join(encoded)
}

pub fn list(dir: &Path, limit: usize) -> Vec<PastSession> {
    let Ok(entries) = fs::read_dir(project_dir(dir)) else { return Vec::new() };
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|p| Some((fs::metadata(&p).ok()?.modified().ok()?, p)))
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    files
        .into_iter()
        .take(limit)
        .filter_map(|(modified, path)| {
            let sid = path.file_stem()?.to_string_lossy().into_owned();
            let title = title_of(&path)?;
            Some(PastSession { sid, title, modified })
        })
        .collect()
}

/// Session title: explicit title or summary if present, else the first real user prompt.
fn title_of(path: &Path) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let reader = BufReader::new(file.take(512 * 1024));
    let mut first_prompt: Option<String> = None;
    for line in reader.lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        match v["type"].as_str() {
            Some("custom-title") => {
                if let Some(t) = v["customTitle"].as_str() {
                    return Some(clean(t));
                }
            }
            Some("summary") => {
                if let Some(t) = v["summary"].as_str() {
                    return Some(clean(t));
                }
            }
            Some("user") if first_prompt.is_none() && v["isMeta"].as_bool() != Some(true) => {
                let content = &v["message"]["content"];
                let text = match content {
                    Value::String(s) => Some(s.as_str()),
                    Value::Array(items) => items
                        .iter()
                        .find(|i| i["type"] == "text")
                        .and_then(|i| i["text"].as_str()),
                    _ => None,
                };
                if let Some(t) = text {
                    let t = t.trim();
                    if !t.is_empty() && !t.starts_with('<') {
                        first_prompt = Some(clean(t));
                    }
                }
            }
            _ => {}
        }
    }
    first_prompt
}

fn clean(s: &str) -> String {
    let line = s.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    line.chars().take(90).collect()
}

/// Where to run `claude --resume <sid>`: the directory whose project folder holds the
/// transcript, trying `candidates` first. None when there is no transcript at all (the
/// session never got a prompt), so the id is still free for `--session-id`.
pub fn resume_dir(sid: &str, candidates: &[PathBuf]) -> Option<PathBuf> {
    let file = format!("{sid}.jsonl");
    if let Some(d) = candidates.iter().find(|d| d.is_dir() && project_dir(d).join(&file).is_file()) {
        return Some(d.clone());
    }
    // Recorded elsewhere, e.g. in a worktree: use the directory the transcript names.
    let path = fs::read_dir(home().join(".claude/projects"))
        .ok()?
        .flatten()
        .map(|e| e.path().join(&file))
        .find(|p| p.is_file())?;
    let recorded = transcript_cwd(&path).filter(|d| d.is_dir() && project_dir(d).join(&file) == path);
    Some(recorded.or_else(|| candidates.last().cloned()).unwrap_or_default())
}

/// The working directory a transcript was recorded in (its first `cwd` field).
fn transcript_cwd(path: &Path) -> Option<PathBuf> {
    let reader = BufReader::new(fs::File::open(path).ok()?);
    reader.lines().map_while(Result::ok).take(200).find_map(|line| {
        let v: Value = serde_json::from_str(&line).ok()?;
        v["cwd"].as_str().map(PathBuf::from)
    })
}

/// "just now", "5m ago", "2d ago".
pub fn ago(t: SystemTime) -> String {
    match age(t).as_str() {
        "now" => "just now".into(),
        a => format!("{a} ago"),
    }
}

pub fn age(t: SystemTime) -> String {
    let secs = SystemTime::now().duration_since(t).map(|d| d.as_secs()).unwrap_or(0);
    match secs {
        0..=59 => "now".into(),
        60..=3599 => format!("{}m", secs / 60),
        3600..=86_399 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86_400),
    }
}
