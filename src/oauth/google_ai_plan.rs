use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::Client;
use serde_json::{Value, json};

pub const GOOGLE_AI_PLAN_CLIENT_ID: &str =
    "680186431664-n77kagmc2shlutibutg718vdv027dpl1.apps.googleusercontent.com";
pub const GOOGLE_AI_PLAN_CLIENT_SECRET: &str = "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";
pub const GOOGLE_AI_PLAN_AUTHORIZE_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
pub const GOOGLE_AI_PLAN_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
pub const GOOGLE_AI_PLAN_QUOTA_SCOPE: &str =
    "https://www.googleapis.com/auth/generative-language.peruserquota";
pub const GOOGLE_AI_PLAN_USER_AGENT: &str = "opencode/2.5.1";

const TOKEN_REQUEST_TIMEOUT_MS: u64 = 30_000;
const DEAD_GRANT_CODES: [&str; 2] = ["invalid_grant", "unauthorized_client"];

static CLOCK_OFFSET_S: AtomicI64 = AtomicI64::new(0);

fn current_iat_s() -> i64 {
    let now_s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    now_s + CLOCK_OFFSET_S.load(Ordering::Relaxed)
}

pub fn nonce_from_challenge(code_challenge: &str) -> String {
    crate::services::dpop::sha256_b64url(&format!("nonce:{code_challenge}"))
}

pub fn verify_id_token(
    id_token: &str,
    client_id: &str,
    expected_nonce: &str,
) -> Result<(String, Option<String>), String> {
    let parts: Vec<&str> = id_token.split('.').collect();
    if parts.len() != 3 {
        return Err("Invalid id_token format".to_string());
    }
    let payload_bytes = URL_SAFE_NO_PAD
        .decode(parts[1])
        .map_err(|_| "Invalid id_token payload".to_string())?;
    let claims: Value =
        serde_json::from_slice(&payload_bytes).map_err(|_| "Invalid id_token JSON".to_string())?;
    let iss = claims["iss"].as_str().unwrap_or("");
    if iss != "https://accounts.google.com" && iss != "accounts.google.com" {
        return Err(format!("Unexpected id_token issuer: {iss}"));
    }
    let aud_ok = claims["aud"].as_str() == Some(client_id)
        || claims["aud"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(client_id)));
    if !aud_ok {
        return Err("id_token audience mismatch".to_string());
    }
    let exp = claims["exp"]
        .as_i64()
        .ok_or_else(|| "id_token missing exp".to_string())?;
    let now_s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    if exp + 60 < now_s {
        return Err("id_token expired".to_string());
    }
    if claims["nonce"].as_str() != Some(expected_nonce) {
        return Err("id_token nonce mismatch".to_string());
    }
    let sub = claims["sub"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "id_token missing sub".to_string())?
        .to_string();
    let email = claims["email"].as_str().map(str::to_string);
    Ok((sub, email))
}

struct TokenResponse {
    status: u16,
    body: Value,
    dpop_nonce: Option<String>,
    date_header: Option<String>,
}

async fn post_token(
    client: &Client,
    token_url: &str,
    form: &[(&str, &str)],
    jwk: &Value,
    jti: Option<&str>,
    nonce: Option<&str>,
) -> Result<TokenResponse, String> {
    let proof = crate::services::dpop::sign_dpop_proof(
        jwk,
        token_url,
        "POST",
        jti,
        Some(current_iat_s()),
        nonce,
    )?;
    let mut pairs: Vec<(&str, &str)> = form.to_vec();
    pairs.push(("client_id", GOOGLE_AI_PLAN_CLIENT_ID));
    pairs.push(("client_secret", GOOGLE_AI_PLAN_CLIENT_SECRET));
    let mut u = reqwest::Url::parse("https://localhost/").map_err(|e| e.to_string())?;
    u.query_pairs_mut().extend_pairs(pairs);
    let body_str = u.query().unwrap_or_default().to_owned();

    let resp = client
        .post(token_url)
        .timeout(Duration::from_millis(TOKEN_REQUEST_TIMEOUT_MS))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .header("DPoP", proof)
        .body(body_str)
        .send()
        .await
        .map_err(|e| format!("Token request failed: {e}"))?;
    let status = resp.status().as_u16();
    let dpop_nonce = resp
        .headers()
        .get("dpop-nonce")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let date_header = resp
        .headers()
        .get("date")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("Token response read failed: {e}"))?;
    let body: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        json!({ "error": "invalid_response", "error_description": String::from_utf8_lossy(&bytes).to_string() })
    });
    Ok(TokenResponse {
        status,
        body,
        dpop_nonce,
        date_header,
    })
}

