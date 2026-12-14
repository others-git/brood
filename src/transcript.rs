//! Reading usage out of Claude Code transcripts (`<session>.jsonl`, `agent-<id>.jsonl`).
//! Transcripts get large, so the hook path reads only the tail.

use serde_json::Value;
use std::io::{BufRead, Read, Seek, SeekFrom};
use std::path::Path;

/// What a transcript says about an agent's session.
#[derive(Default, Debug, PartialEq)]
pub struct Usage {
    /// Tool calls made (`tool_use` blocks). Only filled by `usage`, 0 from `last_usage`.
    pub calls: u32,
    /// Context size at the last assistant turn: input + cache read + cache creation tokens.
    pub context: u64,
    /// Model of that turn.
    pub model: String,
}

/// Context size and model of one transcript line, if it is an assistant entry with real usage.
fn parse_line(line: &str) -> Option<(u64, String)> {
    if !line.contains("\"usage\"") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    let m = &v["message"];
    if v["type"] != "assistant" {
        return None;
    }
    let u = &m["usage"];
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    let ctx = n("input_tokens") + n("cache_read_input_tokens") + n("cache_creation_input_tokens");
    // Synthetic entries (e.g. interrupts) carry zeros: not a real turn.
    (ctx > 0).then(|| (ctx, m["model"].as_str().unwrap_or_default().to_owned()))
}

/// Context size and model from the last assistant entry, reading from the end of the file.
/// `calls` is 0. `None` if the file is unreadable or has no such entry.
pub fn last_usage(path: impl AsRef<Path>) -> Option<Usage> {
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let mut chunk: u64 = 256 * 1024;
    loop {
        let start = len.saturating_sub(chunk);
        f.seek(SeekFrom::Start(start)).ok()?;
        let mut buf = Vec::new();
        f.by_ref().take(len - start).read_to_end(&mut buf).ok()?;
        let text = String::from_utf8_lossy(&buf);
        let mut lines = text.split('\n');
        if start > 0 {
            lines.next(); // a partial line
        }
        let lines: Vec<&str> = lines.collect();
        if let Some((context, model)) = lines.iter().rev().find_map(|l| parse_line(l)) {
            return Some(Usage {
                calls: 0,
                context,
                model,
            });
        }
        if start == 0 || chunk >= 32 * 1024 * 1024 {
            return None;
        }
        chunk *= 4;
    }
}

/// Full scan: tool calls plus the last context size and model. Reads the whole file.
// Not called by a hook yet: `brood usage` is built on it.
#[allow(dead_code)]
pub fn usage(path: impl AsRef<Path>) -> Option<Usage> {
    let f = std::fs::File::open(path).ok()?;
    let mut out = Usage::default();
    for line in std::io::BufReader::new(f).lines().map_while(Result::ok) {
        if line.contains("\"tool_use\"")
            && let Ok(v) = serde_json::from_str::<Value>(&line)
            && v["type"] == "assistant"
        {
            out.calls += v["message"]["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|b| b["type"] == "tool_use")
                .count() as u32;
        }
        if let Some((context, model)) = parse_line(&line) {
            (out.context, out.model) = (context, model);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(inp: u64, read: u64, create: u64, tool: bool) -> String {
        let content = if tool {
            r#"[{"type":"tool_use","id":"t","name":"Bash","input":{}}]"#
        } else {
            r#"[{"type":"text","text":"hi"}]"#
        };
        format!(
            r#"{{"type":"assistant","message":{{"model":"claude-x","content":{content},"usage":{{"input_tokens":{inp},"cache_read_input_tokens":{read},"cache_creation_input_tokens":{create},"output_tokens":5}}}}}}"#
        )
    }

    #[test]
    fn reads_usage_from_tail_and_full() {
        let p = std::env::temp_dir().join(format!("brood-tr-{}.jsonl", std::process::id()));
        // A huge filler line forces the tail reader to grow its chunk.
        let filler = format!(r#"{{"type":"user","text":"{}"}}"#, "x".repeat(600_000));
        let body = [
            entry(1, 2, 3, true),
            filler,
            entry(10, 20, 30, true),
            r#"{"type":"assistant","message":{"model":"<synthetic>","usage":{"input_tokens":0}}}"#
                .to_owned(),
            r#"{"type":"user","message":"unrelated"}"#.to_owned(),
        ]
        .join("\n");
        std::fs::write(&p, body).unwrap();
        let tail = last_usage(&p).unwrap();
        assert_eq!((tail.context, tail.model.as_str()), (60, "claude-x"));
        assert_eq!(tail.calls, 0);
        assert_eq!(usage(&p).unwrap().calls, 2);
        assert!(last_usage(p.with_extension("none")).is_none());
        let _ = std::fs::remove_file(&p);
    }
}
