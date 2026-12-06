use crate::services::usage_shared::{parse_reset_time, to_finite_number};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

static CACHE: OnceLock<Mutex<HashMap<String, (Instant, Value)>>> = OnceLock::new();
static COOLDOWN: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
static INFLIGHT: OnceLock<Mutex<HashMap<String, std::sync::Weak<tokio::sync::Mutex<()>>>>> =
    OnceLock::new();
fn cache() -> &'static Mutex<HashMap<String, (Instant, Value)>> {
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}
fn headers(request: reqwest::RequestBuilder, token: &str) -> reqwest::RequestBuilder {
    request
        .bearer_auth(token)
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("anthropic-version", "2023-06-01")
        .header("user-agent", format!("claude-cli/{} (external, cli)", crate::services::claude_cloak::CLAUDE_CLI_VERSION))
}
fn grants(block: &Value) -> Value {
    let Some(all) = block["grants"]
        .as_array()
        .filter(|_| block["eligible"] == true)
    else {
        return Value::Null;
    };
    let usable: Vec<_> = all
        .iter()
        .filter(|g| {
            g["id"].as_str().is_some_and(|s| !s.is_empty())
                && g["paused"] != true
                && to_finite_number(&g["resets_left"], 0.0) > 0.0
        })
        .collect();
    let next = usable
        .iter()
        .copied()
        .find(|g| g["id"] == block["next_grant_id"])
        .or_else(|| usable.first().copied())
        .unwrap_or(&Value::Null);
    let items:Vec<_>=all.iter().filter(|g|g["id"].as_str().is_some_and(|s|!s.is_empty())).map(|g|json!({"id":g["id"],"label":g["label"].as_str().unwrap_or(""),"resetsLeft":to_finite_number(&g["resets_left"],0.0),"resetsTotal":to_finite_number(&g["resets_total"],0.0),"startsAt":g["starts_at"],"endsAt":g["ends_at"],"clears":g["clears"].as_array().cloned().unwrap_or_default(),"paused":g["paused"]==true,"usableNow":g["usable_now"]==true,"useRequiresLimit":g["use_requires_limit"]!=false})).collect();
    json!({"availableCount":usable.iter().map(|g|to_finite_number(&g["resets_left"],0.0)).sum::<f64>(),"nextGrantId":next["id"],"expiresAt":next["ends_at"],"clears":next["clears"].as_array().cloned().unwrap_or_default(),"cooldownUntil":block["cooldown_until"],"weeklyResetsAt":block["weekly_resets_at"],"grants":items})
}
fn parse(data: &Value) -> Value {
    let mut quotas = serde_json::Map::new();
    let mut add = |name: String, w: &Value| {
        if let Some(used) = w["utilization"].as_f64() {
            let remaining = (100.0 - used).max(0.0);
            quotas.insert(name,json!({"used":used,"total":100,"remaining":remaining,"remainingPercentage":remaining,"resetAt":parse_reset_time(&w["resets_at"]),"unlimited":false}));
        }
    };
    add("session (5h)".into(), &data["five_hour"]);
    add("weekly (7d)".into(), &data["seven_day"]);
    if let Some(obj) = data.as_object() {
        for (k, v) in obj {
            if let Some(name) = k.strip_prefix("seven_day_") {
                add(format!("weekly {name} (7d)"), v);
            }
        }
    }
    if let Some(limits) = data["limits"].as_array() {
        for l in limits {
            if l["kind"] != "weekly_scoped" {
                continue;
            }
            let name = l["scope"]["model"]["display_name"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_lowercase();
            if name.is_empty() {
                continue;
            }
            if let Some(percent) = l["percent"].as_f64() {
                add(
                    format!("weekly {name} (7d)"),
                    &json!({"utilization":percent.clamp(0.0,100.0),"resets_at":l["resets_at"]}),
                );
            }
        }
    }
    json!({"plan":"Claude Code","extraUsage":data["extra_usage"],"resetCredits":grants(&data["cedar_ember"]),"quotas":quotas})
}
pub async fn get_usage(
    client: &reqwest::Client,
    oauth: &str,
    settings: &str,
    org_url: &str,
    token: &str,
    force: bool,
) -> Value {
    let lock = {
        let mut locks = INFLIGHT
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap();
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(token).and_then(|lock| lock.upgrade()) {
            lock
        } else {
            let lock = std::sync::Arc::new(tokio::sync::Mutex::new(()));
            locks.insert(token.to_owned(), std::sync::Arc::downgrade(&lock));
            lock
        }
    };
    let _guard = lock.lock().await;
    // Upstream manual force opts out of both fresh and stale cache reads.
    let stale = cache().lock().unwrap().get(token).cloned().filter(|_| !force);
    if !force {
        if let Some((at, value)) = &stale {
            if at.elapsed() < Duration::from_secs(300) {
                return value.clone();
            }
        }
    }
    let cooldown = COOLDOWN
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap()
        .get(token)
        .is_some_and(|t| t.elapsed() < Duration::from_secs(180));
    if !cooldown {
        match headers(client.get(format!("{oauth}?cedar_ember=1")), token)
            .send()
            .await
        {
            Ok(response) if response.status().is_success() => {
                match serde_json::from_str::<Value>(&response.text().await.unwrap_or_default()){Ok(data)=>{let result=parse(&data);cache().lock().unwrap().insert(token.to_owned(),(Instant::now(),result.clone()));return result;},Err(e)=>return stale.map(|(_,v)|v).unwrap_or_else(||json!({"message":format!("Claude connected. Unable to fetch usage: {e}")}))}
            }
            Ok(response) => {
                if response.status().as_u16() == 429 {
                    COOLDOWN
                        .get()
                        .unwrap()
                        .lock()
                        .unwrap()
                        .insert(token.to_owned(), Instant::now());
                }
            }
            Err(e) => {
                return stale.map(|(_, v)| v).unwrap_or_else(
                    || json!({"message":format!("Claude connected. Unable to fetch usage: {e}")}),
                );
            }
        }
    }
    let result=async {let r=client.get(settings).bearer_auth(token).header("anthropic-version","2023-06-01").send().await.map_err(|e|e.to_string())?;if !r.status().is_success(){return Ok(json!({"message":"Claude connected. Usage API requires admin permissions."}));}let data:Value=serde_json::from_str(&r.text().await.map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;if let Some(org)=data["organization_id"].as_str(){let r=client.get(org_url.replace("{org_id}",org)).bearer_auth(token).header("anthropic-version","2023-06-01").send().await.map_err(|e|e.to_string())?;if r.status().is_success(){let usage:Value=serde_json::from_str(&r.text().await.map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;return Ok(json!({"plan":data["plan"].as_str().unwrap_or("Unknown"),"organization":data["organization_name"],"quotas":usage}));}}Ok(json!({"plan":data["plan"].as_str().unwrap_or("Unknown"),"organization":data["organization_name"],"message":"Claude connected. Usage details require admin access."}))}.await.unwrap_or_else(|e:String|json!({"message":format!("Claude connected. Unable to fetch usage: {e}")}));
    if result.get("quotas").is_some() {
        cache()
            .lock()
            .unwrap()
            .insert(token.to_owned(), (Instant::now(), result.clone()));
        return result;
    }
    if !force {
        return stale.map(|(_, v)| v).unwrap_or(result);
    }
    result
}
pub async fn consume_reset_grant(
    client: &reqwest::Client,
    profile_url: &str,
    reset_url: &str,
    token: &str,
    id: &str,
) -> Result<Value, String> {
    if token.is_empty() {
        return Err("No Claude access token available. Please re-authorize the connection.".into());
    }
    if id.is_empty()
        || id.len() > 40
        || !id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
    {
        return Err("Invalid reset grant id.".into());
    }
    let response = headers(client.get(profile_url), token)
        .header("content-type", "application/json")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = response.status();
    let profile: Value =
        serde_json::from_str(&response.text().await.unwrap_or_default()).unwrap_or(Value::Null);
    let org = profile["organization"]["uuid"]
        .as_str()
        .filter(|s| !s.is_empty());
    if !status.is_success() || org.is_none() {
        return Err(format!(
            "Cannot resolve Claude organization ({}).",
            status.as_u16()
        ));
    }
    let response = headers(
        client.post(reset_url.replace("{org_id}", org.unwrap())),
        token,
    )
    .header("content-type", "application/json")
    .body(
        json!({"program":"cedar_ember","grant_id":id,"request_id":super::request_id()?})
            .to_string(),
    )
    .send()
    .await
    .map_err(|e| e.to_string())?;
    let status = response.status();
    let data: Value =
        serde_json::from_str(&response.text().await.unwrap_or_default()).unwrap_or(Value::Null);
    cache().lock().unwrap().remove(token);
    Ok(
        json!({"ok":status.is_success()&&data["result"]=="reset","status":status.as_u16(),"result":data["result"],"reason":data["reason"],"resetsLeft":data["resets_left"],"message":data["error"]["message"]}),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    #[tokio::test]
    async fn oauth_quota() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a = l.local_addr().unwrap();
        let t = tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut b = [0; 2048];
            let n = s.read(&mut b).await.unwrap();
            let request = String::from_utf8_lossy(&b[..n]);
            for expected in ["cedar_ember=1", "anthropic-beta: oauth-2025-04-20", "anthropic-version: 2023-06-01", "user-agent: claude-cli/2.1.337 (external, cli)"] {
                assert!(request.contains(expected), "missing {expected}");
            }
            let body = r#"{"five_hour":{"utilization":60},"cedar_ember":{"eligible":true,"grants":[{"id":"g1","resets_left":2}]}}"#;
            s.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        });
        let result = get_usage(
            &reqwest::Client::new(),
            &format!("http://{a}"),
            "",
            "",
            "secret",
            true,
        )
        .await;
        t.await.unwrap();
        assert_eq!(result["quotas"]["session (5h)"]["remaining"], 40.0);
        assert_eq!(result["resetCredits"]["availableCount"], 2.0);
    }

    #[tokio::test]
    async fn oauth_failures_fall_back_and_only_429_cools_down() {
        use axum::{Router, http::StatusCode, routing::get};
        use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};

        for status in [StatusCode::TOO_MANY_REQUESTS, StatusCode::UNAUTHORIZED, StatusCode::INTERNAL_SERVER_ERROR] {
            let oauth_calls = Arc::new(AtomicUsize::new(0));
            let settings_calls = Arc::new(AtomicUsize::new(0));
            let app = Router::new()
                .route("/oauth", get({
                    let calls = oauth_calls.clone();
                    move || async move { calls.fetch_add(1, Ordering::SeqCst); status }
                }))
                .route("/settings", get({
                    let calls = settings_calls.clone();
                    move || async move { calls.fetch_add(1, Ordering::SeqCst); StatusCode::FORBIDDEN }
                }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let client = reqwest::Client::new();
            let token = format!("failure-{base}");
            let good = json!({"plan":"Claude Code","quotas":{"session (5h)":{"remaining":42}}});
            cache().lock().unwrap().insert(token.clone(), (Instant::now() - Duration::from_secs(301), good.clone()));
            for _ in 0..2 {
                assert_eq!(get_usage(&client, &format!("{base}/oauth"), &format!("{base}/settings"), "", &token, false).await, good);
            }
            assert_eq!(oauth_calls.load(Ordering::SeqCst), if status == StatusCode::TOO_MANY_REQUESTS { 1 } else { 2 });
            assert_eq!(settings_calls.load(Ordering::SeqCst), 2);
            // Manual force skips stale data, but never bypasses the 429 cooldown.
            let forced = get_usage(&client, &format!("{base}/oauth"), &format!("{base}/settings"), "", &token, true).await;
            assert_eq!(forced["message"], "Claude connected. Usage API requires admin permissions.");
            assert_eq!(oauth_calls.load(Ordering::SeqCst), if status == StatusCode::TOO_MANY_REQUESTS { 1 } else { 3 });
            task.abort();
        }
    }

    #[tokio::test]
    async fn forced_oauth_parse_error_does_not_serve_stale() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            axum::serve(listener, axum::Router::new().fallback(axum::routing::get(|| async { "not json" }))).await.unwrap();
        });
        let token = format!("parse-error-{base}");
        cache().lock().unwrap().insert(token.clone(), (Instant::now(), json!({"quotas":{}})));
        let result = get_usage(&reqwest::Client::new(), &base, "", "", &token, true).await;
        assert!(result["message"].as_str().unwrap().starts_with("Claude connected. Unable to fetch usage:"));
        task.abort();
    }

    #[tokio::test]
    async fn cached_oauth_quota_survives_429_until_legacy_recovers() {
        use axum::{Json, Router, http::StatusCode, routing::get};
        use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
        let calls = Arc::new(AtomicUsize::new(0));
        let settings_calls = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route("/oauth", get({
                let calls = calls.clone();
                move || async move {
                    if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                        (StatusCode::OK, Json(json!({"five_hour":{"utilization":60}})))
                    } else {
                        (StatusCode::TOO_MANY_REQUESTS, Json(json!({})))
                    }
                }
            }))
            .route("/settings", get({
                let calls = settings_calls.clone();
                move || async move {
                    if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                        (StatusCode::FORBIDDEN, Json(json!({})))
                    } else {
                        (StatusCode::OK, Json(json!({"organization_id":"org","organization_name":"Test","plan":"Pro"})))
                    }
                }
            }))
            .route("/org/usage", get(|| async { Json(json!({"requests":42})) }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::new();
        let token = format!("recovery-{base}");
        let oauth = format!("{base}/oauth");
        let settings = format!("{base}/settings");
        let org = format!("{base}/{{org_id}}/usage");
        let good = get_usage(&client, &oauth, &settings, &org, &token, false).await;
        assert_eq!(good["quotas"]["session (5h)"]["remaining"], 40.0);
        assert_eq!(get_usage(&client, &oauth, &settings, &org, &token, false).await, good);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        cache().lock().unwrap().get_mut(&token).unwrap().0 = Instant::now() - Duration::from_secs(301);
        assert_eq!(get_usage(&client, &oauth, &settings, &org, &token, false).await, good);
        let recovered = get_usage(&client, &oauth, &settings, &org, &token, false).await;
        assert_eq!(recovered, json!({"plan":"Pro","organization":"Test","quotas":{"requests":42}}));
        assert_eq!(get_usage(&client, &oauth, &settings, &org, &token, false).await, recovered);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(settings_calls.load(Ordering::SeqCst), 2);
        task.abort();
    }
}