fn parse_http_date_secs(raw: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc2822(raw)
        .ok()
        .map(|dt| dt.timestamp())
}

pub async fn exchange_code(
    client: &Client,
    token_url: &str,
    code: &str,
    code_verifier: &str,
    redirect_uri: &str,
    jwk: &Value,
) -> Result<(Value, Option<String>), String> {
    let jti = crate::services::dpop::sha256_b64url(code);
    let resp = post_token(
        client,
        token_url,
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("code_verifier", code_verifier),
            ("redirect_uri", redirect_uri),
        ],
        jwk,
        Some(&jti),
        None,
    )
    .await?;
    if !(200..300).contains(&resp.status) {
        let err = resp.body["error"].as_str().unwrap_or("token_exchange_failed");
        let desc = resp.body["error_description"].as_str().unwrap_or("");
        return Err(if desc.is_empty() {
            err.to_string()
        } else {
            format!("{err}: {desc}")
        });
    }
    let access = resp.body["access_token"].as_str().unwrap_or("");
    let exp_in = resp.body["expires_in"].as_f64().unwrap_or(0.0);
    if access.is_empty() || !exp_in.is_finite() || exp_in <= 0.0 {
        return Err("Token exchange returned incomplete credentials".to_string());
    }
    Ok((resp.body, resp.dpop_nonce))
}

