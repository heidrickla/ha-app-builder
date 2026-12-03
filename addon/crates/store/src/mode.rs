//! The page mode of a build: the page is composed from the SDK's widgets, or written by the AI.
//! A version and a draft record it as a trailer line in their commit message.

use serde::{Deserialize, Serialize};

/// How the page of an app was made.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PageMode {
    /// Composed from the SDK's widgets, raw page code only where no widget fits.
    #[default]
    Widgets,
    /// The page's own HTML, CSS and JavaScript, with every Home Assistant access through the SDK.
    Written,
}

const TRAILER: &str = "Page mode: ";

impl PageMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Widgets => "widgets",
            Self::Written => "written",
        }
    }

    /// `widgets` or `written`; anything else is `None`.
    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        match word.trim() {
            "widgets" => Some(Self::Widgets),
            "written" => Some(Self::Written),
            _ => None,
        }
    }

    /// `message` with the trailer line that records this mode.
    pub(crate) fn recorded_in(self, message: &str) -> String {
        format!("{}\n\n{TRAILER}{}\n", message.trim_end(), self.as_str())
    }

    /// The mode a commit message records; `Widgets` when it has no trailer, as a read-back
    /// commit or a version made before page modes.
    pub(crate) fn from_message(message: &str) -> Self {
        message
            .lines()
            .rev()
            .find_map(|line| line.strip_prefix(TRAILER))
            .and_then(Self::parse)
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recorded_mode_reads_back_and_a_bare_message_is_widgets() {
        for mode in [PageMode::Widgets, PageMode::Written] {
            let message = mode.recorded_in("Version 3: a request");
            assert!(message.starts_with("Version 3: a request\n\nPage mode: "));
            assert_eq!(PageMode::from_message(&message), mode);
        }
        assert_eq!(PageMode::from_message("Version 1: old"), PageMode::Widgets);
        assert_eq!(
            PageMode::from_message("Version 1\n\nPage mode: sideways\n"),
            PageMode::Widgets
        );
    }

    #[test]
    fn words_parse_to_modes() {
        assert_eq!(PageMode::parse("written"), Some(PageMode::Written));
        assert_eq!(PageMode::parse("widgets"), Some(PageMode::Widgets));
        assert_eq!(PageMode::parse("Written"), None);
    }
}
