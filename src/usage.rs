//! `brood usage`: what a session and its agents cost in tokens, from the transcripts.

use crate::transcript::{self, Usage};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// A label for an agent: its name (teammates), else its description, else its id; plus its type.
pub fn agent_label(meta: &Path, id: &str) -> (String, String) {
    let m: Value = std::fs::read_to_string(meta)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let pick = |k: &str| m[k].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    (
        pick("name")
            .or_else(|| pick("description"))
            .unwrap_or_else(|| id.to_owned()),
        pick("agentType").unwrap_or_default(),
    )
}

/// `1234` -> `1.2k`, `2500000` -> `2.5M`.
pub fn tokens(n: u64) -> String {
    match n {
        0..1000 => n.to_string(),
        1000..1_000_000 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

/// Model names without the `claude-` prefix, comma separated.
pub fn models(u: &Usage) -> String {
    let m: Vec<&str> = u
        .models
        .iter()
        .map(|m| m.strip_prefix("claude-").unwrap_or(m))
        .collect();
    m.join(",")
}

fn claude_dir() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".claude")))
        .unwrap_or_default()
}

/// The transcript to report on: the named session, else `$CLAUDE_CODE_SESSION_ID`, else the
/// most recent session of the project that `cwd` belongs to.
fn pick_session(
    projects: &Path,
    arg: Option<&str>,
    env_session: Option<&str>,
    cwd: &Path,
) -> Result<PathBuf, String> {
    let find = |id: &str| -> Option<PathBuf> {
        std::fs::read_dir(projects)
            .ok()?
            .flatten()
            .map(|e| e.path().join(format!("{id}.jsonl")))
            .find(|p| p.is_file())
    };
    if let Some(id) = arg {
        let id = id.trim_end_matches(".jsonl");
        return find(id).ok_or_else(|| format!("no session {id} under {}", projects.display()));
    }
    if let Some(p) = env_session.filter(|s| !s.is_empty()).and_then(find) {
        return Ok(p);
    }
    // Claude Code names a project dir after its path, every non-alphanumeric char as `-`.
    let name: String = cwd
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let dir = projects.join(&name);
    let newest = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .max();
    newest
        .map(|(_, p)| p)
        .ok_or_else(|| format!("no sessions found in {}", dir.display()))
}

struct Row {
    label: String,
    kind: String,
    usage: Usage,
}

/// The coordinator's row first, then agents by total cache read, descending.
fn rows(session: &Path) -> Vec<Row> {
    let mut out = vec![];
    if let Some(usage) = transcript::usage(session) {
        out.push(Row {
            label: "coordinator".into(),
            kind: String::new(),
            usage,
        });
    }
    let dir = session.with_extension("").join("subagents");
    let mut agents = vec![];
    for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(id) = name
            .strip_prefix("agent-")
            .and_then(|n| n.strip_suffix(".jsonl"))
        else {
            continue;
        };
        let Some(usage) = transcript::usage(e.path()) else {
            eprintln!("brood usage: cannot read {name}, skipped");
            continue;
        };
        let (label, kind) = agent_label(&dir.join(format!("agent-{id}.meta.json")), id);
        agents.push(Row { label, kind, usage });
    }
    agents.sort_by_key(|a| std::cmp::Reverse(a.usage.cache_read));
    out.extend(agents);
    out
}

fn cut(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_owned()
    } else {
        format!("{}…", s.chars().take(n - 1).collect::<String>())
    }
}

fn table(rows: &[Row]) -> String {
    let head = [
        "AGENT",
        "TYPE",
        "MODEL",
        "CALLS",
        "AVG CTX",
        "FINAL CTX",
        "CACHE READ",
        "OUTPUT",
    ];
    let avg = |u: &Usage| u.context_sum.checked_div(u.calls as u64).unwrap_or(0);
    let mut cells: Vec<[String; 8]> = rows
        .iter()
        .map(|r| {
            let u = &r.usage;
            [
                cut(&r.label, 40),
                r.kind.clone(),
                models(u),
                u.calls.to_string(),
                tokens(avg(u)),
                tokens(u.context),
                tokens(u.cache_read),
                tokens(u.output),
            ]
        })
        .collect();
    let calls: u64 = rows.iter().map(|r| r.usage.calls as u64).sum();
    let ctx_sum: u64 = rows.iter().map(|r| r.usage.context_sum).sum();
    cells.push([
        "total".into(),
        String::new(),
        String::new(),
        calls.to_string(),
        tokens(ctx_sum.checked_div(calls).unwrap_or(0)),
        String::new(),
        tokens(rows.iter().map(|r| r.usage.cache_read).sum()),
        tokens(rows.iter().map(|r| r.usage.output).sum()),
    ]);
    let mut all = vec![head.map(str::to_owned)];
    all.extend(cells);
    let widths: Vec<usize> = (0..8)
        .map(|i| all.iter().map(|r| r[i].chars().count()).max().unwrap_or(0))
        .collect();
    let mut out = String::new();
    for (n, r) in all.iter().enumerate() {
        let line: Vec<String> = r
            .iter()
            .enumerate()
            // Text columns left, numbers right.
            .map(|(i, c)| match i {
                0..=2 => format!("{c:<w$}", w = widths[i]),
                _ => format!("{c:>w$}", w = widths[i]),
            })
            .collect();
        out += line.join("  ").trim_end();
        out.push('\n');
        if n == 0 || n + 2 == all.len() {
            out += &"-".repeat(widths.iter().sum::<usize>() + 2 * 7);
            out.push('\n');
        }
    }
    out
}

