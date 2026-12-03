//! Small helpers: time, ids, masking and sentence building.

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

/// Seconds since the epoch.
#[must_use]
pub fn epoch_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// The current time as RFC 3339 in UTC.
#[must_use]
pub fn iso_now() -> String {
    iso_at(epoch_now())
}

#[must_use]
pub fn iso_at(epoch: f64) -> String {
    harness::time::format_iso(epoch)
}

/// `YYYY-MM` of the current time.
#[must_use]
pub fn month_now() -> String {
    iso_now().chars().take(7).collect()
}

/// A kebab-case id from the first words of a request: at most three words, 40 characters.
#[must_use]
pub fn slug(text: &str) -> String {
    let words: Vec<String> = text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(3)
        .map(str::to_lowercase)
        .collect();
    let mut id = words.join("-");
    id.truncate(40);
    let id = id.trim_end_matches('-').to_owned();
    if id.is_empty() { "new-app".into() } else { id }
}

/// A short title for an app that has no `app.json` yet: the first words of the request.
#[must_use]
pub fn title_of(prompt: &str) -> String {
    let words: Vec<&str> = prompt.split_whitespace().take(3).collect();
    let mut title: String = words.join(" ");
    title = title
        .trim_matches(|c: char| !c.is_alphanumeric())
        .chars()
        .take(32)
        .collect();
    let mut chars = title.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => "New app".into(),
    }
}

/// Replaces the value of any key that can hold a secret or a person's identity with its length.
#[must_use]
pub fn mask(value: &Value) -> Value {
    const SENSITIVE: [&str; 8] = [
        "token",
        "secret",
        "password",
        "api_key",
        "apikey",
        "user_id",
        "user_name",
        "username",
    ];
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, v)| {
                    let lower = key.to_lowercase();
                    let hide = SENSITIVE.iter().any(|s| lower.contains(s))
                        || lower == "by"
                        || lower == "name" && map.contains_key("is_admin");
                    let out = if hide {
                        match v {
                            Value::String(s) => Value::String(format!("{} characters", s.len())),
                            Value::Null | Value::Bool(_) => v.clone(),
                            other => {
                                Value::String(format!("{} characters", other.to_string().len()))
                            }
                        }
                    } else {
                        mask(v)
                    };
                    (key.clone(), out)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(mask).collect()),
        other => other.clone(),
    }
}

/// "1 light", "3 lights", "2 binary sensors".
#[must_use]
pub fn count_noun(n: usize, domain: &str) -> String {
    let noun = domain.replace('_', " ");
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn slugs_take_three_words() {
        assert_eq!(
            slug("A laundry timer that lights the kitchen"),
            "a-laundry-timer"
        );
        assert_eq!(slug("!!!"), "new-app");
        assert!(slug(&"x".repeat(80)).len() <= 40);
    }

    #[test]
    fn titles_are_short_and_capitalised() {
        assert_eq!(title_of("show which lights are on"), "Show which lights");
        assert_eq!(title_of(""), "New app");
    }

    #[test]
    fn masking_hides_secrets_and_people_by_length() {
        let masked = mask(&json!({
            "api_key": "sk-abcdef", "settings": {"rounds": 5},
            "events": [{"user_id": "u1", "text": "hello"}],
            "user": {"name": "Alex", "is_admin": true},
        }));
        assert_eq!(masked["api_key"], "9 characters");
        assert_eq!(masked["settings"]["rounds"], 5);
        assert_eq!(masked["events"][0]["user_id"], "2 characters");
        assert_eq!(masked["events"][0]["text"], "hello");
        assert_eq!(masked["user"]["name"], "4 characters");
    }

    #[test]
    fn counts_pluralise_domains() {
        assert_eq!(count_noun(1, "light"), "1 light");
        assert_eq!(count_noun(3, "binary_sensor"), "3 binary sensors");
    }

    #[test]
    fn month_has_seven_characters() {
        assert_eq!(month_now().len(), 7);
    }
}
