use chrono::{DateTime, Datelike, Duration, Local, Months, SecondsFormat, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const API_KEY_NAME_MAX_LENGTH: usize = 100;
pub const API_KEY_NOTE_MAX_LENGTH: usize = 500;
pub const KEY_LIMIT_MAX_USD: f64 = 1_000_000.0;
pub const KEY_LIMIT_MAX_TOKENS: f64 = 1_000_000_000_000.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyLimit {
    #[serde(rename = "type")]
    pub kind: String,
    pub value: f64,
    pub reset: String,
}

#[derive(Debug, Clone, Default)]
pub struct KeyLimitPatch {
    pub has_limit: bool,
    pub limit: Option<KeyLimit>,
    pub has_expires_at: bool,
    pub expires_at: Option<String>,
}

pub fn limit_from_columns(
    limit_type: Option<String>,
    limit_value: Option<f64>,
    limit_reset: Option<String>,
) -> Option<KeyLimit> {
    let kind = limit_type.filter(|s| matches!(s.as_str(), "usd" | "tokens"))?;
    let value = limit_value.filter(|v| v.is_finite() && *v > 0.0)?;
    let reset = limit_reset
        .filter(|s| matches!(s.as_str(), "never" | "daily" | "weekly" | "monthly"))
        .unwrap_or_else(|| "never".to_string());
    Some(KeyLimit { kind, value, reset })
}

pub fn is_key_expired(expires_at: Option<&str>, now: DateTime<Utc>) -> bool {
    expires_at
        .and_then(crate::db::parse_timestamp)
        .is_some_and(|dt| dt <= now)
}

pub fn limit_period_bounds(
    reset: &str,
    now_local: DateTime<Local>,
) -> (Option<DateTime<Utc>>, Option<DateTime<Utc>>) {
    let today = now_local.date_naive();
    let local_midnight = |date: chrono::NaiveDate| -> Option<DateTime<Utc>> {
        let naive = date.and_hms_opt(0, 0, 0)?;
        Local
            .from_local_datetime(&naive)
            .earliest()
            .or_else(|| Local.from_local_datetime(&naive).latest())
            .map(|dt| dt.with_timezone(&Utc))
    };
    match reset {
        "daily" => {
            let start = local_midnight(today);
            let end = local_midnight(today + Duration::days(1));
            (start, end)
        }
        "weekly" => {
            let offset = i64::from(now_local.weekday().num_days_from_monday());
            let monday = today - Duration::days(offset);
            let next_monday = monday + Duration::days(7);
            (local_midnight(monday), local_midnight(next_monday))
        }
        "monthly" => {
            let first = today.with_day(1).unwrap_or(today);
            let next = first.checked_add_months(Months::new(1));
            (local_midnight(first), next.and_then(local_midnight))
        }
        _ => (None, None),
    }
}

pub fn format_utc_millis(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn validate_key_limit_input(body: &Value) -> Result<KeyLimitPatch, String> {
    let mut patch = KeyLimitPatch::default();
    if let Some(limit_val) = body.get("limit") {
        patch.has_limit = true;
        if limit_val.is_null() {
            patch.limit = None;
        } else {
            let obj = limit_val
                .as_object()
                .ok_or_else(|| "limit must be an object or null".to_string())?;
            let kind = obj
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if !matches!(kind.as_str(), "usd" | "tokens") {
                return Err("limit.type must be \"usd\" or \"tokens\"".to_string());
            }
            let reset = obj
                .get("reset")
                .and_then(Value::as_str)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or("never")
                .to_string();
            if !matches!(reset.as_str(), "never" | "daily" | "weekly" | "monthly") {
                return Err(
                    "limit.reset must be \"never\", \"daily\", \"weekly\", or \"monthly\""
                        .to_string(),
                );
            }
            let value = obj
                .get("value")
                .and_then(|v| {
                    v.as_f64()
                        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
                })
                .ok_or_else(|| "limit.value must be a positive number".to_string())?;
            let max = if kind == "usd" {
                KEY_LIMIT_MAX_USD
            } else {
                KEY_LIMIT_MAX_TOKENS
            };
            if !value.is_finite() || value <= 0.0 || value > max {
                return Err(format!("limit.value must be between 0 and {max}"));
            }
            if kind == "tokens" && value.fract() != 0.0 {
                return Err("Token limit must be a whole number".to_string());
            }
            patch.limit = Some(KeyLimit { kind, value, reset });
        }
    }
    if let Some(exp_val) = body.get("expiresAt") {
        patch.has_expires_at = true;
        if exp_val.is_null() {
            patch.expires_at = None;
        } else if let Some(s) = exp_val.as_str() {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                patch.expires_at = None;
            } else {
                let dt = crate::db::parse_timestamp(trimmed)
                    .ok_or_else(|| "expiresAt must be a valid date".to_string())?;
                patch.expires_at = Some(format_utc_millis(dt));
            }
        } else {
            return Err("expiresAt must be a valid date".to_string());
        }
    }
    Ok(patch)
}

pub fn format_limit_amount(limit_type: &str, amount: f64) -> String {
    if limit_type == "usd" {
        return format!("${amount:.2}");
    }
    let abs = amount.abs();
    let fmt = if abs >= 1_000_000_000.0 {
        format!("{:.1}B", amount / 1_000_000_000.0)
    } else if abs >= 1_000_000.0 {
        format!("{:.1}M", amount / 1_000_000.0)
    } else if abs >= 1_000.0 {
        format!("{:.1}K", amount / 1_000.0)
    } else {
        format!("{}", amount.round() as i64)
    };
    format!("{fmt} tokens")
}

pub fn key_limit_status(
    limit: Option<&KeyLimit>,
    expires_at: Option<&str>,
    usage: Option<(f64, i64)>,
    now_local: DateTime<Local>,
) -> Value {
    let expired = is_key_expired(expires_at, now_local.with_timezone(&Utc));
    match (limit, expires_at) {
        (None, None) => Value::Null,
        (None, Some(exp)) => json!({
            "expired": expired,
            "expiresAt": exp,
            "limit": Value::Null,
        }),
        (Some(lim), _) => {
            let (cost_used, tokens_used) = usage.unwrap_or((0.0, 0));
            let used = if lim.kind == "usd" {
                cost_used
            } else {
                tokens_used as f64
            };
            let ratio = if lim.value > 0.0 { used / lim.value } else { 0.0 };
            let blocked = used >= lim.value;
            let (_, end) = limit_period_bounds(&lim.reset, now_local);
            let resets_at = end.map(format_utc_millis);
            json!({
                "expired": expired,
                "expiresAt": expires_at,
                "limit": {
                    "type": lim.kind,
                    "value": lim.value,
                    "reset": lim.reset,
                },
                "used": used,
                "ratio": ratio,
                "blocked": blocked,
                "resetsAt": resets_at,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn validate_key_limit_input_checks_bounds_whole_tokens_and_expiry() {
        let valid = json!({
            "limit": { "type": "usd", "value": 12.5, "reset": "monthly" },
            "expiresAt": "2030-01-01T00:00:00Z"
        });
        let patch = validate_key_limit_input(&valid).unwrap();
        assert!(patch.has_limit);
        let lim = patch.limit.unwrap();
        assert_eq!(lim.kind, "usd");
        assert_eq!(lim.value, 12.5);
        assert_eq!(lim.reset, "monthly");
        assert_eq!(patch.expires_at.as_deref(), Some("2030-01-01T00:00:00.000Z"));

        let float_tok = json!({ "limit": { "type": "tokens", "value": 10.5, "reset": "daily" } });
        assert!(validate_key_limit_input(&float_tok).is_err());

        let bad_exp = json!({ "expiresAt": "not-a-date" });
        assert!(validate_key_limit_input(&bad_exp).is_err());

        let clear_exp = json!({ "expiresAt": "" });
        let cleared = validate_key_limit_input(&clear_exp).unwrap();
        assert!(cleared.has_expires_at);
        assert!(cleared.expires_at.is_none());
    }

    #[test]
    fn limit_period_bounds_uses_monday_start_for_weekly() {
        // Wednesday 2026-12-09 -> Monday 2026-12-07..2026-12-14 local
        let naive = chrono::NaiveDate::from_ymd_opt(2026, 12, 9)
            .unwrap()
            .and_hms_opt(15, 30, 0)
            .unwrap();
        let now_local = Local.from_local_datetime(&naive).unwrap();
        let (start, end) = limit_period_bounds("weekly", now_local);
        assert!(start.is_some() && end.is_some());
        assert_eq!(end.unwrap() - start.unwrap(), Duration::days(7));

        let (ns, ne) = limit_period_bounds("never", now_local);
        assert!(ns.is_none() && ne.is_none());
    }

    #[test]
    fn key_limit_status_reports_expired_blocked_and_null() {
        let now_local = Local::now();
        assert!(key_limit_status(None, None, None, now_local).is_null());

        let exp_only = key_limit_status(None, Some("2020-01-01T00:00:00Z"), None, now_local);
        assert_eq!(exp_only["expired"], true);
        assert!(exp_only["limit"].is_null());

        let lim = KeyLimit {
            kind: "tokens".to_string(),
            value: 1000.0,
            reset: "daily".to_string(),
        };
        let status = key_limit_status(Some(&lim), None, Some((0.0, 1200)), now_local);
        assert_eq!(status["blocked"], true);
        assert_eq!(status["used"], 1200.0);
        assert!(status["resetsAt"].is_string());
    }
}