pub fn run(session: Option<&str>) -> i32 {
    let projects = claude_dir().join("projects");
    let cwd = std::env::current_dir().unwrap_or_default();
    let env = std::env::var("CLAUDE_CODE_SESSION_ID").ok();
    let path = match pick_session(&projects, session, env.as_deref(), &cwd) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("brood usage: {e}");
            return 1;
        }
    };
    let rows = rows(&path);
    if rows.is_empty() {
        eprintln!("brood usage: {} is unreadable or empty", path.display());
        return 1;
    }
    println!(
        "session {}",
        path.file_stem().unwrap_or_default().to_string_lossy()
    );
    print!("{}", table(&rows));
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(id: &str, read: u64, model: &str) -> String {
        format!(
            r#"{{"type":"assistant","message":{{"id":"{id}","model":"{model}","usage":{{"input_tokens":1,"cache_read_input_tokens":{read},"cache_creation_input_tokens":0,"output_tokens":7}}}}}}"#
        )
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("brood-usage-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn table_orders_agents_and_totals() {
        let d = scratch("table");
        let s = d.join("sess1.jsonl");
        std::fs::write(
            &s,
            [
                line("a", 1000, "claude-opus-x"),
                line("a", 1000, "claude-opus-x"),
            ]
            .join("\n"),
        )
        .unwrap();
        let sub = d.join("sess1/subagents");
        std::fs::create_dir_all(&sub).unwrap();
        let agent = |id: &str, meta: &str, body: String| {
            std::fs::write(sub.join(format!("agent-{id}.jsonl")), body).unwrap();
            std::fs::write(sub.join(format!("agent-{id}.meta.json")), meta).unwrap();
        };
        agent(
            "small",
            r#"{"description":"tiny job","agentType":"brood:researcher"}"#,
            line("b", 100, "claude-haiku-x"),
        );
        agent(
            "big",
            r#"{"description":"big job","name":"worker","agentType":"general-purpose"}"#,
            [
                line("c", 5000, "claude-a"),
                line("d", 7000, "claude-b"),
                "garbage".into(),
            ]
            .join("\n"),
        );
        std::fs::write(sub.join("agent-bad.jsonl"), "{{{{").unwrap();
        let t = table(&rows(&s));
        let order: Vec<&str> = t
            .lines()
            .map(|l| l.split_whitespace().next().unwrap())
            .collect();
        // header, rule, coordinator, then agents by cache read: big (12k), small (100).
        assert_eq!(
            [order[0], order[2], order[3], order[4], order[5]],
            ["AGENT", "coordinator", "worker", "tiny", "bad"]
        );
        assert!(t.contains("a,b"), "{t}"); // two models shown
        let total = t.lines().last().unwrap();
        // The duplicate line is one call: 1 + 2 + 1 calls, 1000 + 12000 + 100 cache read.
        assert!(total.starts_with("total") && total.contains(" 4 "), "{t}");
        assert!(total.contains("13.1k"), "{t}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn picks_default_session() {
        let d = scratch("pick");
        let proj = d.join("-work-my-proj");
        std::fs::create_dir_all(&proj).unwrap();
        let old = proj.join("old.jsonl");
        std::fs::write(&old, "").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let new = proj.join("new.jsonl");
        std::fs::write(&new, "").unwrap();
        let cwd = Path::new("/work/my.proj");
        assert_eq!(pick_session(&d, None, None, cwd).unwrap(), new);
        // The env session wins over the newest; an unknown env falls back.
        assert_eq!(pick_session(&d, None, Some("old"), cwd).unwrap(), old);
        assert_eq!(pick_session(&d, None, Some("zzz"), cwd).unwrap(), new);
        // An explicit id wins over everything, and must exist.
        assert_eq!(
            pick_session(&d, Some("old"), Some("new"), cwd).unwrap(),
            old
        );
        assert!(pick_session(&d, Some("nope"), None, cwd).is_err());
        assert!(pick_session(&d, None, None, Path::new("/elsewhere")).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn labels_and_formats() {
        let d = scratch("label");
        let m = d.join("m.json");
        assert_eq!(agent_label(&m, "abc"), ("abc".into(), String::new()));
        std::fs::write(&m, "not json").unwrap();
        assert_eq!(agent_label(&m, "abc").0, "abc");
        std::fs::write(&m, r#"{"description":"d","agentType":"t"}"#).unwrap();
        assert_eq!(agent_label(&m, "abc"), ("d".into(), "t".into()));
        assert_eq!(tokens(999), "999");
        assert_eq!(tokens(85_300), "85.3k");
        assert_eq!(tokens(2_500_000), "2.5M");
        let _ = std::fs::remove_dir_all(&d);
    }
}
