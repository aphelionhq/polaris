//! Post-grant identity and transport credentials, matching Node mapTokens.
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{Client, RequestBuilder};
use serde_json::{Value, json};
fn claims(token: &str) -> Value {
    token
        .split('.')
        .nth(1)
        .and_then(|s| URL_SAFE_NO_PAD.decode(s).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(json!({}))
}
const ANTIGRAVITY_ONBOARD_ATTEMPTS: usize = 5;
const ANTIGRAVITY_ONBOARD_POLL_MS: u64 = 2_000;
const ANTIGRAVITY_ONBOARD_TIMEOUT_MS: u64 = 15_000;

fn extract_project_id(v: &Value) -> &str {
    v["cloudaicompanionProject"]["id"]
        .as_str()
        .or_else(|| v["cloudaicompanionProject"].as_str())
        .map(str::trim)
        .unwrap_or("")
}

fn metadata() -> Value {
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => 2,
        ("macos", _) => 1,
        ("linux", "aarch64") => 4,
        ("linux", _) => 3,
        ("windows", _) => 5,
        _ => 0,
    };
    json!({"ideType":9,"platform":platform,"pluginType":2})
}
async fn read(r: RequestBuilder) -> Result<Value> {
    let r = r
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("OAuth identity request failed"))?;
    ensure!(
        r.status().is_success(),
        "OAuth identity request returned HTTP {}",
        r.status()
    );
    let b = r
        .bytes()
        .await
        .map_err(|_| anyhow::anyhow!("invalid OAuth identity response"))?;
    serde_json::from_slice(&b).map_err(|_| anyhow::anyhow!("invalid OAuth identity JSON"))
}
fn google_load(c: &Client, p: &str, token: &str, url: &str, project: Option<&str>) -> RequestBuilder {
    let mut body = json!({"metadata":metadata()});
    if p == "gemini-cli" {
        body["mode"] = json!(1);
    } else if p == "antigravity" {
        body["mode"] = json!("FULL_ELIGIBILITY_CHECK");
        if let Some(project) = project { body["cloudaicompanionProject"] = json!(project); }
    }
    let mut r = c
        .post(url)
        .bearer_auth(token)
        .header("Content-Type", "application/json")
        .body(body.to_string());
    if p == "antigravity" {
        r = r
            .header("User-Agent", "antigravity/hub/2.24.0 darwin/arm64")
            .header("x-request-source", "local");
    }
    r
}

