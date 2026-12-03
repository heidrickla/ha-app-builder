use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One line of `usage.jsonl`, written when a build ends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageLine {
    pub build_id: String,
    pub app_id: String,
    /// RFC 3339 timestamp.
    pub at: String,
    pub provider: String,
    pub model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Present on the routes that report a cost.
    pub cost: Option<f64>,
    pub currency: Option<String>,
}

/// One line of `audit.jsonl`: who did what, when.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditLine {
    pub at: String,
    pub user_id: String,
    pub name: String,
    pub action: String,
    pub app_id: Option<String>,
    #[serde(default)]
    pub detail: Value,
}

/// Totals for one calendar month.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MonthTotals {
    pub tokens_in: u64,
    pub tokens_out: u64,
    /// Cost per currency; amounts in different currencies are never added.
    pub cost: BTreeMap<String, f64>,
}

/// Sums the lines whose `at` falls in `month`, given as `YYYY-MM`.
#[must_use]
pub fn month_totals(lines: &[UsageLine], month: &str) -> MonthTotals {
    let mut totals = MonthTotals::default();
    for line in lines.iter().filter(|l| l.at.starts_with(month)) {
        totals.tokens_in += line.input_tokens;
        totals.tokens_out += line.output_tokens;
        if let (Some(cost), Some(currency)) = (line.cost, &line.currency) {
            *totals.cost.entry(currency.clone()).or_insert(0.0) += cost;
        }
    }
    totals
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(at: &str, tin: u64, tout: u64, cost: Option<f64>) -> UsageLine {
        UsageLine {
            build_id: "b".into(),
            app_id: "a".into(),
            at: at.into(),
            provider: "claude_api_key".into(),
            model: "m".into(),
            input_tokens: tin,
            output_tokens: tout,
            cost,
            currency: cost.map(|_| "USD".into()),
        }
    }

    #[test]
    fn totals_cover_one_month_only() {
        let lines = [
            line("2026-10-31T23:59:00Z", 100, 10, Some(0.5)),
            line("2026-11-01T00:00:00Z", 7, 3, None),
            line("2026-10-02T08:00:00Z", 50, 5, Some(0.25)),
        ];
        let october = month_totals(&lines, "2026-10");
        assert_eq!((october.tokens_in, october.tokens_out), (150, 15));
        assert!((october.cost["USD"] - 0.75).abs() < 1e-9);
        let november = month_totals(&lines, "2026-11");
        assert_eq!(november.tokens_in, 7);
        assert!(november.cost.is_empty());
    }
}
