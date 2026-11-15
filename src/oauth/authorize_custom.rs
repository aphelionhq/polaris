//! Nonstandard authorization-code providers supported by the Node dashboard.
use anyhow::{Context, Result, ensure};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD},
};
use serde_json::{Value, json};

pub fn config(provider: &str, meta: &Value) -> Result<super::Config> {
    if provider == "cline" {
        return Ok(super::Config {
            client_id: String::new(),
            client_secret: None,
            authorize_url: "https://api.cline.bot/api/v1/auth/authorize".into(),
            token_url: "https://api.cline.bot/api/v1/auth/token".into(),
            device_url: None,
            scope: String::new(),
            pkce: false,
            json: true,
            refresh_skew_seconds: 300,
        });
    }
    ensure!(provider == "gitlab", "unsupported authorization provider");
    // Custom self-hosted instances need an explicit deployment allowlist to avoid SSRF.
    let base = meta["baseUrl"]
        .as_str()
        .unwrap_or("https://gitlab.com")
        .trim_end_matches('/');
    ensure!(
        base == "https://gitlab.com",
        "Self-hosted GitLab OAuth requires an endpoint allowlist; use PAT import"
    );
    Ok(super::Config {
        client_id: meta["clientId"].as_str().unwrap_or("").into(),
        client_secret: meta["clientSecret"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        authorize_url: format!("{base}/oauth/authorize"),
        token_url: format!("{base}/oauth/token"),
        device_url: None,
        scope: "api read_user".into(),
        pkce: true,
        json: false,
        refresh_skew_seconds: 300,
    })
}
pub fn authorize(
    c: &super::Config,
    provider: &str,
    redirect: &str,
    state: &str,
    challenge: &str,
) -> Result<String> {
    if provider != "cline" {
        return super::authorization_url(c, redirect, state, Some(challenge));
    }
    let mut u = reqwest::Url::parse(&c.authorize_url)?;
    u.query_pairs_mut().extend_pairs([
        ("client_type", "extension"),
        ("callback_url", redirect),
        ("redirect_uri", redirect),
    ]);
    Ok(u.into())
}
fn decode_cline(code: &str) -> Option<Value> {
    let bytes = STANDARD
        .decode(code)
        .or_else(|_| STANDARD_NO_PAD.decode(code))
        .or_else(|_| URL_SAFE_NO_PAD.decode(code))
        .ok()?;
    let end = bytes.iter().rposition(|b| *b == b'}')?;
    serde_json::from_slice(&bytes[..=end]).ok()
}
fn cline_tokens(v: &Value) -> Result<Value> {
    let data = if v["data"].is_object() { &v["data"] } else { v };
    let access = data["accessToken"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("Cline access token missing")?;
    let expires = data["expiresAt"]
        .as_str()
        .and_then(|at| {
            rusqlite::Connection::open_in_memory().ok().and_then(|db| {
                db.query_row(
                    "SELECT CAST((julianday(?1)-julianday('now'))*86400 AS INTEGER)",
                    [at],
                    |r| r.get::<_, Option<i64>>(0),
                )
                .ok()
                .flatten()
            })
        })
        .unwrap_or(3600);
    Ok(
        json!({"access_token":access,"refresh_token":data["refreshToken"],"expires_in":expires,"email":data["email"].as_str().or_else(||data["userInfo"]["email"].as_str()),"providerSpecificData":{"firstName":data["firstName"],"lastName":data["lastName"]}}),
    )
}
pub async fn exchange(
    provider: &str,
    c: &super::Config,
    code: &str,
    redirect: &str,
    verifier: Option<&str>,
    state: &str,
) -> Result<Value> {
    if provider == "gitlab" {
        let t = super::exchange_code(c, code, redirect, verifier, state).await?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(30))
            .build()?;
        let user = match client
            .get("https://gitlab.com/api/v4/user")
            .bearer_auth(&t.access_token)
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => r
                .bytes()
                .await
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                .unwrap_or(json!({})),
            _ => json!({}),
        };
        let mut v = serde_json::to_value(t)?;
        v["providerSpecificData"] = json!({"username":user["username"].as_str().unwrap_or(""),"email":user["email"].as_str().or_else(||user["public_email"].as_str()).unwrap_or(""),"name":user["name"].as_str().unwrap_or(""),"baseUrl":"https://gitlab.com","clientId":c.client_id,"authKind":"oauth"});
        return Ok(v);
    }
    if let Some(v) = decode_cline(code) {
        return cline_tokens(&v);
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(30))
        .build()?;
    let r = client.post(&c.token_url).header("Accept","application/json").header("Content-Type","application/json").body(json!({"grant_type":"authorization_code","code":code,"client_type":"extension","redirect_uri":redirect}).to_string()).send().await.map_err(|_|anyhow::anyhow!("Cline exchange failed"))?;
    ensure!(r.status().is_success(), "Cline exchange rejected");
    let b = r
        .bytes()
        .await
        .map_err(|_| anyhow::anyhow!("invalid Cline response"))?;
    cline_tokens(
        &serde_json::from_slice::<Value>(&b).map_err(|_| anyhow::anyhow!("invalid Cline JSON"))?,
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cline_authorize_and_encoded_exchange() {
        let c = config("cline", &json!({})).unwrap();
        let u = reqwest::Url::parse(
            &authorize(&c, "cline", "http://localhost/cb", "state", "challenge").unwrap(),
        )
        .unwrap();
        let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
        assert_eq!(q["client_type"], "extension");
        assert_eq!(q["callback_url"], "http://localhost/cb");
        assert!(!q.contains_key("client_id"));
        let code = STANDARD_NO_PAD.encode(r#"{"accessToken":"token","refreshToken":"refresh","email":"u@example.com","firstName":"U"}"#);
        let v = cline_tokens(&decode_cline(&code).unwrap()).unwrap();
        assert_eq!(v["access_token"], "token");
        assert_eq!(v["email"], "u@example.com");
        assert_eq!(v["providerSpecificData"]["firstName"], "U");
    }
    #[test]
    fn gitlab_metadata_and_pkce() {
        let c = config("gitlab", &json!({"clientId":"public-app"})).unwrap();
        let u = reqwest::Url::parse(
            &authorize(&c, "gitlab", "http://localhost/cb", "state", "challenge").unwrap(),
        )
        .unwrap();
        let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
        assert_eq!(q["client_id"], "public-app");
        assert_eq!(q["scope"], "api read_user");
        assert_eq!(q["code_challenge"], "challenge");
        assert!(config("gitlab", &json!({"baseUrl":"http://127.0.0.1"})).is_err());
    }
}
