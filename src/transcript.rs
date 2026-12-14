//! Reading usage out of Claude Code transcripts (`<session>.jsonl`, `agent-<id>.jsonl`).
//! Transcripts get large, so the hook path reads only the tail.

use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, Read, Seek, SeekFrom};
use std::path::Path;

/// What a transcript says about an agent's session.
#[derive(Default, Debug, PartialEq)]
pub struct Usage {
    /// API calls (distinct assistant message ids with real usage). 0 from `last_usage`.
    pub calls: u32,
    /// Context size at the last call: input + cache read + cache creation tokens.
    pub context: u64,
    /// Model of that call.
    pub model: String,
    /// Every model used, in order of first use. Empty from `last_usage`.
    pub models: Vec<String>,
    /// Sum of the context size over all calls (divide by `calls` for the average).
    pub context_sum: u64,
    /// Cache-read tokens over all calls.
    pub cache_read: u64,
    /// Output tokens over all calls.
    pub output: u64,
}

/// One API call as a transcript line reports it.
struct Turn {
    /// `message.id`: one response is written as several lines that repeat it.
    id: String,
    context: u64,
    cache_read: u64,
    output: u64,
    model: String,
}

/// An assistant entry with real usage, if the line is one.
fn parse_line(line: &str) -> Option<Turn> {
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
    let context =
        n("input_tokens") + n("cache_read_input_tokens") + n("cache_creation_input_tokens");
    // Synthetic entries (e.g. interrupts) carry zeros: not a real call.
    (context > 0).then(|| Turn {
        id: m["id"].as_str().unwrap_or_default().to_owned(),
        context,
        cache_read: n("cache_read_input_tokens"),
        output: n("output_tokens"),
        model: m["model"].as_str().unwrap_or_default().to_owned(),
    })
}

/// Context size and model from the last assistant entry, reading from the end of the file.
/// Only `context` and `model` are filled. `None` if the file is unreadable or has no such entry.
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
        if let Some(t) = lines.iter().rev().find_map(|l| parse_line(l)) {
            return Some(Usage {
                context: t.context,
                model: t.model,
                ..Usage::default()
            });
        }
        if start == 0 || chunk >= 32 * 1024 * 1024 {
            return None;
        }
        chunk *= 4;
    }
}

/// Full scan of the whole file: API calls (deduplicated by message id), token totals,
/// the models used and the last context size. Unparseable lines are skipped.
pub fn usage(path: impl AsRef<Path>) -> Option<Usage> {
    let f = std::fs::File::open(path).ok()?;
    let mut turns: Vec<Turn> = vec![];
    let mut seen: HashMap<String, usize> = HashMap::new();
    for line in std::io::BufReader::new(f).lines().map_while(Result::ok) {
        let Some(t) = parse_line(&line) else { continue };
        // The repeated lines carry the same usage; the last one wins.
        match seen.get(&t.id) {
            Some(&i) if !t.id.is_empty() => turns[i] = t,
            _ => {
                seen.insert(t.id.clone(), turns.len());
                turns.push(t);
            }
        }
    }
    let mut out = Usage {
        calls: turns.len() as u32,
        ..Usage::default()
    };
    for t in &turns {
        out.context_sum += t.context;
        out.cache_read += t.cache_read;
        out.output += t.output;
        if !out.models.contains(&t.model) {
            out.models.push(t.model.clone());
        }
    }
    if let Some(t) = turns.pop() {
        (out.context, out.model) = (t.context, t.model);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, inp: u64, read: u64, create: u64, model: &str) -> String {
        format!(
            r#"{{"type":"assistant","message":{{"id":"{id}","model":"{model}","content":[{{"type":"text","text":"hi"}}],"usage":{{"input_tokens":{inp},"cache_read_input_tokens":{read},"cache_creation_input_tokens":{create},"output_tokens":5}}}}}}"#
        )
    }

    #[test]
    fn reads_usage_from_tail_and_full() {
        let p = std::env::temp_dir().join(format!("brood-tr-{}.jsonl", std::process::id()));
        // A huge filler line forces the tail reader to grow its chunk.
        let filler = format!(r#"{{"type":"user","text":"{}"}}"#, "x".repeat(600_000));
        let body = [
            entry("m1", 1, 2, 3, "claude-x"),
            filler,
            entry("m2", 10, 20, 30, "claude-x"),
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

    #[test]
    fn usage_dedups_by_message_id_and_sums() {
        let p = std::env::temp_dir().join(format!("brood-tr2-{}.jsonl", std::process::id()));
        let body = [
            entry("m1", 1, 100, 9, "claude-a"),
            entry("m1", 1, 100, 9, "claude-a"), // same response, second content block
            "not json {\"usage\"".to_owned(),   // malformed: skipped
            entry("m2", 2, 200, 0, "claude-b"),
            entry("m2", 2, 200, 0, "claude-b"),
            entry("m2", 2, 200, 0, "claude-b"),
            entry("m3", 3, 300, 0, "claude-a"),
        ]
        .join("\n");
        std::fs::write(&p, body).unwrap();
        let u = usage(&p).unwrap();
        assert_eq!(u.calls, 3);
        assert_eq!(u.cache_read, 600);
        assert_eq!(u.output, 15);
        assert_eq!(u.context, 303);
        assert_eq!(u.context_sum, 110 + 202 + 303);
        assert_eq!(u.model, "claude-a");
        assert_eq!(u.models, ["claude-a", "claude-b"]);
        let _ = std::fs::remove_file(&p);
    }
}
