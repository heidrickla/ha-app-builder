//! The skill text must name real tools and widgets and be identical for both agents. The widget
//! catalogue belongs to the widget-mode fragment, which both agents share.
#![allow(clippy::disallowed_methods)]

use std::path::PathBuf;

fn skill(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../skills")
        .join(name);
    std::fs::read_to_string(path).expect("skill file")
}

fn body(text: &str) -> &str {
    let at = text.find("## How to build an app").expect("shared body");
    &text[at..]
}

#[test]
fn shared_body_is_identical() {
    assert_eq!(body(&skill("claude-code.md")), body(&skill("codex.md")));
}

/// The agent is told the model of architecture section 5: a call's data passes to Home
/// Assistant as written, a grant is on an item, and the builder asks the person for each.
#[test]
fn the_skill_tells_the_agent_what_a_grant_covers() {
    for file in ["claude-code.md", "codex.md"] {
        let text = skill(file);
        for said in [
            "A call's data goes to Home Assistant as you write it, and Home Assistant validates it",
            "`entity_id: all` is refused, so name the entities.",
            "The `manifest` and `owned` checks report each item that is missing",
            "the builder names each one to the person in a sentence of its own and asks whether to allow it and who gets it",
            "Ask for sensitive access only when the request needs it.",
        ] {
            assert!(text.contains(said), "{file} lacks: {said}");
        }
        for item in [
            "`scene.apply`",
            "`conversation.process`",
            "`remote.send_command`",
            "`remote.learn_command`",
            "`remote.delete_command`",
            "`trigger:conversation`",
            "`trigger:event:call_service`",
            "`step:computed-service`",
            "`step:computed-target`",
        ] {
            assert!(
                text.contains(item),
                "{file} does not name {item} as sensitive"
            );
        }
        // The per-call data rules are gone with the field classification.
        for old in ["What a call may carry", "fixed values", "255 characters"] {
            assert!(!text.contains(old), "{file} still says: {old}");
        }
    }
}

#[test]
fn every_tool_is_named() {
    for name in agents::TOOL_NAMES.iter().filter(|n| **n != "approve_write") {
        for file in ["claude-code.md", "codex.md"] {
            assert!(
                skill(file).contains(&format!("`{name}`")),
                "{file} lacks {name}"
            );
        }
    }
}

#[test]
fn every_widget_type_is_listed() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../sdk/widgets.json");
    let widgets: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("widgets.json")).expect("json");
    let text = skill("mode-widgets.md");
    for name in widgets.as_object().expect("object").keys() {
        assert!(
            text.contains(&format!("| `{name}` |")),
            "widget {name} missing"
        );
    }
}

#[test]
fn the_written_fragment_does_not_carry_the_widget_catalogue() {
    let text = skill("mode-written.md");
    assert!(!text.contains("| `tile` |"));
    assert!(text.contains("same checks") || text.contains("every check are the same"));
}
