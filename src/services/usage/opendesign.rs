use serde_json::{Map, Value, json};

const API_BASE: &str = "https://amr-api.open-design.ai/api/v1";
const WORKSPACES_URL: &str = "https://amr-api.open-design.ai/api/v1/workspaces";
const PLAN: &str = "OpenDesign Go";
const WINDOW_NAMES: &[(i64, &str)] = &[
    (18_000, "Session (5h)"),
    (604_800, "Weekly (7d)"),
];
pub const MISSING_CONTROL_KEY_MESSAGE: &str = "OpenDesign Go: control key not configured. Add the Control Key (vela_ctrl_...) from the quota card, or reconnect the provider with OpenDesign Sign-in; the runtime key sk-amr cannot read quota.";

fn parse_credits(value: &Value) -> Option<u128> {
    if let Some(n) = value.as_u64() {
        return Some(n as u128);
    }
    let raw = value.as_str()?.trim();
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u128>().ok()
}

fn remaining_percent_of(used: u128, limit: u128) -> Option<f64> {
    if limit == 0 {
        return None;
    }
    let clamped = used.min(limit);
    let remaining = limit - clamped;
    let scaled = ((remaining.saturating_mul(1_000_000_000)) / limit) as f64 / 10_000_000.0;
    Some((scaled.clamp(0.0, 100.0) * 100.0).round() / 100.0)
}

fn window_quota(window: &Value) -> Option<Value> {
    let used = parse_credits(&window["usedCredits"])?;
    let limit = parse_credits(&window["limitCredits"])?;
    if limit == 0 {
        return None;
    }
    let remaining_pct = remaining_percent_of(used, limit)?;
    Some(json!({
        "used": used as f64,
        "total": limit as f64,
        "remainingPercentage": remaining_pct,
        "resetAt": window["resetsAt"].as_str(),
        "unlimited": false,
    }))
}

fn plan_quotas(preflight: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    let cp = &preflight["codingPlan"];
    if cp["eligible"].as_bool() == Some(false) {
        return out;
    }
    let Some(windows) = cp["windows"].as_array() else {
        return out;
    };
    for (duration_s, name) in WINDOW_NAMES {
        if let Some(w) = windows
            .iter()
            .find(|w| w["durationSeconds"].as_i64() == Some(*duration_s))
            && let Some(q) = window_quota(w)
        {
            out.insert((*name).to_string(), q);
        }
    }
    out
}

fn balance_quota(body: &Value) -> Option<Value> {
    let raw = body["balanceUsd"].as_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    let dollars = raw.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0)?;
    Some(json!({
        "used": 0,
        "total": (dollars * 100.0).round() / 100.0,
        "remainingPercentage": 100,
        "resetAt": Value::Null,
        "unlimited": false,
        "unit": "USD",
    }))
}

