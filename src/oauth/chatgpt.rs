//! ChatGPT "Sign in with ChatGPT" (SIWC) OAuth authorization, token exchange, and refresh.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::Client;
use serde_json::{Value, json};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub use crate::executors::chatgpt::{
    CHATGPT_AGENT_NAME, CHATGPT_AUTHORIZE_URL, CHATGPT_CLIENT_ID, CHATGPT_ISSUER,
    CHATGPT_PLAN_SCOPE, CHATGPT_RESOURCE, CHATGPT_SCOPES, CHATGPT_TOKEN_URL,
};

const UNRECOVERABLE_CODES: &[&str] = &[
    "invalid_grant",
    "invalid_refresh_token",
    "token_expired",
    "refresh_token_expired",
    "refresh_token_invalidated",
    "refresh_token_reused",
    "invalid_client",
];

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn issued_client_id(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim)
        .filter(|s| s.starts_with("oaiapp_") && s.len() > 7)
}

pub fn build_authorize_url(
    redirect_uri: &str,
    state: &str,
    code_challenge: &str,
    nonce: &str,
    retained_client_id: Option<&str>,
) -> Result<String, String> {
    let mut url = reqwest::Url::parse(CHATGPT_AUTHORIZE_URL).map_err(|e| e.to_string())?;
    let issued = issued_client_id(retained_client_id);
    let client_id = issued.unwrap_or(CHATGPT_CLIENT_ID);
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("client_id", client_id);
        if issued.is_none() {
            q.append_pair("agent_name_hint", CHATGPT_AGENT_NAME);
        }
        q.append_pair("response_type", "code")
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("scope", CHATGPT_SCOPES)
            .append_pair("resource", CHATGPT_RESOURCE)
            .append_pair("state", state)
            .append_pair("nonce", nonce)
            .append_pair("code_challenge_method", "S256")
            .append_pair("code_challenge", code_challenge);
    }
    Ok(url.into())
}

pub fn verify_id_token(
    id_token: &str,
    client_id: &str,
    expected_nonce: Option<&str>,
) -> Result<(Option<String>, Option<String>), String> {
    let parts: Vec<&str> = id_token.split('.').collect();
    if parts.len() != 3 {
        return Err("Invalid ChatGPT id_token format".to_string());
    }
    let payload_bytes = URL_SAFE_NO_PAD
        .decode(parts[1])
        .map_err(|_| "Invalid ChatGPT id_token payload".to_string())?;
    let claims: Value = serde_json::from_slice(&payload_bytes)
        .map_err(|_| "Invalid ChatGPT id_token JSON".to_string())?;
    let iss = claims["iss"].as_str().unwrap_or("");
    if iss != CHATGPT_ISSUER {
        return Err(format!("Unexpected ChatGPT id_token issuer: {iss}"));
    }
    let aud_ok = claims["aud"].as_str() == Some(client_id)
        || claims["aud"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(client_id)));
    if !aud_ok {
        return Err("ChatGPT id_token audience mismatch".to_string());
    }
    let exp = claims["exp"]
        .as_i64()
        .ok_or_else(|| "ChatGPT id_token missing exp".to_string())?;
    if exp + 60 < now_secs() {
        return Err("ChatGPT id_token expired".to_string());
    }
    if let Some(expected) = expected_nonce.filter(|s| !s.is_empty())
        && claims["nonce"].as_str() != Some(expected)
    {
        return Err("ChatGPT id_token nonce mismatch".to_string());
    }
    let sub = claims["sub"].as_str().filter(|s| !s.is_empty()).map(str::to_string);
    let email = claims["email"].as_str().filter(|s| !s.is_empty()).map(str::to_string);
    Ok((sub, email))
}

pub async fn complete_exchange(
    code: &str,
    code_verifier: &str,
    redirect_uri: &str,
    expected_nonce: Option<&str>,
    retained_client_id: Option<&str>,
) -> Result<Value, String> {
    let client_id = issued_client_id(retained_client_id).unwrap_or(CHATGPT_CLIENT_ID);
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;
    let mut u = reqwest::Url::parse("https://localhost/").map_err(|e| e.to_string())?;
    u.query_pairs_mut().extend_pairs([
        ("grant_type", "authorization_code"),
        ("client_id", client_id),
        ("code", code),
        ("code_verifier", code_verifier),
        ("redirect_uri", redirect_uri),
        ("resource", CHATGPT_RESOURCE),
    ]);
    let resp = client
        .post(CHATGPT_TOKEN_URL)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .body(u.query().unwrap_or_default().to_owned())
        .send()
        .await
        .map_err(|e| format!("ChatGPT token exchange failed: {e}"))?;
    let status = resp.status().as_u16();
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("ChatGPT token read failed: {e}"))?;
    let body: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    if !(200..300).contains(&status) {
        let code_str = body["error"].as_str().unwrap_or("token_exchange_failed");
        let desc = body["error_description"].as_str().unwrap_or("");
        return Err(format!("ChatGPT token exchange failed (HTTP {status}): {code_str} {desc}"));
    }
    let access = body["access_token"].as_str().unwrap_or("");
    if access.is_empty() {
        return Err("ChatGPT sign-in returned no access token".to_string());
    }
    let id_token = body["id_token"].as_str().unwrap_or("");
    let (subject, email) = if !id_token.is_empty() {
        verify_id_token(id_token, client_id, expected_nonce)?
    } else {
        (None, None)
    };
    let scopes: Vec<String> = body["scope"]
        .as_str()
        .unwrap_or("")
        .split_whitespace()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let permitted = scopes.iter().any(|s| s == CHATGPT_PLAN_SCOPE);

    Ok(json!({
        "accessToken": access,
        "refreshToken": body["refresh_token"].as_str(),
        "idToken": if id_token.is_empty() { Value::Null } else { json!(id_token) },
        "expiresIn": body["expires_in"].as_i64(),
        "email": email,
        "isActive": permitted,
        "lastError": if permitted { Value::Null } else { json!("ChatGPT plan usage was not authorized. Sign in again to enable it.") },
        "providerSpecificData": {
            "issuer": CHATGPT_ISSUER,
            "subject": subject,
            "clientId": client_id,
            "scopes": scopes,
            "earliestRefreshAt": body["earliest_refresh_at"].clone(),
        }
    }))
}

