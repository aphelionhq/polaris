//! Cursor IDE session helpers: safe-storage rejection, JWT expiry, DPoP refresh,
//! and Connect-RPC trailer error parsing.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

pub const CURSOR_TOKEN_URL: &str = "https://api2.cursor.sh/oauth/token";
pub const CURSOR_SESSION_REFRESH_PREFIX: &str = "session_rt_";
pub const CURSOR_SAFE_STORAGE_PREFIX: &str = "cursor-safe-storage:v1:";
const REFRESH_LEAD_MS: i64 = 5 * 60 * 1000;

pub fn is_encrypted_cursor_secret(value: &str) -> bool {
    value.starts_with(CURSOR_SAFE_STORAGE_PREFIX)
}

pub fn cursor_access_token_expires_at_ms(token: &str) -> Option<i64> {
    let payload_b64 = token.split('.').nth(1)?;
    let decoded = URL_SAFE_NO_PAD.decode(payload_b64).ok()?;
    let claims: Value = serde_json::from_slice(&decoded).ok()?;
    claims["exp"].as_i64().map(|exp| exp * 1000)
}

pub fn cursor_session_needs_refresh(credentials: &Value, now_ms: i64) -> bool {
    let refresh_token = credentials["refreshToken"].as_str().unwrap_or("");
    let dpop_jwk = &credentials["providerSpecificData"]["dpopJwk"];
    if !refresh_token.starts_with(CURSOR_SESSION_REFRESH_PREFIX)
        || !crate::services::dpop::is_dpop_private_jwk(dpop_jwk)
    {
        return false;
    }
    let exp_ms = credentials["accessToken"]
        .as_str()
        .and_then(cursor_access_token_expires_at_ms)
        .or_else(|| {
            credentials["expiresAt"]
                .as_str()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp_millis())
        });
    let Some(exp) = exp_ms else {
        return false;
    };
    exp - now_ms <= REFRESH_LEAD_MS
}

pub async fn refresh_cursor_session(
    client: &reqwest::Client,
    token_url: &str,
    refresh_token: &str,
    dpop_jwk: &Value,
) -> Result<Value, String> {
    if !refresh_token.starts_with(CURSOR_SESSION_REFRESH_PREFIX) {
        return Err("Cursor refresh token is not a session_rt_ token".to_string());
    }
    if !crate::services::dpop::is_dpop_private_jwk(dpop_jwk) {
        return Err("cursor_dpop_key_missing".to_string());
    }
    let now_s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let now_ms = now_s * 1000;
    let proof = crate::services::dpop::sign_dpop_proof(
        dpop_jwk,
        token_url,
        "POST",
        Some(&crate::services::dpop::random_jti()),
        Some(now_s),
        None,
    )?;
    let resp = client
        .post(token_url)
        .header("content-type", "application/json")
        .header("DPoP", proof)
        .body(
            json!({
                "grant_type": "refresh_token",
                "refresh_token": refresh_token,
            })
            .to_string(),
        )
        .send()
        .await
        .map_err(|e| format!("Cursor session refresh failed: {e}"))?;
    let status = resp.status().as_u16();
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("Cursor session refresh read failed: {e}"))?;
    let body: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    let access = body["access_token"].as_str().unwrap_or("");
    if !(200..300).contains(&status) || access.is_empty() {
        let err = body["error"].as_str().unwrap_or("cursor_refresh_failed");
        return Err(format!("{err} (HTTP {status})"));
    }
    let expires_in = body["expires_in"].as_i64().unwrap_or_else(|| {
        cursor_access_token_expires_at_ms(access)
            .map(|exp_ms| ((exp_ms - now_ms) / 1000).max(1))
            .unwrap_or(3600)
    });
    let next_refresh = body["refresh_token"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(refresh_token);
    Ok(json!({
        "access_token": access,
        "refresh_token": next_refresh,
        "expires_in": expires_in,
        "token_type": body["token_type"].as_str().unwrap_or("DPoP"),
    }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorTrailerError {
    pub message: String,
    pub code: String,
    pub auth: bool,
    pub rate_limit: bool,
}

pub fn cursor_connect_trailer_error(payload: &[u8]) -> Option<CursorTrailerError> {
    let text = std::str::from_utf8(payload).ok()?.trim();
    if !text.starts_with('{') {
        return None;
    }
    let parsed: Value = serde_json::from_str(text).ok()?;
    let err = parsed.get("error")?.as_object()?;
    let debug = err
        .get("details")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|d| d.get("debug"));
    let code = debug
        .and_then(|d| d.get("error"))
        .or_else(|| err.get("code"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let detail = debug
        .and_then(|d| d.get("details"))
        .and_then(|d| d.get("detail").or_else(|| d.get("title")))
        .and_then(Value::as_str)
        .unwrap_or("");
    let top_msg = err
        .get("message")
        .and_then(Value::as_str)
        .filter(|m| *m != "Error")
        .unwrap_or("");
    let mut parts = Vec::new();
    if !code.is_empty() && code != "Error" {
        parts.push(code);
    }
    if !detail.is_empty() && detail != "Error" {
        parts.push(detail);
    }
    let message = if !parts.is_empty() {
        parts.join(": ")
    } else if !top_msg.is_empty() {
        top_msg.to_string()
    } else if !code.is_empty() {
        code.to_string()
    } else {
        return None;
    };
    let err_code = err.get("code").and_then(Value::as_str).unwrap_or("");
    let auth = code == "ERROR_NOT_LOGGED_IN" || err_code == "unauthenticated";
    let rate_limit = err_code == "resource_exhausted";
    Some(CursorTrailerError {
        message,
        code: if code.is_empty() { "unknown".to_string() } else { code.to_string() },
        auth,
        rate_limit,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_safe_storage_encrypted_secrets() {
        assert!(is_encrypted_cursor_secret("cursor-safe-storage:v1:abc"));
        assert!(!is_encrypted_cursor_secret("eyJhbGciOi..."));
    }

    #[test]
    fn parses_jwt_exp_and_refresh_need() {
        let payload = URL_SAFE_NO_PAD.encode(r#"{"exp":2000}"#);
        let jwt = format!("hdr.{payload}.sig");
        assert_eq!(cursor_access_token_expires_at_ms(&jwt), Some(2_000_000));
        let jwk = crate::services::dpop::generate_dpop_key().unwrap();
        let creds = json!({
            "accessToken": jwt,
            "refreshToken": "session_rt_123",
            "providerSpecificData": { "dpopJwk": jwk }
        });
        assert!(cursor_session_needs_refresh(&creds, 1_900_000));
        assert!(!cursor_session_needs_refresh(&creds, 1_000_000));
    }

    #[test]
    fn parses_connect_trailer_not_logged_in_as_auth_error() {
        let payload = br#"{"error":{"code":"unauthenticated","message":"Error","details":[{"debug":{"error":"ERROR_NOT_LOGGED_IN","details":{"title":"Not logged in","detail":"Session expired"}}}]}}"#;
        let err = cursor_connect_trailer_error(payload).unwrap();
        assert!(err.auth);
        assert_eq!(err.code, "ERROR_NOT_LOGGED_IN");
        assert_eq!(err.message, "ERROR_NOT_LOGGED_IN: Session expired");
    }
}
