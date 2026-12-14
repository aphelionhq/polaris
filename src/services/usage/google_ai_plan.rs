use serde_json::{Map, Value, json};

const PROVIDER: &str = "google-ai-plan";
const PLAN: &str = "Google AI Ultra";
const QUOTA_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1alpha/models";
const QUOTA_METHOD: &str = ":getUsagePerUserQuota";
const TOTAL: f64 = 100.0;

fn clamp_percent(value: f64) -> f64 {
    if !value.is_finite() {
        0.0
    } else {
        value.clamp(0.0, 100.0)
    }
}

fn quota_rows(model_id: &str, model_name: &str, body: &Value) -> Vec<(String, Value)> {
    let Some(items) = body["quotaItems"].as_array() else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for item in items {
        if !item.is_object() {
            continue;
        }
        let remaining = clamp_percent(item["remainingPercentage"].as_f64().unwrap_or(0.0));
        let typ = item["type"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let named = !typ.is_empty() && typ != "tokens";
        let key = if named {
            format!("{model_id}:{typ}")
        } else {
            model_id.to_string()
        };
        let label = if named {
            format!("{model_name} ({typ})")
        } else {
            model_name.to_string()
        };
        rows.push((
            key,
            json!({
                "name": label,
                "used": TOTAL - remaining,
                "total": TOTAL,
                "remaining": remaining,
                "remainingPercentage": remaining,
                "resetAt": item["resetTime"].as_str(),
                "unlimited": false,
            }),
        ));
    }
    rows
}

pub async fn get_usage(client: &reqwest::Client, access_token: &str) -> Value {
    if access_token.is_empty() {
        return json!({
            "plan": PLAN,
            "message": "Google AI Ultra access token not available."
        });
    }
    let Some(provider) = crate::providers::lookup(PROVIDER) else {
        return json!({
            "plan": PLAN,
            "message": "Google AI Ultra quota endpoint is not configured."
        });
    };
    if provider.models.is_empty() {
        return json!({
            "plan": PLAN,
            "message": "Google AI Ultra quota endpoint is not configured."
        });
    }

    let mut set = tokio::task::JoinSet::new();
    for model in &provider.models {
        let client = client.clone();
        let tok = access_token.to_owned();
        let id = model.id.clone();
        let name = model.name.clone().unwrap_or_else(|| model.id.clone());
        set.spawn(async move {
            let url = format!("{QUOTA_BASE_URL}/{id}{QUOTA_METHOD}");
            let resp = client
                .get(&url)
                .bearer_auth(&tok)
                .header("Accept", "application/json")
                .header(
                    "User-Agent",
                    crate::oauth::google_ai_plan::GOOGLE_AI_PLAN_USER_AGENT,
                )
                .timeout(std::time::Duration::from_secs(10))
                .send()
                .await;
            match resp {
                Ok(r) if r.status().is_success() => {
                    let bytes = r.bytes().await.unwrap_or_default();
                    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                    (0u16, quota_rows(&id, &name, &body))
                }
                Ok(r) => (r.status().as_u16(), Vec::new()),
                Err(_) => (0u16, Vec::new()),
            }
        });
    }

    let mut quotas = Map::new();
    let mut statuses = Vec::new();
    while let Some(res) = set.join_next().await {
        if let Ok((status, rows)) = res {
            if status != 0 {
                statuses.push(status);
            }
            for (k, v) in rows {
                quotas.insert(k, v);
            }
        }
    }

    if !quotas.is_empty() {
        return json!({ "plan": PLAN, "quotas": Value::Object(quotas) });
    }
    if statuses.contains(&401) {
        return json!({
            "plan": PLAN,
            "message": "Google AI Ultra authentication failed. Reconnect the account."
        });
    }
    if let Some(&st) = statuses.first() {
        if st == 403 {
            return json!({
                "plan": PLAN,
                "message": "This Google account doesn't have an eligible Google AI Ultra plan."
            });
        }
        return json!({
            "plan": PLAN,
            "message": format!("Google AI Ultra quota error ({st}).")
        });
    }
    json!({
        "plan": PLAN,
        "message": "Google AI Ultra returned no quota data."
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_quota_rows_for_token_and_named_buckets() {
        let body = json!({
            "quotaItems": [
                { "remainingPercentage": 72.5, "resetTime": "2026-12-15T00:00:00Z", "type": "tokens" },
                { "remainingPercentage": 120.0, "resetTime": "2026-12-15T00:00:00Z", "type": "images" }
            ]
        });
        let rows = quota_rows("gemini-4-hydrogen", "Gemini 4 Hydrogen", &body);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, "gemini-4-hydrogen");
        assert_eq!(rows[0].1["used"], 27.5);
        assert_eq!(rows[0].1["remainingPercentage"], 72.5);
        assert_eq!(rows[1].0, "gemini-4-hydrogen:images");
        assert_eq!(rows[1].1["remainingPercentage"], 100.0);
        assert_eq!(rows[1].1["name"], "Gemini 4 Hydrogen (images)");
    }
}