fn earliest_refresh_secs(value: &Value) -> Option<i64> {
    if let Some(n) = value.as_i64() {
        return Some(n);
    }
    if let Some(s) = value.as_str()
        && let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s)
    {
        return Some(dt.timestamp());
    }
    None
}

pub async fn refresh_token(client: &Client, creds: &Value) -> Result<Value, String> {
    let psd = &creds["providerSpecificData"];
    let client_id = psd["clientId"]
        .as_str()
        .filter(|s| s.starts_with("oaiapp_"))
        .ok_or_else(|| "invalid_client".to_string())?;
    let refresh_tok = creds["refreshToken"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "invalid_grant".to_string())?;

    let now = now_secs();
    if let Some(earliest) = earliest_refresh_secs(&psd["earliestRefreshAt"])
        && earliest > now
    {
        let expires_at = creds["expiresAt"]
            .as_str()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.timestamp())
            .unwrap_or(0);
        if creds["accessToken"].as_str().is_some_and(|s| !s.is_empty()) && expires_at > now {
            return Ok(json!({
                "accessToken": creds["accessToken"],
                "refreshToken": refresh_tok,
                "expiresAt": creds["expiresAt"],
                "providerSpecificData": psd,
            }));
        }
        return Err("temporary_refresh_error: refresh_not_ready".to_string());
    }

    let mut u = reqwest::Url::parse("https://localhost/").map_err(|e| e.to_string())?;
    u.query_pairs_mut().extend_pairs([
        ("grant_type", "refresh_token"),
        ("client_id", client_id),
        ("refresh_token", refresh_tok),
        ("resource", CHATGPT_RESOURCE),
    ]);
    let resp = client
        .post(CHATGPT_TOKEN_URL)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .timeout(Duration::from_secs(30))
        .body(u.query().unwrap_or_default().to_owned())
        .send()
        .await
        .map_err(|e| format!("ChatGPT refresh failed: {e}"))?;
    let status = resp.status().as_u16();
    let bytes = resp.bytes().await.unwrap_or_default();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    if !(200..300).contains(&status) {
        let code = body["error"]
            .as_str()
            .or_else(|| body["error"]["code"].as_str())
            .unwrap_or("temporary_refresh_error");
        if UNRECOVERABLE_CODES.contains(&code) {
            return Err("invalid_grant".to_string());
        }
        return Err(format!("ChatGPT refresh failed (HTTP {status})"));
    }

    let access = body["access_token"].as_str().unwrap_or("");
    let exp_in = body["expires_in"].as_i64().unwrap_or(0);
    if access.is_empty() || exp_in <= 0 {
        return Err("ChatGPT refresh returned invalid credentials".to_string());
    }
    let next_refresh = body["refresh_token"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(refresh_tok);
    let mut next_psd = psd.as_object().cloned().unwrap_or_default();
    next_psd.insert("earliestRefreshAt".into(), body["earliest_refresh_at"].clone());
    if let Some(scope_str) = body["scope"].as_str() {
        let scopes: Vec<String> = scope_str
            .split_whitespace()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        next_psd.insert("scopes".into(), json!(scopes));
    }

    Ok(json!({
        "accessToken": access,
        "refreshToken": next_refresh,
        "idToken": body["id_token"].as_str(),
        "expiresIn": exp_in,
        "providerSpecificData": Value::Object(next_psd),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorize_url_sets_agent_name_hint_only_for_fresh_registration() {
        let fresh = build_authorize_url("http://localhost:1456/auth/callback", "st", "ch", "nn", None).unwrap();
        assert!(fresh.contains("client_id=dynamic_agent_client"));
        assert!(fresh.contains("agent_name_hint=ChatGPT"));
        assert!(fresh.contains("nonce=nn"));

        let retained = build_authorize_url(
            "http://localhost:1456/auth/callback",
            "st",
            "ch",
            "nn",
            Some("oaiapp_12345"),
        )
        .unwrap();
        assert!(retained.contains("client_id=oaiapp_12345"));
        assert!(!retained.contains("agent_name_hint="));
    }

    #[tokio::test]
    async fn refresh_honors_earliest_refresh_at_when_access_token_is_valid() {
        let future = now_secs() + 600;
        let future_iso = (chrono::Utc::now() + chrono::Duration::seconds(3600)).to_rfc3339();
        let creds = json!({
            "accessToken": "still-good",
            "refreshToken": "rt-1",
            "expiresAt": future_iso,
            "providerSpecificData": {
                "clientId": "oaiapp_abc",
                "earliestRefreshAt": future,
            }
        });
        let res = refresh_token(&Client::new(), &creds).await.unwrap();
        assert_eq!(res["accessToken"], "still-good");
    }
}