pub async fn refresh_token(
    client: &Client,
    token_url: &str,
    creds: &Value,
) -> Result<Value, String> {
    let refresh_tok = creds["refreshToken"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "unrecoverable_refresh_error".to_string())?;
    let psd = &creds["providerSpecificData"];
    let jwk = &psd["dpopJwk"];
    if !crate::services::dpop::is_dpop_private_jwk(jwk) {
        return Err("unrecoverable_refresh_error".to_string());
    }
    let mut nonce = psd["dpopNonce"].as_str().map(str::to_string);
    let mut nonce_retried = false;
    let mut skew_retried = false;

    loop {
        let resp = post_token(
            client,
            token_url,
            &[("grant_type", "refresh_token"), ("refresh_token", refresh_tok)],
            jwk,
            None,
            nonce.as_deref(),
        )
        .await?;
        if (200..300).contains(&resp.status) {
            let access = resp.body["access_token"].as_str().unwrap_or("");
            let exp_in = resp.body["expires_in"].as_i64().unwrap_or(0);
            if access.is_empty() || exp_in <= 0 {
                return Err("Token refresh returned invalid credentials".to_string());
            }
            let next_refresh = resp.body["refresh_token"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(refresh_tok);
            let mut next_psd = serde_json::Map::new();
            if let Some(n) = resp.dpop_nonce.or(nonce) {
                next_psd.insert("dpopNonce".into(), json!(n));
            }
            if let Some(scope) = resp.body["scope"].as_str().filter(|s| !s.is_empty()) {
                next_psd.insert("scope".into(), json!(scope));
            }
            return Ok(json!({
                "accessToken": access,
                "refreshToken": next_refresh,
                "expiresIn": exp_in,
                "providerSpecificData": Value::Object(next_psd),
            }));
        }

        let err_code = resp.body["error"].as_str().unwrap_or("");
        if resp.status == 400 && err_code == "use_dpop_nonce" && !nonce_retried {
            if let Some(srv_nonce) = resp.dpop_nonce
                && nonce.as_deref() != Some(srv_nonce.as_str())
            {
                nonce = Some(srv_nonce);
                nonce_retried = true;
                continue;
            }
        }
        if resp.status == 400 && err_code == "invalid_dpop_proof" && !skew_retried {
            if let Some(date_hdr) = resp.date_header.as_deref().and_then(parse_http_date_secs) {
                let local_s = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                CLOCK_OFFSET_S.store(date_hdr - local_s, Ordering::Relaxed);
                skew_retried = true;
                continue;
            }
        }
        if DEAD_GRANT_CODES.contains(&err_code) {
            return Err("invalid_grant".to_string());
        }
        return Err(format!(
            "DPoP refresh failed (HTTP {}): {}",
            resp.status,
            resp.body["error_description"]
                .as_str()
                .unwrap_or(err_code)
        ));
    }
}

pub async fn complete_exchange(
    code: &str,
    code_verifier: &str,
    redirect_uri: &str,
    expected_nonce: Option<&str>,
) -> Result<Value, String> {
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(TOKEN_REQUEST_TIMEOUT_MS))
        .build()
        .map_err(|e| e.to_string())?;
    let jwk = crate::services::dpop::generate_dpop_key()?;
    let (tok, dpop_nonce) = exchange_code(
        &client,
        GOOGLE_AI_PLAN_TOKEN_URL,
        code,
        code_verifier,
        redirect_uri,
        &jwk,
    )
    .await?;

    let refresh_tok = tok["refresh_token"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Google OAuth response missing refresh_token".to_string())?;
    let id_token = tok["id_token"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Google OAuth response missing id_token".to_string())?;
    let scope = tok["scope"].as_str().unwrap_or("");
    if !scope.split_whitespace().any(|s| s == GOOGLE_AI_PLAN_QUOTA_SCOPE) {
        return Err("Google AI Plan permission scope was not granted".to_string());
    }

    let challenge = crate::services::dpop::sha256_b64url(code_verifier);
    let expected_nonce = expected_nonce
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| nonce_from_challenge(&challenge));
    let (sub, email) = verify_id_token(id_token, GOOGLE_AI_PLAN_CLIENT_ID, &expected_nonce)?;

    let mut psd = serde_json::Map::new();
    psd.insert("sub".into(), json!(sub));
    psd.insert("dpopJwk".into(), jwk.clone());
    if let Some(ref n) = dpop_nonce {
        psd.insert("dpopNonce".into(), json!(n));
    }
    if let Some(ref_exp) = tok["refresh_token_expires_in"].as_i64().filter(|&n| n > 0) {
        let at = chrono::Utc::now() + chrono::Duration::seconds(ref_exp);
        psd.insert("refreshExpiresAt".into(), json!(at.to_rfc3339()));
    }

    let verify_creds = json!({
        "refreshToken": refresh_tok,
        "providerSpecificData": Value::Object(psd.clone()),
    });
    let verified = refresh_token(&client, GOOGLE_AI_PLAN_TOKEN_URL, &verify_creds).await?;
    if let Some(next_nonce) = verified["providerSpecificData"]["dpopNonce"].as_str() {
        psd.insert("dpopNonce".into(), json!(next_nonce));
    }

    Ok(json!({
        "accessToken": verified["accessToken"],
        "refreshToken": verified["refreshToken"],
        "expiresIn": verified["expiresIn"],
        "email": email,
        "providerSpecificData": Value::Object(psd),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_id_token_enforces_iss_aud_exp_nonce_and_sub() {
        let now_s = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let challenge = crate::services::dpop::sha256_b64url("verifier-123");
        let nonce = nonce_from_challenge(&challenge);
        let mk = |claims: Value| {
            let h = URL_SAFE_NO_PAD.encode(b"{}");
            let p = URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes());
            format!("{h}.{p}.sig")
        };
        let good = mk(json!({
            "iss": "https://accounts.google.com",
            "aud": GOOGLE_AI_PLAN_CLIENT_ID,
            "exp": now_s + 300,
            "nonce": nonce,
            "sub": "sub-1",
            "email": "u@example.com"
        }));
        let (sub, email) = verify_id_token(&good, GOOGLE_AI_PLAN_CLIENT_ID, &nonce).unwrap();
        assert_eq!(sub, "sub-1");
        assert_eq!(email.as_deref(), Some("u@example.com"));

        let bad_nonce = mk(json!({
            "iss": "https://accounts.google.com",
            "aud": GOOGLE_AI_PLAN_CLIENT_ID,
            "exp": now_s + 300,
            "nonce": "wrong",
            "sub": "sub-1"
        }));
        assert!(verify_id_token(&bad_nonce, GOOGLE_AI_PLAN_CLIENT_ID, &nonce).is_err());

        let expired = mk(json!({
            "iss": "accounts.google.com",
            "aud": GOOGLE_AI_PLAN_CLIENT_ID,
            "exp": now_s - 120,
            "nonce": nonce,
            "sub": "sub-1"
        }));
        assert!(verify_id_token(&expired, GOOGLE_AI_PLAN_CLIENT_ID, &nonce).is_err());
    }
}