async fn get_json(
    client: &reqwest::Client,
    url: &str,
    control_key: &str,
    workspace_id: Option<&str>,
) -> Result<Value, String> {
    let mut req = client
        .get(url)
        .bearer_auth(control_key.trim())
        .header("Accept", "application/json")
        .timeout(std::time::Duration::from_secs(10));
    if let Some(ws) = workspace_id {
        req = req.header("x-vela-workspace-id", ws);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let bytes = resp.bytes().await.unwrap_or_default();
    if !status.is_success() {
        let preview = String::from_utf8_lossy(&bytes);
        let snippet: String = preview.chars().take(120).collect();
        return Err(if snippet.is_empty() {
            format!("HTTP {}", status.as_u16())
        } else {
            format!("HTTP {}: {snippet}", status.as_u16())
        });
    }
    serde_json::from_slice::<Value>(&bytes).map_err(|_| "response was not JSON".to_string())
}

async fn resolve_workspace_id(
    client: &reqwest::Client,
    control_key: &str,
    psd: &Value,
) -> Result<String, String> {
    if let Some(pinned) = psd["opendesignWorkspaceId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Ok(pinned.to_string());
    }
    let body = get_json(client, WORKSPACES_URL, control_key, None).await?;
    let ids: Vec<String> = body["items"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|i| i["workspaceId"].as_str().map(str::trim).filter(|s| !s.is_empty()))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if ids.is_empty() {
        return Err("no workspace found for this Control Key".to_string());
    }
    if ids.len() > 1 {
        return Err(format!(
            "This Control Key sees {} workspaces ({}). Pick the account's workspace in the provider settings (providerSpecificData.opendesignWorkspaceId) so another workspace's quota is not shown here.",
            ids.len(),
            ids.join(", ")
        ));
    }
    Ok(ids[0].clone())
}

fn workspace_matches(body: &Value, workspace_id: &str) -> bool {
    body["workspaceId"]
        .as_str()
        .map(str::trim)
        .is_some_and(|w| w == workspace_id)
}

pub async fn get_usage(client: &reqwest::Client, psd: &Value) -> Value {
    let control_key = psd["opendesignControlKey"].as_str().map(str::trim).unwrap_or("");
    if control_key.is_empty() {
        return json!({ "plan": PLAN, "message": MISSING_CONTROL_KEY_MESSAGE });
    }
    let workspace_id = match resolve_workspace_id(client, control_key, psd).await {
        Ok(id) => id,
        Err(e) => {
            return json!({
                "plan": PLAN,
                "message": format!("Unable to resolve the OpenDesign workspace: {e}. Check the Control Key (vela_ctrl_...) or set workspaceId manually.")
            });
        }
    };
    let preflight_url = format!("{API_BASE}/workspaces/{workspace_id}/billing/preflight");
    let balance_url = format!("{API_BASE}/workspaces/{workspace_id}/wallet/balance");
    let (preflight, balance) = tokio::join!(
        get_json(client, &preflight_url, control_key, Some(&workspace_id)),
        get_json(client, &balance_url, control_key, Some(&workspace_id)),
    );

    let mut quotas = Map::new();
    let mut errors = Vec::new();
    match preflight {
        Err(e) => errors.push(format!("preflight: {e}")),
        Ok(ref body) if !workspace_matches(body, &workspace_id) => {
            errors.push("preflight: workspaceId mismatch".to_string());
        }
        Ok(ref body) => {
            for (k, v) in plan_quotas(body) {
                quotas.insert(k, v);
            }
        }
    }
    match balance {
        Err(e) => errors.push(format!("wallet: {e}")),
        Ok(ref body) if !workspace_matches(body, &workspace_id) => {
            errors.push("wallet: workspaceId mismatch".to_string());
        }
        Ok(ref body) => {
            if let Some(q) = balance_quota(body) {
                quotas.insert("Balance ($)".to_string(), q);
            }
        }
    }

    if quotas.is_empty() && errors.len() >= 2 {
        return json!({
            "plan": PLAN,
            "message": format!("Could not read OpenDesign Go quota — {}", errors.join("; "))
        });
    }
    if quotas.is_empty() {
        let tail = if errors.is_empty() {
            String::new()
        } else {
            format!(" ({})", errors.join("; "))
        };
        return json!({
            "plan": PLAN,
            "message": format!("OpenDesign Go is connected but this account reports no quota{tail}."),
            "quotas": {}
        });
    }
    json!({ "plan": PLAN, "quotas": Value::Object(quotas) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn u128_credit_math_preserves_precision_above_2_pow_53() {
        let pct = remaining_percent_of(1, 9_007_199_254_740_993).unwrap();
        assert_eq!(pct, 100.0);
        let half = remaining_percent_of(50_000, 100_000).unwrap();
        assert_eq!(half, 50.0);
    }

    #[test]
    fn parses_plan_windows_and_wallet_balance() {
        let preflight = json!({
            "workspaceId": "ws-1",
            "codingPlan": {
                "eligible": true,
                "windows": [
                    { "durationSeconds": 18000, "usedCredits": "25000", "limitCredits": "50000", "resetsAt": "2026-12-14T12:00:00Z" },
                    { "durationSeconds": 604800, "usedCredits": "75000", "limitCredits": "150000", "resetsAt": "2026-12-20T00:00:00Z" }
                ]
            }
        });
        let q = plan_quotas(&preflight);
        assert_eq!(q["Session (5h)"]["remainingPercentage"], 50.0);
        assert_eq!(q["Weekly (7d)"]["remainingPercentage"], 50.0);
        let bal = balance_quota(&json!({ "balanceUsd": "1.2500" })).unwrap();
        assert_eq!(bal["total"], 1.25);
        assert_eq!(bal["unit"], "USD");
    }
}
