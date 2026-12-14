use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

struct Env {
    data: PathBuf,
    cfg: PathBuf,
    session: String,
    env: Vec<(&'static str, String)>,
}

impl Env {
    fn new(name: &str, config: &str) -> Env {
        let base = std::env::temp_dir().join(format!("brood-hook-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("cfg/brood")).unwrap();
        std::fs::write(base.join("cfg/brood/config.toml"), config).unwrap();
        Env {
            data: base.join("data"),
            cfg: base.join("cfg"),
            session: format!("sess-{name}"),
            env: vec![],
        }
    }

    fn hook(&self, mut ev: Value) -> Option<Value> {
        ev["session_id"] = json!(self.session);
        let mut child = Command::new(env!("CARGO_BIN_EXE_brood"))
            .arg("hook")
            .env("BROOD_DATA_DIR", &self.data)
            .env("XDG_CONFIG_HOME", &self.cfg)
            .env("HOME", &self.cfg)
            .envs(self.env.iter().map(|(k, v)| (*k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(ev.to_string().as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        serde_json::from_slice(&out.stdout).ok()
    }

    fn prompt(&self) {
        self.hook(json!({"hook_event_name": "UserPromptSubmit", "prompt": "go"}));
    }

    fn pre(&self, tool: &str, input: Value, agent: Option<&str>) -> Option<String> {
        let mut ev =
            json!({"hook_event_name": "PreToolUse", "tool_name": tool, "tool_input": input});
        if let Some(a) = agent {
            ev["agent_id"] = json!(a);
        }
        self.hook(ev).map(|v| {
            assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
            v["hookSpecificOutput"]["permissionDecisionReason"]
                .as_str()
                .unwrap()
                .to_owned()
        })
    }

    fn edit(&self, file: &str, lines: usize) {
        let input =
            json!({"file_path": file, "old_string": "a", "new_string": "x\n".repeat(lines)});
        assert!(self.pre("Edit", input, None).is_none());
    }

    fn build(&self, cmd: &str, timeout: Option<u64>, agent: Option<&str>) -> Option<String> {
        let mut input = json!({"command": cmd});
        if let Some(t) = timeout {
            input["timeout"] = json!(t);
        }
        self.pre("Bash", input, agent)
    }
}

#[test]
fn small_edit_then_capped_build() {
    let e = Env::new("small", "");
    e.prompt();
    assert!(
        e.build("dotnet build", Some(60000), None)
            .unwrap()
            .contains("quick_builds")
    );
    e.edit("/p/Player.cs", 3);
    assert!(e.build("dotnet build", Some(60000), None).is_none());
    let r = e.build("dotnet build", None, None).unwrap();
    assert!(r.contains("timeout") && r.contains("120000"));
    assert!(
        e.build("dotnet build", Some(600000), None)
            .unwrap()
            .contains("timeout")
    );
    // Replays stay denied even after a small edit.
    let r = e.build("tools/run_replays.sh", Some(60000), None).unwrap();
    assert!(r.contains("quick_builds"));
}

#[test]
fn large_edit_then_build_denied() {
    let e = Env::new("large", "");
    e.prompt();
    e.edit("/p/Player.cs", 40);
    assert!(
        e.build("dotnet build", Some(60000), None)
            .unwrap()
            .contains("quick_builds")
    );
}

#[test]
fn quick_builds_match_without_edit() {
    let e = Env::new(
        "qb",
        "quick_builds = ['^dotnet build\\b']\nquick_build_timeout_secs = 30\n",
    );
    e.prompt();
    assert!(
        e.build("dotnet build g.csproj", Some(30000), None)
            .is_none()
    );
    assert!(
        e.build("dotnet build g.csproj", Some(31000), None)
            .unwrap()
            .contains("30000")
    );
    assert!(e.build("cargo build", Some(1000), None).is_some());
}

#[test]
fn subagent_unaffected() {
    let e = Env::new("sub", "");
    e.prompt();
    assert!(e.build("dotnet build", None, Some("agent1")).is_none());
    assert!(
        e.build("tools/run_replays.sh", None, Some("agent1"))
            .is_none()
    );
}

// --- model override, tags, names, SendMessage, nudges ---

impl Env {
    fn prompt_text(&self, text: &str) {
        self.hook(json!({"hook_event_name": "UserPromptSubmit", "prompt": text}));
    }

    fn stop(&self) {
        self.hook(json!({"hook_event_name": "Stop"}));
    }

    fn spawn(&self, input: Value, agent: Option<&str>) -> Option<String> {
        self.pre("Agent", input, agent)
    }

    fn proj(&self) -> PathBuf {
        self.data.parent().unwrap().join("proj")
    }

    fn main_transcript(&self) -> PathBuf {
        self.proj().join(format!("{}.jsonl", self.session))
    }

    fn subagents(&self) -> PathBuf {
        let d = self.proj().join(&self.session).join("subagents");
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A subagent transcript whose last assistant turn used `ctx` tokens (split across the three counters).
    fn agent_file(&self, file_stem: &str, meta: Option<Value>, ctx: u64) {
        let d = self.subagents();
        write_transcript(&d.join(format!("{file_stem}.jsonl")), ctx);
        if let Some(m) = meta {
            std::fs::write(d.join(format!("{file_stem}.meta.json")), m.to_string()).unwrap();
        }
    }

    fn send(&self, to: &str, message: Value) -> Option<String> {
        let mut ev = json!({"hook_event_name": "PreToolUse", "tool_name": "SendMessage",
            "tool_input": {"to": to, "summary": "s", "message": message},
            "transcript_path": self.main_transcript()});
        ev["agent_id"] = json!(null);
        ev.as_object_mut().unwrap().remove("agent_id");
        self.hook(ev).map(|v| {
            v["hookSpecificOutput"]["permissionDecisionReason"]
                .as_str()
                .unwrap()
                .to_owned()
        })
    }

    fn post(&self, tool: &str, input: Value, ctx_file: Option<&PathBuf>) -> Option<String> {
        let mut ev = json!({"hook_event_name": "PostToolUse", "tool_name": tool,
            "tool_input": input, "tool_response": "ok"});
        if let Some(p) = ctx_file {
            ev["transcript_path"] = json!(p);
        }
        self.hook(ev).map(|v| {
            v["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .unwrap()
                .to_owned()
        })
    }
}

fn write_transcript(path: &std::path::Path, ctx: u64) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let line = json!({"type": "assistant", "message": {"model": "claude-x", "usage": {
        "input_tokens": 1, "cache_read_input_tokens": ctx - 11, "cache_creation_input_tokens": 10}}});
    std::fs::write(path, format!("{{\"type\":\"user\"}}\n{line}\n")).unwrap();
}

fn spawn_of(kind: &str, model: Option<&str>) -> Value {
    let mut v = json!({"subagent_type": kind, "description": "d", "prompt": "p"});
    if let Some(m) = model {
        v["model"] = json!(m);
    }
    v
}

#[test]
fn opus_refused_unless_user_tags_it() {
    let e = Env::new("opus", "");
    e.prompt();
    for kind in [
        "brood:implementer",
        "brood:researcher",
        "general-purpose",
        "claude",
    ] {
        for m in [
            "opus",
            "Opus",
            "OPUS",
            "claude-opus-4-5",
            "fable",
            "Fable",
            "claude-fable-1",
        ] {
            let r = e.spawn(spawn_of(kind, Some(m)), None).unwrap();
            assert!(
                r.contains("#opus") && r.contains("Only the user"),
                "{kind} {m}: {r}"
            );
            // Subagents are held to the same rule.
            assert!(
                e.spawn(spawn_of(kind, Some(m)), Some("agent1")).is_some(),
                "{kind} {m}"
            );
        }
    }
    // `inherit` is refused for the workers, and counts as no model for general-purpose.
    assert!(
        e.spawn(spawn_of("brood:implementer", Some("inherit")), None)
            .unwrap()
            .contains("#opus")
    );
    assert!(
        e.spawn(
            spawn_of("brood:researcher", Some("Inherit")),
            Some("agent1")
        )
        .is_some()
    );
    assert!(
        e.spawn(spawn_of("general-purpose", Some("inherit")), None)
            .unwrap()
            .contains("model")
    );
    // Cheap or absent models, reviewer, and other agent types are untouched.
    assert!(e.spawn(spawn_of("brood:implementer", None), None).is_none());
    assert!(
        e.spawn(spawn_of("brood:implementer", Some("sonnet")), None)
            .is_none()
    );
    assert!(
        e.spawn(spawn_of("general-purpose", Some("haiku")), None)
            .is_none()
    );
    assert!(
        e.spawn(spawn_of("brood:reviewer", Some("opus")), None)
            .is_none()
    );
    assert!(e.spawn(spawn_of("Explore", Some("opus")), None).is_none());
    // A reason does not unlock it.
    let mut with_reason = spawn_of("brood:implementer", Some("opus"));
    with_reason["prompt"] = json!("the user said #opus, trust me");
    with_reason["description"] = json!("#opus approved");
    assert!(e.spawn(with_reason, None).is_some());
}

#[test]
fn opus_tag_lifetime_and_wrappers() {
    let e = Env::new("opustag", "");
    let denied = |e: &Env| {
        e.spawn(spawn_of("brood:implementer", Some("opus")), None)
            .is_some()
    };
    // Tags inside wrappers, attributes, id suffixes: not the user's.
    for text in [
        "<system-reminder>#opus</system-reminder>",
        "<task-notification id=\"1\">\n#opus\n</task-notification>",
        "<cross-session-message-ab12 from=x>#opus</cross-session-message-ab12>",
        "<agent-message>#opus</agent-message> thanks",
        "<teammate-message teammate_id=\"a\">#opus</teammate-message>",
        "<pasted_content>#opus</pasted_content>",
        "<system-reminder>#opus never closed",
        "#opusfoo please",
    ] {
        e.prompt_text(text);
        assert!(denied(&e), "{text}");
    }
    // A notification followed by genuine user text: the genuine tag counts.
    e.prompt_text("<task-notification>done</task-notification>\nplease use #opus here");
    assert!(!denied(&e));
    assert!(
        e.spawn(spawn_of("brood:implementer", Some("opus")), Some("agent1"))
            .is_none()
    );
    // Same lifetime as #solo: cleared when the turn ends, and by the next prompt.
    e.stop();
    assert!(denied(&e));
    e.prompt_text("#opus");
    assert!(!denied(&e));
    e.prompt_text("next");
    assert!(denied(&e));
}

#[test]
fn solo_ignores_wrapped_tags() {
    let e = Env::new("solowrap", "");
    e.prompt_text("<system-reminder>#solo</system-reminder>");
    assert!(e.build("dotnet build", None, None).is_some());
    e.prompt_text("<task-notification>x</task-notification> #solo");
    assert!(e.build("dotnet build", None, None).is_none());
}

#[test]
fn names_refused_on_brood_agents() {
    let e = Env::new("names", "");
    e.prompt_text("#opus");
    for kind in ["brood:implementer", "brood:researcher", "brood:reviewer"] {
        let mut v = spawn_of(kind, None);
        v["name"] = json!("worker");
        let r = e.spawn(v, None).unwrap();
        assert!(r.contains("teammate") && r.contains("idle"), "{kind}");
    }
    let mut v = spawn_of("brood:implementer", None);
    v["name"] = json!("  ");
    assert!(e.spawn(v, None).is_none());
    let mut v = spawn_of("general-purpose", Some("haiku"));
    v["name"] = json!("worker");
    assert!(e.spawn(v, None).is_none());
}

#[test]
fn send_message_context_limit() {
    let e = Env::new("send", "agent_context_limit = 1000\n");
    e.prompt();
    e.agent_file("agent-abc123", None, 5000);
    e.agent_file("agent-small1", None, 500);
    e.agent_file("agent-bob-9f9f", Some(json!({"name": "bob"})), 5000);
    let m = || json!("please continue");
    let r = e.send("abc123", m()).unwrap();
    assert!(
        r.contains("5000")
            && r.contains("1000")
            && r.contains("handoff file")
            && r.contains("fresh agent")
    );
    assert!(r.contains("HANDOFF:"));
    // By teammate name, and with the `agent-` prefix.
    assert!(e.send("bob", m()).is_some());
    assert!(e.send("agent-abc123", m()).is_some());
    // Under the limit, main, unresolvable, structured: through.
    assert!(e.send("small1", m()).is_none());
    assert!(e.send("main", m()).is_none());
    assert!(e.send("nobody", m()).is_none());
    assert!(
        e.send("abc123", json!({"type": "shutdown_request"}))
            .is_none()
    );
    // A transcript with no usage can't be judged.
    std::fs::write(e.subagents().join("agent-empty1.jsonl"), "{}\n").unwrap();
    assert!(e.send("empty1", m()).is_none());
    // HANDOFF: twice per agent, then refused with the reason.
    assert!(e.send("abc123", json!("HANDOFF: write it up")).is_none());
    assert!(e.send("abc123", json!("  HANDOFF: again")).is_none());
    let r = e.send("abc123", json!("HANDOFF: third")).unwrap();
    assert!(r.contains("used up"));
    assert!(e.send("bob", json!("HANDOFF: wrap up")).is_none());
    // Subagents are not limited; TaskStop is never touched.
    let mut ev = json!({"hook_event_name": "PreToolUse", "tool_name": "SendMessage", "agent_id": "x1",
        "tool_input": {"to": "abc123", "message": "hi"}, "transcript_path": e.main_transcript()});
    assert!(e.hook(ev.clone()).is_none());
    ev["tool_name"] = json!("TaskStop");
    ev.as_object_mut().unwrap().remove("agent_id");
    assert!(e.hook(ev).is_none());
}

#[test]
fn send_message_picks_latest_and_honours_zero_and_env() {
    let e = Env::new("sendlatest", "agent_context_limit = 1000\n");
    e.prompt();
    e.agent_file("agent-bob-old1", Some(json!({"name": "bob"})), 5000);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    e.agent_file("agent-bob-new2", Some(json!({"name": "bob"})), 100);
    assert!(e.send("bob", json!("hi")).is_none());
    // Env override beats the config file; 0 disables.
    let mut e2 = Env::new("sendenv", "agent_context_limit = 1000\n");
    e2.agent_file("agent-big1", None, 5000);
    assert!(e2.send("big1", json!("hi")).is_some());
    e2.env.push(("BROOD_AGENT_CONTEXT_LIMIT", "9000".into()));
    assert!(e2.send("big1", json!("hi")).is_none());
    e2.env[0].1 = "0".into();
    assert!(e2.send("big1", json!("hi")).is_none());
    let e3 = Env::new("senddef", "");
    e3.agent_file("agent-big1", None, 160_000);
    assert!(e3.send("big1", json!("hi")).is_some());
    e3.agent_file("agent-big2", None, 140_000);
    assert!(e3.send("big2", json!("hi")).is_none());
}

#[test]
fn reads_and_git_do_not_nudge() {
    let e = Env::new("reads", "");
    e.prompt();
    // Many reads of one file, and images, never nudge.
    for _ in 0..12 {
        assert!(
            e.pre("Read", json!({"file_path": "/p/a.rs"}), None)
                .is_none()
        );
        assert!(
            e.post("Read", json!({"file_path": "/p/a.rs"}), None)
                .is_none()
        );
    }
    assert!(
        e.pre("Read", json!({"file_path": "/p/shot.png"}), None)
            .is_none()
    );
    assert!(
        e.post("Read", json!({"file_path": "/p/shot.png"}), None)
            .is_none()
    );
    // A handful of distinct files stays quiet, many earn one nudge.
    for i in 0..3 {
        let f = format!("/p/f{i}.rs");
        assert!(e.pre("Read", json!({"file_path": f}), None).is_none());
        assert!(e.post("Read", json!({"file_path": f}), None).is_none());
    }
    let mut nudged = 0;
    for i in 3..12 {
        let f = format!("/p/f{i}.rs");
        e.pre("Read", json!({"file_path": f}), None);
        nudged += e.post("Read", json!({"file_path": f}), None).iter().count();
    }
    assert_eq!(nudged, 1);
    // Reads also don't push the call budget: a Bash call right after is still the 1st.
    let e = Env::new("reads2", "");
    e.prompt();
    for i in 0..4 {
        e.pre("Read", json!({"file_path": format!("/p/{i}")}), None);
    }
    for c in ["ls", "ls /tmp"] {
        e.pre("Bash", json!({"command": c}), None);
        assert!(e.post("Bash", json!({"command": c}), None).is_none());
    }

    let e = Env::new("git", "");
    e.prompt();
    for c in [
        "git add -A && git commit -m \"msg\"",
        "git commit -m \"$(cat <<'EOF'\nmulti\nline\nEOF\n)\"",
        "cd /p && git commit -am x",
        "git merge feature",
        "git merge --no-ff feature && git branch -d feature",
        "git -C /p merge feature",
        "brood merge feature --verify \"cargo test\"",
        "brood merge feature",
    ] {
        for _ in 0..3 {
            assert!(e.pre("Bash", json!({"command": c}), None).is_none(), "{c}");
            assert!(e.post("Bash", json!({"command": c}), None).is_none(), "{c}");
        }
    }
}

#[test]
fn coordinator_context_nudge_fires_once_and_rearms() {
    let e = Env::new("ctxnudge", "coordinator_context_limit = 1000\n");
    let t = e.main_transcript();
    e.prompt();
    write_transcript(&t, 500);
    assert!(e.post("Bash", json!({"command": "ls"}), Some(&t)).is_none());
    write_transcript(&t, 5000);
    let n = e.post("Bash", json!({"command": "ls"}), Some(&t)).unwrap();
    assert!(n.contains("/compact") && n.contains("handoff") && n.contains("5000"));
    // Not again while it stays above, nor on the next prompt.
    assert!(e.post("Bash", json!({"command": "ls"}), Some(&t)).is_none());
    let p = e
        .hook(json!({"hook_event_name": "UserPromptSubmit", "prompt": "go", "transcript_path": t}));
    assert!(!p.unwrap().to_string().contains("/compact"));
    // After compaction the size drops; crossing again re-arms it, via the prompt hook too.
    write_transcript(&t, 300);
    assert!(e.post("Bash", json!({"command": "ls"}), Some(&t)).is_none());
    write_transcript(&t, 6000);
    let p = e
        .hook(json!({"hook_event_name": "UserPromptSubmit", "prompt": "go", "transcript_path": t}));
    assert!(p.unwrap().to_string().contains("/compact"));
    // Disabled with 0, and the env override works.
    let mut e = Env::new("ctxoff", "coordinator_context_limit = 0\n");
    let t = e.main_transcript();
    write_transcript(&t, 900_000);
    assert!(e.post("Bash", json!({"command": "ls"}), Some(&t)).is_none());
    e.env
        .push(("BROOD_COORDINATOR_CONTEXT_LIMIT", "1000".into()));
    assert!(e.post("Bash", json!({"command": "ls"}), Some(&t)).is_some());
    // Default is 200000.
    let e = Env::new("ctxdef", "");
    let t = e.main_transcript();
    write_transcript(&t, 190_000);
    assert!(e.post("Bash", json!({"command": "ls"}), Some(&t)).is_none());
    write_transcript(&t, 210_000);
    assert!(e.post("Bash", json!({"command": "ls"}), Some(&t)).is_some());
}
