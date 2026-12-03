//! Tokens, cost and caps of a build (architecture section 13, usage and caps).

use agents::UsageUpdate;
use serde_json::{Value, json};
use store::{Caps, MonthTotals, Price, Settings};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Counts {
    /// Every input token, cached ones included.
    pub input: u64,
    pub cached: u64,
    pub output: u64,
    pub cost: Option<f64>,
}

impl Counts {
    fn plus(self, other: Self) -> Self {
        Self {
            input: self.input + other.input,
            cached: self.cached + other.cached,
            output: self.output + other.output,
            cost: match (self.cost, other.cost) {
                (None, None) => None,
                (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
            },
        }
    }

    fn minus(self, other: Self) -> Self {
        Self {
            input: self.input.saturating_sub(other.input),
            cached: self.cached.saturating_sub(other.cached),
            output: self.output.saturating_sub(other.output),
            cost: match (self.cost, other.cost) {
                (None, None) => None,
                (a, b) => Some((a.unwrap_or(0.0) - b.unwrap_or(0.0)).max(0.0)),
            },
        }
    }

    #[must_use]
    pub fn tokens(&self) -> u64 {
        self.input + self.output
    }
}

/// How a route reports cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CostRule {
    /// The signed-in plans and local models: tokens only.
    None,
    /// Claude Code with an API key: its own `total_cost_usd`.
    Reported,
    /// Codex with an API key: tokens times the settings prices.
    Priced,
}

#[derive(Debug, Default)]
pub struct Totals {
    done: Counts,
    session: Counts,
    helpers: Counts,
    helper_session: Counts,
    pub turns: u32,
    pub currency: Option<String>,
    pub model: Option<String>,
}

pub struct Delta {
    pub turn: u32,
    pub delta: Counts,
    pub total: Counts,
}

fn priced(price: &Price, c: &Counts) -> f64 {
    let fresh = c.input.saturating_sub(c.cached);
    #[allow(clippy::cast_precision_loss)]
    let cost = (fresh as f64 * price.input_per_mtok
        + c.cached as f64 * price.cached_input_per_mtok
        + c.output as f64 * price.output_per_mtok)
        / 1_000_000.0;
    cost
}

impl Totals {
    /// A new agent session starts counting from zero (Codex reports cumulative figures per
    /// session).
    pub fn next_session(&mut self) {
        self.done = self.done.plus(self.session);
        self.session = Counts::default();
    }

    pub fn next_helper_session(&mut self) {
        self.helpers = self.helpers.plus(self.helper_session);
        self.helper_session = Counts::default();
    }

    #[must_use]
    pub fn total(&self) -> Counts {
        self.done
            .plus(self.session)
            .plus(self.helpers)
            .plus(self.helper_session)
    }

    pub fn update(&mut self, update: &UsageUpdate, rule: CostRule, settings: &Settings) -> Delta {
        self.update_for(update, rule, settings, false)
    }

    pub fn update_helper(&mut self, update: &UsageUpdate, settings: &Settings) -> Delta {
        self.update_for(update, CostRule::None, settings, true)
    }

    fn update_for(
        &mut self,
        update: &UsageUpdate,
        rule: CostRule,
        settings: &Settings,
        helper: bool,
    ) -> Delta {
        let mut now = Counts {
            input: update.usage.input_tokens,
            cached: update.usage.cached_input_tokens,
            output: update.usage.output_tokens,
            cost: None,
        };
        match rule {
            CostRule::None => {}
            CostRule::Reported => {
                now.cost = update.cost_usd;
                if now.cost.is_some() {
                    self.currency = Some("USD".into());
                }
            }
            CostRule::Priced => {
                let price = self.model.as_ref().and_then(|m| settings.prices.get(m));
                if let Some(price) = price {
                    self.currency = Some(price.currency.clone());
                    now.cost = Some(priced(price, &now));
                }
            }
        }
        let session = if helper {
            &mut self.helper_session
        } else {
            &mut self.session
        };
        let delta = if update.cumulative {
            let delta = now.minus(*session);
            *session = now;
            delta
        } else {
            *session = session.plus(now);
            now
        };
        // A cumulative priced figure is priced on the running totals, not on a turn.
        self.turns += 1;
        Delta {
            turn: self.turns,
            delta,
            total: self.total(),
        }
    }

    /// The `usage` event of architecture section 15.
    #[must_use]
    pub fn event(&self, d: &Delta) -> Value {
        let mut event = json!({
            "turn": d.turn,
            "tokens_in": d.delta.input,
            "tokens_out": d.delta.output,
            "build_total": {"tokens_in": d.total.input, "tokens_out": d.total.output},
        });
        if let Some(cost) = d.delta.cost {
            event["cost"] = json!(cost);
        }
        if let Some(cost) = d.total.cost {
            event["build_total"]["cost"] = json!(cost);
        }
        if d.delta.cost.is_some() || d.total.cost.is_some() {
            event["currency"] = json!(self.currency);
        }
        event
    }
}

