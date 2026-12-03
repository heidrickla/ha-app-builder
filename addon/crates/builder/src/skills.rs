//! The text an agent is given: the shared base for the agent (`claude-code.md` or `codex.md`)
//! followed by the fragment of the build's page mode (`mode-widgets.md` or `mode-written.md`).

use std::path::Path;

use store::PageMode;

/// The Claude Code base file in the skills directory.
pub const CLAUDE_BASE: &str = "claude-code.md";
/// The Codex base file in the skills directory.
pub const CODEX_BASE: &str = "codex.md";

/// The fragment file for a page mode.
#[must_use]
pub fn fragment_file(mode: PageMode) -> String {
    format!("mode-{}.md", mode.as_str())
}

/// The skill text for one build.
///
/// # Errors
/// The base or the fragment cannot be read.
pub fn agent_text(skills: &Path, base: &str, mode: PageMode) -> Result<String, String> {
    let read = |name: &str| {
        rootfs::local::read_to_string(skills.join(name))
            .map_err(|e| format!("The skill file {name} could not be read: {e}"))
    };
    let (base, fragment) = (read(base)?, read(&fragment_file(mode))?);
    Ok(format!("{}\n\n{}\n", base.trim_end(), fragment.trim_end()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDGETS_HEADING: &str = "## Page mode: built from widgets";
    const WRITTEN_HEADING: &str = "## Page mode: written by the AI";

    fn skills() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills")
    }

    #[test]
    fn each_agent_gets_its_base_and_only_the_fragment_of_the_build_mode() {
        for base in [CLAUDE_BASE, CODEX_BASE] {
            let shared = std::fs::read_to_string(skills().join(base)).unwrap();
            let widgets = agent_text(&skills(), base, PageMode::Widgets).unwrap();
            let written = agent_text(&skills(), base, PageMode::Written).unwrap();
            for text in [&widgets, &written] {
                assert!(
                    text.starts_with(shared.trim_end()),
                    "{base}: the base comes first"
                );
                assert!(
                    text.contains("### What the checks reject"),
                    "{base}: same rules"
                );
            }
            assert!(widgets.contains(WIDGETS_HEADING) && !widgets.contains(WRITTEN_HEADING));
            assert!(written.contains(WRITTEN_HEADING) && !written.contains(WIDGETS_HEADING));
            // The widget catalogue is the widget fragment's; a written build is not told it.
            assert!(widgets.contains("| `tile` |"), "{base}");
            assert!(!written.contains("| `tile` |"), "{base}");
            assert!(
                written.contains("`ha.ctx`") && written.contains("var(--"),
                "{base}"
            );
        }
    }

    #[test]
    fn the_shared_base_does_not_choose_a_mode() {
        for base in [CLAUDE_BASE, CODEX_BASE] {
            let shared = std::fs::read_to_string(skills().join(base)).unwrap();
            assert!(!shared.contains("ha.ui.render"), "{base}");
            assert!(!shared.contains("Prefer widgets"), "{base}");
        }
    }

    #[test]
    fn a_missing_fragment_is_an_error_not_an_empty_text() {
        let dir = std::env::temp_dir().join(format!("ab-skills-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(CODEX_BASE), "base").unwrap();
        let err = agent_text(&dir, CODEX_BASE, PageMode::Written).unwrap_err();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(err.contains("mode-written.md"), "{err}");
    }
}
