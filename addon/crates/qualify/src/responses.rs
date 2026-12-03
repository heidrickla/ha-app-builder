//! The Responses API check and the long-prompt confirmation (architecture section 14).

use std::time::Duration;

use serde_json::{Value, json};

use crate::config::MIN_CONTEXT;
use crate::http::{Http, Reply};

/// The size the confirmation prompt is aimed at, in tokens. The context window must be at
/// least `MIN_CONTEXT`, so this leaves room for the answer.
pub const TARGET_TOKENS: u64 = 31_000;
/// Fewer input tokens than this means the server cut the prompt.
pub const MIN_INPUT_TOKENS: u64 = 30_000;

const _: () = assert!(TARGET_TOKENS + 64 < MIN_CONTEXT);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResponsesCheck {
    Offered,
    /// `POST <base>/responses` answered with this status for a path that does not exist.
    NotOffered(u16),
    /// The path exists but the plain request failed.
    Failed(String),
}

/// The text a Responses answer holds.
pub(crate) fn output_text(answer: &Value) -> String {
    let mut text = String::new();
    if let Some(top) = answer.get("output_text").and_then(Value::as_str) {
        text.push_str(top);
    }
    for item in answer
        .get("output")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        for part in item
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(piece) = part.get("text").and_then(Value::as_str) {
                text.push_str(piece);
            }
        }
    }
    text
}

fn input_tokens(answer: &Value) -> Option<u64> {
    answer
        .pointer("/usage/input_tokens")
        .and_then(Value::as_u64)
}

pub(crate) async fn check_responses(
    http: &Http,
    base: &str,
    model: &str,
    timeout: Duration,
) -> ResponsesCheck {
    let reply = http
        .post(
            &format!("{base}/responses"),
            &json!({"model": model, "input": "Reply with the single word ready.",
                    "max_output_tokens": 16, "store": false}),
            Some(timeout),
        )
        .await;
    match &reply {
        Reply::Http { status, .. } if matches!(*status, 404 | 405 | 501) => {
            ResponsesCheck::NotOffered(*status)
        }
        Reply::Http { .. } => match reply.json() {
            Some(v) if v.get("output").is_some() || v.get("output_text").is_some() => {
                ResponsesCheck::Offered
            }
            Some(_) => ResponsesCheck::Failed("the answer is not a Responses object".into()),
            None => ResponsesCheck::Failed(reply.describe()),
        },
        Reply::Transport(why) => ResponsesCheck::Failed(why.clone()),
    }
}

/// A random eight-letter word from the run's random source.
fn code_word() -> String {
    agents::random_token()
        .bytes()
        .filter(u8::is_ascii_alphanumeric)
        .take(8)
        .map(|b| char::from(b'a' + b % 26))
        .collect()
}

/// The confirmation prompt: the code word, `lines` numbered filler lines, the question.
pub(crate) fn prompt(code: &str, lines: u64) -> String {
    use std::fmt::Write as _;
    let mut text = String::with_capacity(usize::try_from(lines).unwrap_or(0) * 48 + 128);
    let _ = writeln!(text, "{code}");
    for i in 1..=lines {
        let _ = writeln!(text, "Line {i:05}: nothing to report on this line.");
    }
    text.push_str("What was the code word on the first line? Answer with the word only.");
    text
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LongPrompt {
    Confirmed {
        input_tokens: u64,
    },
    /// The server read fewer tokens than it was sent.
    Cut {
        read: u64,
    },
    /// The model did not give the code word back.
    NotRecalled {
        read: u64,
    },
    /// The answer carried no token count.
    NoUsage,
    Failed(String),
}

async fn ask(
    http: &Http,
    base: &str,
    model: &str,
    input: &str,
    timeout: Duration,
) -> Result<Value, LongPrompt> {
    let reply = http
        .post(
            &format!("{base}/responses"),
            &json!({"model": model, "input": input, "max_output_tokens": 64, "store": false}),
            Some(timeout),
        )
        .await;
    reply
        .json()
        .ok_or_else(|| LongPrompt::Failed(reply.describe()))
}

/// How many filler lines make about `TARGET_TOKENS` tokens, from two short requests that
/// give the server's own count per line. `None` when the server reports no token counts.
async fn lines_for_target(
    http: &Http,
    base: &str,
    model: &str,
    code: &str,
    timeout: Duration,
) -> Result<Option<u64>, LongPrompt> {
    const SMALL: u64 = 100;
    const LARGE: u64 = 300;
    let small = input_tokens(&ask(http, base, model, &prompt(code, SMALL), timeout).await?);
    let large = input_tokens(&ask(http, base, model, &prompt(code, LARGE), timeout).await?);
    let (Some(small), Some(large)) = (small, large) else {
        return Ok(None);
    };
    if large <= small {
        return Ok(None);
    }
    // Thousandths of a token, so whole numbers carry the arithmetic.
    let per_line = (large - small) * 1000 / (LARGE - SMALL);
    let fixed = (small * 1000).saturating_sub(per_line * SMALL);
    let lines = (TARGET_TOKENS * 1000)
        .saturating_sub(fixed)
        .div_ceil(per_line);
    Ok(Some(lines.max(1)))
}

pub(crate) async fn confirm_long_prompt(
    http: &Http,
    base: &str,
    model: &str,
    timeout: Duration,
) -> LongPrompt {
    let code = code_word();
    let lines = match lines_for_target(http, base, model, &code, timeout).await {
        Ok(Some(lines)) => lines,
        Ok(None) => return LongPrompt::NoUsage,
        Err(failure) => return failure,
    };
    let answer = match ask(http, base, model, &prompt(&code, lines), timeout).await {
        Ok(answer) => answer,
        Err(failure) => return failure,
    };
    let Some(read) = input_tokens(&answer) else {
        return LongPrompt::NoUsage;
    };
    if read < MIN_INPUT_TOKENS {
        return LongPrompt::Cut { read };
    }
    if output_text(&answer).contains(&code) {
        LongPrompt::Confirmed { input_tokens: read }
    } else {
        LongPrompt::NotRecalled { read }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_word_is_eight_letters() {
        let word = code_word();
        assert_eq!(word.len(), 8);
        assert!(word.bytes().all(|b| b.is_ascii_lowercase()));
        assert_ne!(word, code_word());
    }

    #[test]
    fn the_prompt_starts_with_the_word_and_ends_with_the_question() {
        let text = prompt("abcdefgh", 3);
        assert!(text.starts_with("abcdefgh\nLine 00001"));
        assert!(text.contains("Line 00003"));
        assert!(!text.contains("Line 00004"));
        assert!(text.ends_with("Answer with the word only."));
    }

    #[test]
    fn output_text_reads_both_answer_shapes() {
        let nested = json!({"output": [{"type": "message", "content": [{"type": "output_text", "text": "ab"}, {"type": "output_text", "text": "cd"}]}]});
        assert_eq!(output_text(&nested), "abcd");
        assert_eq!(output_text(&json!({"output_text": "x"})), "x");
        assert_eq!(output_text(&json!({})), "");
    }
}