fn money(amount: f64, currency: &str) -> String {
    format!("{amount:.2} {currency}")
}

/// The sentence for the first cap the build has reached, if any.
#[must_use]
pub fn cap_reached(
    caps: &Caps,
    build: &Counts,
    currency: Option<&str>,
    month: &MonthTotals,
) -> Option<String> {
    let stop = |limit: String, per: &str| {
        Some(format!(
            "This build stopped at the limit of {limit} for one {per}. Raise the limit in Builder settings to continue."
        ))
    };
    if let (Some(cap), Some(cost)) = (caps.build_cost, build.cost)
        && cost >= cap
    {
        return stop(money(cap, currency.unwrap_or("USD")), "build");
    }
    if let Some(cap) = caps.build_tokens
        && build.tokens() >= cap
    {
        return stop(format!("{cap} tokens"), "build");
    }
    if let (Some(cap), Some(currency)) = (caps.month_cost, currency) {
        let spent = month.cost.get(currency).copied().unwrap_or(0.0) + build.cost.unwrap_or(0.0);
        if spent >= cap {
            return stop(money(cap, currency), "month");
        }
    }
    if let Some(cap) = caps.month_tokens
        && month.tokens_in + month.tokens_out + build.tokens() >= cap
    {
        return stop(format!("{cap} tokens"), "month");
    }
    None
}

#[cfg(test)]
mod tests {
    use agents::Usage;

    use super::*;

    fn update(input: u64, output: u64, cumulative: bool, cost: Option<f64>) -> UsageUpdate {
        UsageUpdate {
            usage: Usage {
                input_tokens: input,
                cached_input_tokens: 0,
                output_tokens: output,
            },
            cost_usd: cost,
            cumulative,
        }
    }

    #[test]
    fn per_turn_figures_add_and_cumulative_ones_replace() {
        let settings = Settings::default();
        let mut totals = Totals::default();
        totals.update(&update(100, 10, false, None), CostRule::None, &settings);
        let second = totals.update(&update(50, 5, false, None), CostRule::None, &settings);
        assert_eq!(second.total.input, 150);
        assert_eq!(second.turn, 2);
        let mut codex = Totals::default();
        codex.update(&update(100, 10, true, None), CostRule::None, &settings);
        let next = codex.update(&update(160, 30, true, None), CostRule::None, &settings);
        assert_eq!((next.delta.input, next.delta.output), (60, 20));
        assert_eq!(next.total.input, 160);
        codex.next_session();
        let fresh = codex.update(&update(40, 4, true, None), CostRule::None, &settings);
        assert_eq!(fresh.total.input, 200);
    }

    #[test]
    fn helper_usage_adds_without_recounting_the_main_session() {
        let settings = Settings::default();
        let mut totals = Totals::default();
        totals.update(&update(100, 10, true, None), CostRule::None, &settings);
        assert_eq!(
            totals
                .update_helper(&update(20, 3, true, None), &settings)
                .total
                .input,
            120
        );
        assert_eq!(
            totals
                .update_helper(&update(30, 5, true, None), &settings)
                .total
                .input,
            130
        );
        totals.next_helper_session();
        assert_eq!(
            totals
                .update(&update(150, 15, true, None), CostRule::None, &settings)
                .total
                .input,
            180
        );
    }

    #[test]
    fn the_reported_cost_shows_only_on_the_key_route() {
        let settings = Settings::default();
        let mut totals = Totals::default();
        let d = totals.update(&update(10, 1, false, Some(0.5)), CostRule::None, &settings);
        assert!(totals.event(&d).get("cost").is_none());
        let d = totals.update(
            &update(10, 1, false, Some(0.5)),
            CostRule::Reported,
            &settings,
        );
        let event = totals.event(&d);
        assert_eq!(event["cost"], 0.5);
        assert_eq!(event["currency"], "USD");
    }

    #[test]
    fn a_cap_stops_with_one_sentence() {
        let caps = Caps {
            build_cost: Some(2.0),
            ..Caps::default()
        };
        let build = Counts {
            cost: Some(2.5),
            ..Counts::default()
        };
        let said = cap_reached(&caps, &build, Some("USD"), &MonthTotals::default()).unwrap();
        assert_eq!(
            said,
            "This build stopped at the limit of 2.00 USD for one build. Raise the limit in Builder settings to continue."
        );
        assert!(
            cap_reached(
                &Caps::default(),
                &build,
                Some("USD"),
                &MonthTotals::default()
            )
            .is_none()
        );
        let month = Caps {
            month_tokens: Some(1000),
            ..Caps::default()
        };
        let totals = MonthTotals {
            tokens_in: 900,
            tokens_out: 50,
            ..MonthTotals::default()
        };
        let used = Counts {
            input: 40,
            output: 20,
            ..Counts::default()
        };
        assert!(
            cap_reached(&month, &used, None, &totals)
                .unwrap()
                .contains("1000 tokens for one month")
        );
    }
}
