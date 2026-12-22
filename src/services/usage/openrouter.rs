use chrono::{DateTime, Utc};
use serde_json::{Value, json};

fn number(data: &Value, fields: &[&str]) -> Value {
    fields
        .iter()
        .find_map(|f| {
            let v = &data[*f];
            v.as_f64()
                .or_else(|| v.as_str()?.parse::<f64>().ok())
                .filter(|n| n.is_finite())
        })
        .map_or(json!(0), |n| json!(n))
}

fn quotas(key: &Value, credits: Option<&Value>, now: DateTime<Utc>) -> Value {
    let mut out = json!({});
    if key["is_free_tier"] != true {
        if let Some(credits) = credits.filter(|v| v.is_object()) {
            out["credits"] = json!({"name":"Credits","unit":"USD","used":number(credits,&["total_usage","used","spent","usage"]),"total":number(credits,&["total_credits","balance","credit_balance","limit"]),"resetAt":null});
        }
        let budget = &key["effective_budget"];
        if budget.is_object() {
            let reset = budget["resets_at"]
                .as_str()
                .and_then(crate::db::parse_timestamp);
            out["budget"] = json!({"name":"Budget","unit":"USD","used":number(budget,&["spend_usd"]),"total":number(budget,&["limit_usd"]),"resetAt":reset});
        }
    }
    let free = &key["free_model_daily_requests"];
    if free.is_object() {
        let reset = now
            .date_naive()
            .succ_opt()
            .and_then(|day| day.and_hms_opt(0, 0, 0))
            .map(|time| time.and_utc());
        out["free_requests"] = json!({"name":"Free requests","unit":"requests","used":number(free,&["used"]),"total":number(free,&["limit"]),"resetAt":reset});
    }
    out
}

pub(super) async fn get_usage(client: &reqwest::Client, key: &str) -> Value {
    let key = key.trim();
    if key.is_empty() {
        return json!({"message":"OpenRouter API key not available. Add a key to view usage."});
    }
    let request = |path| {
        client
            .get(format!("https://openrouter.ai/api/v1/{path}"))
            .bearer_auth(key)
            .header("accept", "application/json")
    };
    let Ok(response) = request("key").send().await else {
        return json!({"plan":"OpenRouter","message":"Unable to fetch OpenRouter usage right now.","quotas":{}});
    };
    let status = response.status();
    if matches!(status.as_u16(), 401 | 403) {
        return json!({"plan":"OpenRouter","message":"OpenRouter authentication failed. Check the API key."});
    }
    if !status.is_success() {
        return json!({"plan":"OpenRouter","message":format!("OpenRouter usage API error ({})",status.as_u16())});
    }
    async fn parse(response: reqwest::Response) -> Option<Value> {
        serde_json::from_slice(&response.bytes().await.ok()?).ok()
    }
    let Some(payload) = parse(response).await.filter(|v| v["data"].is_object()) else {
        return json!({"message":"OpenRouter usage response was not JSON."});
    };
    let details = &payload["data"];
    let credits = if details["is_free_tier"] == true {
        None
    } else {
        match request("credits").send().await {
            Ok(response) if response.status().is_success() => parse(response).await,
            _ => None,
        }
    };
    let credits = credits.as_ref().map(|v| v.get("data").unwrap_or(v));
    json!({"plan":"OpenRouter","quotas":quotas(details,credits,Utc::now())})
}

#[test]
fn paid_and_free_quotas_use_distinct_counters() {
    let mut key = json!({"effective_budget":{"limit_usd":5,"spend_usd":1},"free_model_daily_requests":{"used":2,"limit":50}});
    let credits = json!({"total_credits":20,"total_usage":3});
    let now = crate::db::parse_timestamp("2026-12-22T14:00:00Z").unwrap();
    let paid = quotas(&key, Some(&credits), now);
    assert_eq!(paid["budget"]["used"].as_f64(), Some(1.0));
    assert_eq!(paid["credits"]["total"].as_f64(), Some(20.0));
    key["is_free_tier"] = json!(true);
    let free = quotas(&key, Some(&credits), now);
    assert_eq!(free.as_object().unwrap().len(), 1);
    assert_eq!(free["free_requests"]["resetAt"], "2026-12-23T00:00:00Z");
}