fn antigravity_tier(data: &Value) -> Result<&str> {
    ensure!(data.is_object() && data["error"].is_null(), "Invalid Antigravity eligibility response");
    ensure!(data["projectValidationError"].is_null() && data["project_validation_error"].is_null(), "Antigravity project validation failed");
    let valid = |id: &str| !id.is_empty() && id.len() <= 64 && id.as_bytes()[0].is_ascii_alphanumeric() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    let allowed = data.get("allowedTiers").or_else(|| data.get("allowed_tiers"));
    ensure!(allowed.is_none_or(Value::is_array), "Invalid Antigravity tier list");
    let selected = ["paidTier", "paid_tier", "currentTier", "current_tier"].into_iter().map(|key| &data[key]).chain(allowed.and_then(Value::as_array).into_iter().flatten().filter(|t| t["isDefault"] == true || t["is_default"] == true)).filter_map(|t| t["id"].as_str()).find(|id| valid(id)).unwrap_or("");
    for key in ["ineligibleTiers", "ineligible_tiers"] {
        if let Some(denials) = data.get(key) {
            let denials = denials.as_array().ok_or_else(|| anyhow::anyhow!("Invalid Antigravity eligibility response"))?;
            for denial in denials {
                let id = denial.get("tierId").or_else(|| denial.get("tier_id")).and_then(Value::as_str).unwrap_or("");
                let reason = denial.get("reasonCode").or_else(|| denial.get("reason_code")).and_then(Value::as_str).unwrap_or("");
                ensure!(!selected.is_empty() && valid(id) && !id.eq_ignore_ascii_case(selected) && denial.get("tier_id").is_none_or(|v| v == id) && denial.get("reason_code").is_none_or(|v| v == reason) && matches!(reason,"DASHER_USER" | "INELIGIBLE_ACCOUNT" | "NON_USER_ACCOUNT" | "RESTRICTED_AGE" | "RESTRICTED_NETWORK" | "UNKNOWN_LOCATION" | "UNSUPPORTED_CLIENT" | "UNSUPPORTED_LOCATION" | "VALIDATION_REQUIRED"), "Google did not confirm Antigravity access for this account, plan or region");
            }
        }
    }
    Ok(selected)
}
pub async fn enrich(provider: &str, v: Value) -> Result<Value> {
    let c = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(30))
        .build()?;
    enrich_with(&c, provider, v, None).await
}
async fn enrich_with(c: &Client, p: &str, mut v: Value, test_base: Option<&str>) -> Result<Value> {
    let access = v["access_token"].as_str().unwrap_or("").to_owned();
    let endpoint = |path: &str, production: &str| {
        test_base
            .map(|b| format!("{b}{path}"))
            .unwrap_or(production.into())
    };
    if !v["providerSpecificData"].is_object() {
        v["providerSpecificData"] = json!({});
    }
    match p {
        "codex" | "openai" => {
            let id = claims(v["id_token"].as_str().unwrap_or(""));
            let at = claims(&access);
            v["email"] = id["email"]
                .as_str()
                .or_else(|| at["email"].as_str())
                .or_else(|| at["preferred_username"].as_str())
                .or_else(|| at["sub"].as_str())
                .map(|s| json!(s))
                .unwrap_or(Value::Null);
            let auth = &id["https://api.openai.com/auth"];
            v["providerSpecificData"] = json!({"chatgptAccountId":auth["chatgpt_account_id"].as_str().or_else(||id["account_id"].as_str()),"chatgptPlanType":auth["chatgpt_plan_type"].as_str().or_else(||id["plan_type"].as_str())});
        }
        "xai" | "grok-cli" => {
            let id = claims(v["id_token"].as_str().unwrap_or(""));
            v["email"] = id["email"].clone();
            if !v["id_token"].is_null() {
                v["providerSpecificData"]["idToken"] = v["id_token"].clone();
            }
        }
        "antigravity" | "gemini-cli" => {
            let mut r = c
                .get(endpoint(
                    "/userinfo",
                    "https://www.googleapis.com/oauth2/v1/userinfo?alt=json",
                ))
                .bearer_auth(&access);
            if p == "antigravity" {
                r = r.header("x-request-source", "local");
            }
            let user = read(r).await.unwrap_or(json!({}));
            v["email"] = user["email"].clone();
            let load = read(google_load(
                c,
                p,
                &access,
                &endpoint(
                    "/load",
                    "https://cloudcode-pa.googleapis.com/v1internal:loadCodeAssist",
                ),
                None,
            ))
            .await;
            let load = if p == "antigravity" { load? } else { load.unwrap_or(json!({})) };
            let project = extract_project_id(&load).to_owned();
            v["projectId"] = json!(project);
            if p == "antigravity" {
                let mut tier = antigravity_tier(&load)?.to_owned();
                if !project.is_empty() && load["paidTier"].is_null() && load["paid_tier"].is_null() {
                    let confirmed = read(google_load(c, p, &access, &endpoint("/load", "https://cloudcode-pa.googleapis.com/v1internal:loadCodeAssist"), Some(&project))).await?;
                    let confirmed_tier = antigravity_tier(&confirmed)?;
                    if !confirmed_tier.is_empty() { tier = confirmed_tier.to_owned(); }
                    let confirmed_project = extract_project_id(&confirmed);
                    ensure!(confirmed_project.is_empty() || confirmed_project == project, "Antigravity project confirmation mismatch");
                }
                v["providerSpecificData"]["tierId"] = json!(tier);
                let url = endpoint(
                    "/onboard",
                    "https://cloudcode-pa.googleapis.com/v1internal:onboardUser",
                );
                if project.is_empty() {
                    ensure!(!tier.is_empty(), "Google did not confirm an Antigravity onboarding tier");
                    let auth = |req: RequestBuilder| req.bearer_auth(&access)
                        .header("User-Agent", "antigravity/hub/2.24.0 darwin/arm64")
                        .header("x-request-source", "local");
                    let mut op = tokio::time::timeout(std::time::Duration::from_millis(ANTIGRAVITY_ONBOARD_TIMEOUT_MS), async {
                        let mut op = read(auth(c.post(&url)).header("Content-Type", "application/json")
                            .body(json!({"tierId":tier,"metadata":metadata()}).to_string())).await?;
                        if op["done"] != true {
                            let name = op["name"].as_str().unwrap_or("").trim_start_matches('/');
                            let name = name.strip_prefix("v1internal/").unwrap_or(name);
                            ensure!(name.len() <= 512 && name.split('/').all(|part| !part.is_empty() && part != "." && part != ".." && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.:~-".contains(&b))), "Invalid Antigravity operation name");
                            let mut poll_url = reqwest::Url::parse(&url)?;
                            poll_url.set_path(&format!("/v1internal/{name}"));
                            for _ in 0..ANTIGRAVITY_ONBOARD_ATTEMPTS {
                                tokio::time::sleep(std::time::Duration::from_millis(ANTIGRAVITY_ONBOARD_POLL_MS)).await;
                                op = read(auth(c.get(poll_url.clone()))).await?;
                                if op["done"] == true { break; }
                            }
                        }
                        Ok::<_, anyhow::Error>(op)
                    }).await??;
                    ensure!(op["done"] == true && op["error"].is_null(), "Antigravity project setup did not complete");
                    let response = op["response"].take();
                    antigravity_tier(&response)?;
                    let provisioned = extract_project_id(&response);
                    ensure!(!provisioned.is_empty(), "Antigravity did not confirm a Google Cloud project");
                    v["projectId"] = json!(provisioned);
                }
            }
        }
        "iflow" => {
            let mut url = reqwest::Url::parse(&endpoint(
                "/userinfo",
                "https://iflow.cn/api/oauth/getUserInfo",
            ))?;
            url.query_pairs_mut().append_pair("accessToken", &access);
            let result = read(c.get(url).header("Accept", "application/json")).await?;
            let u = &result["data"];
            ensure!(
                result["success"] == true && !u["apiKey"].as_str().unwrap_or("").trim().is_empty(),
                "iFlow API key missing"
            );
            let email = u["email"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| u["phone"].as_str())
                .filter(|s| !s.trim().is_empty());
            ensure!(email.is_some(), "iFlow account identity missing");
            v["apiKey"] = u["apiKey"].clone();
            v["email"] = json!(email);
            v["displayName"] = u["nickname"]
                .as_str()
                .or_else(|| u["name"].as_str())
                .map(|s| json!(s))
                .unwrap_or(Value::Null);
        }
        "github" => {
            let headers = |r: RequestBuilder| {
                r.bearer_auth(&access)
                    .header("Accept", "application/json")
                    .header("X-GitHub-Api-Version", "2022-11-28")
                    .header("User-Agent", "GitHubCopilotChat/0.26.7")
            };
            let copilot = read(headers(c.get(endpoint(
                "/copilot",
                "https://api.github.com/copilot_internal/v2/token",
            ))))
            .await
            .unwrap_or(json!({}));
            let u = read(headers(
                c.get(endpoint("/userinfo", "https://api.github.com/user")),
            ))
            .await
            .unwrap_or(json!({}));
            v["email"] = u["email"].clone();
            v["displayName"] = u["name"]
                .as_str()
                .or_else(|| u["login"].as_str())
                .map(|s| json!(s))
                .unwrap_or(Value::Null);
            v["providerSpecificData"] = json!({"copilotToken":copilot["token"],"copilotTokenExpiresAt":copilot["expires_at"],"githubUserId":u["id"],"githubLogin":u["login"],"githubName":u["name"],"githubEmail":u["email"]});
        }
        "kiro" => {
            let id = claims(&access);
            v["email"] = id["email"]
                .as_str()
                .or_else(|| id["preferred_username"].as_str())
                .or_else(|| id["sub"].as_str())
                .map(|s| json!(s))
                .unwrap_or(Value::Null);
            if v["providerSpecificData"]["profileArn"].is_null() {
                let profile = read(
                    c.post(endpoint(
                        "/profiles",
                        "https://codewhisperer.us-east-1.amazonaws.com/ListAvailableProfiles",
                    ))
                    .bearer_auth(&access)
                    .header("Content-Type", "application/json")
                    .header("Accept", "application/json")
                    .body(r#"{"maxResults":10}"#),
                )
                .await
                .unwrap_or(json!({}));
                v["providerSpecificData"]["profileArn"] = profile["profiles"]
                    .as_array()
                    .and_then(|ps| {
                        ps.iter()
                            .find_map(|p| p["arn"].as_str().filter(|s| !s.trim().is_empty()))
                    })
                    .map(|s| json!(s.trim()))
                    .unwrap_or(Value::Null);
            }
        }
        _ => {}
    }
    Ok(v)
}
#[cfg(test)]
mod tests {
    use super::*;
    async fn mock() -> (String, tokio::task::JoinHandle<()>) {
        use axum::{
            Json, Router,
            routing::{get, post},
        };
        let app=Router::new().route("/userinfo",get(||async{Json(json!({"email":"u@example.com","login":"login","name":"User","success":true,"data":{"apiKey":"api-key","email":"u@example.com","nickname":"User"}}))})).route("/copilot",get(||async{Json(json!({"token":"copilot","expires_at":9999999999u64}))})).route("/load",post(||async{Json(json!({"cloudaicompanionProject":{"id":"project"},"allowedTiers":[{"isDefault":true,"id":"tier"}]}))})).route("/onboard",post(||async{Json(json!({"done":true}))}));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (base, task)
    }
    #[tokio::test]
    async fn google_iflow_github_identity_from_mock_http() {
        let (base, task) = mock().await;
        let c = Client::new();
        for p in ["antigravity", "gemini-cli", "iflow", "github"] {
            let v = enrich_with(&c, p, json!({"access_token":"token"}), Some(&base))
                .await
                .unwrap();
            assert_eq!(v["email"], "u@example.com");
            match p {
                "antigravity" | "gemini-cli" => assert_eq!(v["projectId"], "project"),
                "iflow" => assert_eq!(v["apiKey"], "api-key"),
                "github" => {
                    assert_eq!(v["providerSpecificData"]["githubLogin"], "login");
                    assert_eq!(v["providerSpecificData"]["copilotToken"], "copilot");
                }
                _ => {}
            }
        }
        task.abort();
    }
    #[tokio::test]
    async fn codex_xai_and_claude_claim_mapping() {
        let id=format!("e30.{}.sig",URL_SAFE_NO_PAD.encode(r#"{"email":"u@example.com","https://api.openai.com/auth":{"chatgpt_account_id":"acc","chatgpt_plan_type":"plus"}}"#));
        for p in ["codex", "xai", "claude"] {
            let v = enrich(
                p,
                json!({"access_token":"token","id_token":id,"scope":"scope"}),
            )
            .await
            .unwrap();
            assert_eq!(v["scope"], "scope");
            if p != "claude" {
                assert_eq!(v["email"], "u@example.com");
            }
            if p == "codex" {
                assert_eq!(v["providerSpecificData"]["chatgptAccountId"], "acc");
            }
        }
    }
    #[test]
    fn google_request_metadata() {
        let c = Client::new();
        for p in ["antigravity", "gemini-cli"] {
            let r = google_load(&c, p, "token", "https://example.com/load", None)
                .build()
                .unwrap();
            let v: Value = serde_json::from_slice(r.body().unwrap().as_bytes().unwrap()).unwrap();
            assert_eq!(v["metadata"]["ideType"], 9);
            if p == "gemini-cli" {
                assert_eq!(v["mode"], 1);
            } else {
                assert_eq!(r.headers()["x-request-source"], "local");
            }
        }
    }

    #[test]
    fn google_authorize_requests_offline_access_and_consent() {
        for _provider in ["antigravity", "gemini-cli"] {
            let mut cfg = super::super::provider("github").unwrap();
            cfg.authorize_url = "https://accounts.google.com/o/oauth2/v2/auth".into();
            let url =
                super::super::authorization_url(&cfg, "http://localhost/callback", "state", None)
                    .unwrap();
            let url = reqwest::Url::parse(&url).unwrap();
            let params: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
            assert_eq!(params["access_type"], "offline");
            assert_eq!(params["prompt"], "consent");
        }
    }

    #[tokio::test]
    async fn antigravity_onboards_project_when_load_code_assist_has_none() {
        use axum::{Json, Router, routing::{get, post}};
        let saw_tier_id = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = saw_tier_id.clone();
        let app = Router::new()
            .route("/userinfo", get(|| async { Json(json!({"email": "ag@example.com"})) }))
            .route("/load", post(|| async { Json(json!({"allowedTiers": [{"isDefault": true, "id": "standard-tier"}]})) }))
            .route("/onboard", post(move |Json(body): Json<Value>| {
                let flag = flag.clone();
                async move {
                    if body["tierId"].as_str() == Some("standard-tier") {
                        flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    Json(json!({
                        "done": true,
                        "response": { "cloudaicompanionProject": { "id": "provisioned-proj-123" } }
                    }))
                }
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let v = enrich_with(&Client::new(), "antigravity", json!({"access_token": "tok"}), Some(&base))
            .await
            .unwrap();
        assert_eq!(v["projectId"], "provisioned-proj-123");
        assert!(saw_tier_id.load(std::sync::atomic::Ordering::SeqCst));
        task.abort();
    }
}

#[test]
fn antigravity_rejects_denial_for_selected_tier() {
    let mut response = json!({"currentTier":{"id":"free-tier"},"ineligibleTiers":[{"tierId":"paid-tier","reasonCode":"INELIGIBLE_ACCOUNT"}]});
    assert_eq!(antigravity_tier(&response).unwrap(), "free-tier");
    response["ineligibleTiers"][0]["tierId"] = json!("FREE-TIER");
    assert!(antigravity_tier(&response).is_err());
}
