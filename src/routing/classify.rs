//! Upstream error classification. Port of `accountFallback.js` and the OpenCode 429 rules
//! in `executors/opencode.js`.
use serde_json::Value;
use std::time::Duration;

pub const LONG_COOLDOWN: Duration = Duration::from_secs(120);
pub const TRANSIENT_COOLDOWN: Duration = Duration::from_secs(30);
pub const MAX_RATE_LIMIT_COOLDOWN: Duration = Duration::from_secs(30 * 60);
pub const OVERLOAD_MAX_ATTEMPTS: u32 = 8;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Verdict {
    /// Credential at fault: cool the account for a fixed duration.
    Fixed(Duration),
    /// OpenCode quota window: cool until the reported reset (epoch ms). Never retried.
    Quota { reset_ms: u64 },
    /// OpenCode transient "overloaded" 429: retry the same account with delay.
    Overload,
    /// Rate-limit style: cool with exponential backoff per account.
    Backoff,
    /// The request itself is bad: do not touch the account, return the error.
    RequestScoped,
}

const BACKOFF_TEXT: [&str; 8] = [
    "rate limit",
    "too many requests",
    "quota exceeded",
    "capacity",
    "rate_limit_exceeded",
    "tokens per minute",
    "requests per minute",
    "exceeded your current quota",
];

pub fn is_rate_limit_text(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("overloaded") || BACKOFF_TEXT.iter().any(|t| lower.contains(t))
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Codex answers HTTP 400 when one ChatGPT account cannot serve a model; another account can
/// (upstream errorConfig.js treats it as a per-account cooldown, so fallback continues).
pub fn is_codex_unsupported_model(message: &str) -> bool {
    message.to_ascii_lowercase().contains("model is not supported when using codex with a chatgpt account")
}

#[test]
fn codex_unsupported_model_is_account_scoped() {
    assert!(is_codex_unsupported_model("The 'gpt-6.1-terra' model is not supported when using Codex with a ChatGPT account."));
    assert!(!is_codex_unsupported_model("invalid request: messages required"));
    assert_eq!(classify("codex", 400, "The 'gpt-6.1-terra' model is not supported when using Codex with a ChatGPT account.", 0), Verdict::Fixed(MAX_RATE_LIMIT_COOLDOWN));
    assert_eq!(classify("codex", 400, "invalid request", 0), Verdict::RequestScoped);
}

/// `retry_after` is the upstream `retry-after` header in seconds, when present.
pub fn classify(provider: &str, status: u16, body: &str, now_ms: u64) -> Verdict {
    classify_with_retry_after(provider, status, body, None, now_ms)
}

pub fn classify_with_retry_after(
    provider: &str,
    status: u16,
    body: &str,
    retry_after: Option<Duration>,
    now_ms: u64,
) -> Verdict {
    let lower = body.to_ascii_lowercase();
    if provider == "codex" && is_codex_unsupported_model(body) {
        return Verdict::Fixed(MAX_RATE_LIMIT_COOLDOWN);
    }
    let backoff_hit = is_rate_limit_text(&lower);
    if (400..500).contains(&status) && !matches!(status, 401 | 402 | 403 | 404 | 429) && !backoff_hit {
        return Verdict::RequestScoped;
    }
    if status == 429 && provider == "opencode" {
        if let Some(reset_ms) = quota_reset_ms(body, now_ms).or_else(|| {
            retry_after
                .filter(|d| !d.is_zero())
                .map(|d| now_ms.saturating_add(d.as_millis().min(u64::MAX as u128) as u64))
        }) {
            return Verdict::Quota { reset_ms };
        }
        let message = serde_json::from_str::<Value>(body)
            .ok()
            .map(|v| {
                v.get("error")
                    .and_then(|e| e.get("message"))
                    .or_else(|| v.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase()
            })
            .unwrap_or_else(|| lower.clone());
        if message.contains("overload") {
            return Verdict::Overload;
        }
    }
    if status == 429 || backoff_hit {
        // Upstream-stated wait wins over our own backoff, capped like quota cooldowns.
        if let Some(wait) = retry_after.or_else(|| {
            quota_reset_ms(body, now_ms).map(|r| Duration::from_millis(r.saturating_sub(now_ms)))
        }) {
            return Verdict::Fixed(wait.min(MAX_RATE_LIMIT_COOLDOWN));
        }
        return Verdict::Backoff;
    }
    if status == 403 && (lower.contains("105") || lower.contains("login expired")) {
        return Verdict::Fixed(Duration::from_secs(1800));
    }
    match status {
        401..=404 => Verdict::Fixed(LONG_COOLDOWN),
        _ => Verdict::Fixed(TRANSIENT_COOLDOWN),
    }
}

/// `error.resets_at` (unix s, future only), else `error.resets_in_seconds`.
fn quota_reset_ms(body: &str, now_ms: u64) -> Option<u64> {
    let v: Value = serde_json::from_str(body).ok()?;
    let err = v.get("error")?;
    if let Some(at) = err
        .get("resets_at")
        .and_then(Value::as_u64)
        .filter(|s| *s > 0)
        && at.saturating_mul(1000) > now_ms
    {
        return Some(at.saturating_mul(1000));
    }
    let secs = err
        .get("resets_in_seconds")
        .and_then(Value::as_f64)
        .filter(|s| *s > 0.0)?;
    Some(now_ms.saturating_add((secs * 1000.0) as u64))
}

/// Overloaded 429 retry delay: 800ms, doubling, capped at 4s.
pub fn overload_delay(attempt: u32) -> Duration {
    let ms = 800u64.saturating_mul(1u64 << (attempt.saturating_sub(1)).min(10));
    Duration::from_millis(ms.min(4000))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_wording_on_413_and_503_triggers_backoff() {
        let groq_413 = r#"{"error":{"message":"Request too large for model ...","type":"tokens","code":"rate_limit_exceeded"}}"#;
        assert_eq!(classify("groq", 413, groq_413, 0), Verdict::Backoff);
        assert_eq!(
            classify("openai", 413, "Limit: 6000 tokens per minute", 0),
            Verdict::Backoff
        );
        assert_eq!(
            classify("openai", 429, "Too many requests per minute", 0),
            Verdict::Backoff
        );
        assert_eq!(
            classify("gemini", 503, "You exceeded your current quota", 0),
            Verdict::Backoff
        );
        assert_eq!(
            classify("openai", 413, "Payload too large for the endpoint", 0),
            Verdict::RequestScoped
        );
        assert_eq!(
            classify("openai", 503, "upstream exploded", 0),
            Verdict::Fixed(TRANSIENT_COOLDOWN)
        );
    }
}
