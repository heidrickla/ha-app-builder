use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// The largest number of correction rounds an admin may allow.
pub const MAX_ROUNDS: u8 = 20;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildAccess {
    #[default]
    Admins,
    Everyone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Claude,
    Codex,
    ClaudeApiKey,
    CodexApiKey,
    Local,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assist {
    pub starter_files: bool,
    pub short_output: bool,
    pub repeat_warning: bool,
    pub turn_minutes: u8,
    pub helper: Option<Provider>,
    pub helper_hints: u8,
}

impl Assist {
    #[must_use]
    pub fn for_provider(provider: Provider) -> Self {
        let local = provider == Provider::Local;
        Self {
            starter_files: true,
            short_output: local,
            repeat_warning: true,
            turn_minutes: if local { 45 } else { 15 },
            helper: None,
            helper_hints: 3,
        }
    }
}

/// Limits for one build and one calendar month; an absent limit is not enforced.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Caps {
    pub build_cost: Option<f64>,
    pub month_cost: Option<f64>,
    pub build_tokens: Option<u64>,
    pub month_tokens: Option<u64>,
}

/// Price of one model per million tokens, used for the routes that report tokens only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Price {
    pub input_per_mtok: f64,
    pub cached_input_per_mtok: f64,
    pub output_per_mtok: f64,
    pub currency: String,
}

/// `settings.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Correction rounds after the first build turn, 0 to 20.
    pub rounds: u8,
    pub build_access: BuildAccess,
    pub provider: Option<Provider>,
    /// OAuth client id for the `ChatGPT` sign-in; empty until the admin sets one.
    pub codex_client_id: String,
    pub caps: Caps,
    pub prices: BTreeMap<String, Price>,
    pub assist: BTreeMap<Provider, Assist>,
    /// Makes the scripted agent selectable, as `AB_ALLOW_SCRIPT_AGENT=1` does. It is not shown
    /// in the UI; the live pass and CI set it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub allow_script_agent: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            rounds: 5,
            build_access: BuildAccess::Admins,
            provider: None,
            codex_client_id: String::new(),
            caps: Caps::default(),
            prices: BTreeMap::new(),
            assist: BTreeMap::new(),
            allow_script_agent: false,
        }
    }
}

impl Settings {
    #[must_use]
    pub fn assist_for(&self, provider: Provider) -> Assist {
        self.assist
            .get(&provider)
            .cloned()
            .unwrap_or_else(|| Assist::for_provider(provider))
    }

    pub fn validate(&self) -> Result<()> {
        if self.rounds > MAX_ROUNDS {
            return Err(Error::Invalid(format!(
                "rounds {} is above {MAX_ROUNDS}",
                self.rounds
            )));
        }
        for assist in self.assist.values() {
            if ![15, 30, 45, 60].contains(&assist.turn_minutes) {
                return Err(Error::Invalid(
                    "turn_minutes must be 15, 30, 45 or 60".into(),
                ));
            }
            if !(1..=5).contains(&assist.helper_hints) {
                return Err(Error::Invalid(
                    "helper_hints must be between 1 and 5".into(),
                ));
            }
            if assist
                .helper
                .is_some_and(|p| !matches!(p, Provider::Claude | Provider::Codex))
            {
                return Err(Error::Invalid("helper must be claude or codex".into()));
            }
        }
        let costs = [self.caps.build_cost, self.caps.month_cost]
            .into_iter()
            .flatten();
        let prices = self
            .prices
            .values()
            .flat_map(|p| [p.input_per_mtok, p.cached_input_per_mtok, p.output_per_mtok]);
        if costs.chain(prices).any(|v| !v.is_finite() || v < 0.0) {
            return Err(Error::Invalid(
                "costs and prices must be zero or more".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_contract() {
        let settings = Settings::default();
        assert_eq!(settings.rounds, 5);
        assert_eq!(settings.build_access, BuildAccess::Admins);
        assert_eq!(settings.codex_client_id, "");
        assert!(settings.validate().is_ok());
    }

    #[test]
    fn rounds_range_is_zero_to_twenty() {
        let mut settings = Settings {
            rounds: 20,
            ..Settings::default()
        };
        assert!(settings.validate().is_ok());
        settings.rounds = 0;
        assert!(settings.validate().is_ok());
        settings.rounds = 21;
        assert!(settings.validate().is_err());
    }

    #[test]
    fn negative_cap_is_refused() {
        let settings = Settings {
            caps: Caps {
                build_cost: Some(-1.0),
                ..Caps::default()
            },
            ..Settings::default()
        };
        assert!(settings.validate().is_err());
    }

    #[test]
    fn assist_defaults_and_bounds() {
        let mut settings = Settings::default();
        assert_eq!(settings.assist_for(Provider::Claude).turn_minutes, 15);
        assert_eq!(settings.assist_for(Provider::Local).turn_minutes, 45);
        assert!(settings.assist_for(Provider::Local).short_output);
        let mut assist = settings.assist_for(Provider::Local);
        assist.turn_minutes = 30;
        settings.assist.insert(Provider::Local, assist.clone());
        assert_eq!(settings.assist_for(Provider::Local), assist);
        assert_eq!(
            serde_json::from_str::<Settings>(&serde_json::to_string(&settings).unwrap()).unwrap(),
            settings
        );
        assist.turn_minutes = 29;
        settings.assist.insert(Provider::Local, assist.clone());
        assert!(settings.validate().is_err());
        assist.turn_minutes = 30;
        assist.helper_hints = 0;
        settings.assist.insert(Provider::Local, assist.clone());
        assert!(settings.validate().is_err());
        assist.helper_hints = 3;
        assist.helper = Some(Provider::Local);
        settings.assist.insert(Provider::Local, assist);
        assert!(settings.validate().is_err());
    }
}
