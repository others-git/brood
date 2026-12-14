//! User tags (`#solo`, `#opus`) found in a prompt.
//!
//! The hook sees only prompt text, which can also carry text the user didn't type
//! (system reminders, notifications, messages from other agents or sessions).
//! Tags count only outside those wrapper blocks.

use regex::Regex;
use std::sync::LazyLock;

static WRAPPER: LazyLock<Regex> = LazyLock::new(|| {
    // Open or close tag, with an optional id suffix (`-abc`) and attributes.
    Regex::new(
        r"(?i)<(/?)(?:system-reminder|task-notification|cross-session-message|agent-message|teammate-message|pasted_content|pasted-content)[\w-]*(?:\s[^>]*)?>",
    )
    .expect("valid builtin regex")
});

/// The prompt without wrapper blocks. An unclosed wrapper swallows the rest.
pub fn user_text(prompt: &str) -> String {
    let mut out = String::new();
    let (mut depth, mut at) = (0usize, 0usize);
    for m in WRAPPER.find_iter(prompt) {
        if depth == 0 {
            out.push_str(&prompt[at..m.start()]);
        }
        at = m.end();
        let t = m.as_str();
        if t.ends_with("/>") {
            continue;
        }
        if t.starts_with("</") {
            depth = depth.saturating_sub(1);
        } else {
            depth += 1;
        }
    }
    if depth == 0 {
        out.push_str(&prompt[at..]);
    }
    out
}

/// Whether the user typed `#<tag>` as a whole word (not `#opusfoo`, not inside a wrapper).
pub fn has_tag(prompt: &str, tag: &str) -> bool {
    let text = user_text(prompt).to_lowercase();
    let pat = format!("#{tag}");
    text.match_indices(&pat).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + pat.len()..].chars().next();
        !before.is_some_and(|c| c.is_alphanumeric() || c == '_')
            && !after.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '-')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_and_whole_word() {
        assert!(has_tag("do it #opus please", "opus"));
        assert!(has_tag("#opus", "opus"));
        assert!(has_tag("#OPUS.", "opus"));
        assert!(!has_tag("#opusfoo", "opus"));
        assert!(!has_tag("x#opus", "opus"));
        assert!(!has_tag("#opus-x", "opus"));
        assert!(!has_tag("opus", "opus"));
        assert!(has_tag("#solo", "solo") && !has_tag("#solo", "opus"));
    }

    #[test]
    fn tags_in_wrappers_are_ignored() {
        for w in [
            "system-reminder",
            "task-notification",
            "cross-session-message",
            "agent-message",
            "teammate-message",
            "pasted_content",
        ] {
            assert!(!has_tag(&format!("<{w}>use #opus</{w}>"), "opus"), "{w}");
            assert!(
                !has_tag(&format!("<{w} id=\"3\">#opus</{w}>"), "opus"),
                "{w}"
            );
            assert!(!has_tag(
                &format!("<{w}-9f2 a=b>\n#opus\n</{w}-9f2>"),
                "opus"
            ));
            // wrapper, then genuine user text
            assert!(has_tag(&format!("<{w}>#solo</{w}>\nreal #solo"), "solo"));
            assert!(!has_tag(&format!("<{w}>#solo</{w}>\nnothing"), "solo"));
        }
    }

    #[test]
    fn unclosed_and_nested_wrappers() {
        assert!(!has_tag("<system-reminder>#opus", "opus"));
        assert!(!has_tag("hi <task-notification id=1> and #opus", "opus"));
        assert!(has_tag("#opus first <system-reminder>never closed", "opus"));
        // nested: the inner close must not end the outer block
        assert!(!has_tag(
            "<system-reminder><system-reminder>x</system-reminder> #opus</system-reminder>",
            "opus"
        ));
        assert!(has_tag(
            "<agent-message>a</agent-message> mid #opus <agent-message>b</agent-message>",
            "opus"
        ));
    }
}
