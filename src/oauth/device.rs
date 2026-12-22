//! Provider-specific device grants. Request construction is separate for offline parity tests.
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{Client, RequestBuilder};
use ring::{
    digest::{SHA256, digest},
    rand::{SecureRandom, SystemRandom},
};
use serde_json::{Value, json};
const GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";

pub fn supports(p: &str) -> bool {
    if p == "glm" {
        return true;
    }
    super::device_kiro_buddy::supports(p)
        || matches!(
            p,
            "qoder"
                | "qoder-cn"
                | "kilocode"
                | "muse"
                | "minimax-code"
                | "minimax-code-global"
                | "kimi"
                | "kimi-coding"
                | "opencode-go"
                | "opencode-zen"
                | "opendesign-go"
                | "opendesign"
        )
}
fn client() -> Result<Client> {
    Ok(Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(30))
        .build()?)
}
fn random(n: usize) -> Result<String> {
    let mut bytes = vec![0; n];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| anyhow::anyhow!("random generation failed"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}
fn uuid() -> Result<String> {
    let mut b = [0u8; 16];
    SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| anyhow::anyhow!("random generation failed"))?;
    b[6] = (b[6] & 15) | 64;
    b[8] = (b[8] & 63) | 128;
    let h: String = b.iter().map(|v| format!("{v:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    ))
}
fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}
fn qoder_base(p: &str) -> &'static str {
    if p == "qoder-cn" {
        "https://openapi.qoder.com.cn"
    } else {
        "https://openapi.qoder.sh"
    }
}
fn minimax_base(p: &str) -> &'static str {
    if p == "minimax-code-global" {
        "https://account.minimax.io"
    } else {
        "https://account.minimax.cn"
    }
}
fn form(c: &Client, url: &str, fields: &[(&str, &str)]) -> Result<RequestBuilder> {
    let mut encoded = reqwest::Url::parse("https://localhost/")?;
    encoded
        .query_pairs_mut()
        .extend_pairs(fields.iter().copied());
    Ok(c.post(url)
        .header("Accept", "application/json")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(encoded.query().unwrap_or_default().to_owned()))
}
pub(crate) fn kimi_headers(r: RequestBuilder, id: &str) -> RequestBuilder {
    r.header("x-msh-platform", "9router")
        .header("x-msh-version", env!("CARGO_PKG_VERSION"))
        .header("x-msh-device-id", id)
        .header("x-msh-device-name", "unknown")
        .header(
            "x-msh-device-model",
            format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        )
}
async fn send(r: RequestBuilder, allow_error: bool) -> Result<(reqwest::StatusCode, Value)> {
    let res = r
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("OAuth request failed"))?;
    let status = res.status();
    if matches!(status.as_u16(), 202 | 404) && allow_error {
        return Ok((status, json!({"error":"authorization_pending"})));
    }
    let bytes = res
        .bytes()
        .await
        .map_err(|_| anyhow::anyhow!("invalid OAuth response"))?;
    let v: Value = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("invalid OAuth JSON response (HTTP {status})"))?;
    ensure!(
        status.is_success() || allow_error && v["error"].is_string(),
        "OAuth endpoint returned HTTP {status}"
    );
    Ok((status, v))
}
fn start_request(c: &Client, p: &str, challenge: &str, device: &str) -> Result<RequestBuilder> {
    match p {
        "minimax-code" | "minimax-code-global" => form(
            c,
            &format!("{}/oauth2/device/code", minimax_base(p)),
            &[
                ("client_id", "mcode-public"),
                ("scope", "agent.default"),
                ("audience", "agent-backend"),
                ("code_challenge", challenge),
                ("code_challenge_method", "S256"),
            ],
        ),
        "muse" => Ok(form(
            c,
            "https://auth.meta.com/oidc/device/authorization/",
            &[("client_id", "1031625952748946")],
        )?
        .header("x-api-version", "1.0.0")),
        "kilocode" => Ok(c
            .post("https://api.kilo.ai/api/device-auth/codes")
            .header("Content-Type", "application/json")),
        "kimi" | "kimi-coding" => Ok(kimi_headers(
            form(
                c,
                "https://auth.kimi.com/api/oauth/device_authorization",
                &[("client_id", "17e5f671-d194-4dfb-9706-5516cb48c098")],
            )?,
            device,
        )),
        "opencode-go" | "opencode-zen" => Ok(c
            .post("https://opencode.ai/console/auth/device/code")
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .header("User-Agent", "opencode/1.18.31")
            .body(json!({"client_id": "opencode-cli", "supports_org_scope": true}).to_string())),
        _ => anyhow::bail!("unsupported device provider"),
    }
}
fn qoder_start(p: &str, verifier: &str, nonce: &str, machine: &str) -> Result<Value> {
    let challenge = URL_SAFE_NO_PAD.encode(digest(&SHA256, verifier.as_bytes()).as_ref());
    let login = if p == "qoder-cn" {
        "https://qoder.com.cn/device/selectAccounts"
    } else {
        "https://qoder.com/device/selectAccounts"
    };
    let mut url = reqwest::Url::parse(login)?;
    url.query_pairs_mut().extend_pairs([
        ("challenge", challenge.as_str()),
        ("challenge_method", "S256"),
        ("machine_id", machine),
        ("nonce", nonce),
    ]);
    Ok(
        json!({"device_code":nonce,"user_code":nonce[..8].to_uppercase(),"verification_uri":login,"verification_uri_complete":url.as_str(),"expires_in":300,"interval":2,"codeVerifier":verifier,"_qoderNonce":nonce,"_qoderMachineId":machine}),
    )
}
fn normalize_start(p: &str, mut v: Value, device: &str) -> Result<Value> {
    match p {
        "kilocode" => {
            ensure!(
                !text(&v, "code").is_empty() && !text(&v, "verificationUrl").is_empty(),
                "invalid Kilo device response"
            );
            Ok(
                json!({"device_code":v["code"],"user_code":v["code"],"verification_uri":v["verificationUrl"],"verification_uri_complete":v["verificationUrl"],"expires_in":v["expiresIn"].as_i64().unwrap_or(300),"interval":3}),
            )
        }
        "minimax-code" | "minimax-code-global" => {
            let user = text(&v, "user_code");
            let code = text(&v, "device_code");
            let uri = [
                "verification_uri_complete",
                "verification_uri",
                "verification_url",
            ]
            .iter()
            .find_map(|k| v[k].as_str().filter(|s| !s.is_empty()))
            .context("MiniMax verification URI missing")?;
            ensure!(!user.is_empty(), "MiniMax user code missing");
            let by_user = code.is_empty();
            let interval = v["interval"].as_f64().filter(|n| *n > 0.0).unwrap_or(5.0);
            let expiry = v["expires_in"]
                .as_f64()
                .filter(|n| *n > 0.0)
                .or_else(|| {
                    v["expired_in"].as_f64().filter(|n| *n > 0.0).map(|n| {
                        if n >= 1e12 {
                            ((n - crate::routing::classify::now_ms() as f64) / 1000.0)
                                .ceil()
                                .max(1.0)
                        } else {
                            n
                        }
                    })
                })
                .unwrap_or(600.0);
            Ok(
                json!({"device_code":if by_user {user} else {code},"user_code":user,"verification_uri":uri,"expires_in":expiry,"interval":if by_user && interval >= 60.0 {(interval/1000.0).round()} else {interval},"_minimaxPollByUser":by_user}),
            )
        }
        "kimi" | "kimi-coding" => {
            let base = "https://www.kimi.com/code/authorize_device";
            if text(&v, "verification_uri").is_empty() {
                v["verification_uri"] = json!(base);
            }
            if text(&v, "verification_uri_complete").is_empty() {
                let mut url = reqwest::Url::parse(base)?;
                url.query_pairs_mut()
                    .append_pair("user_code", text(&v, "user_code"));
                v["verification_uri_complete"] = json!(url.as_str());
            }
            if v["interval"].as_u64().unwrap_or(0) == 0 {
                v["interval"] = json!(5);
            }
            v["_kimiDeviceId"] = json!(device);
            Ok(v)
        }
        "opencode-go" | "opencode-zen" => {
            ensure!(!text(&v, "device_code").is_empty(), "OpenCode device sign-in response is missing device_code");
            let base = reqwest::Url::parse("https://opencode.ai/console/")?;
            let abs = |raw: &str| -> String {
                if raw.is_empty() {
                    String::new()
                } else {
                    base.join(raw).map(|u| u.to_string()).unwrap_or_else(|_| raw.to_string())
                }
            };
            let ver_uri = abs(text(&v, "verification_uri"));
            let ver_complete_raw = text(&v, "verification_uri_complete");
            let ver_complete = if ver_complete_raw.is_empty() {
                ver_uri.clone()
            } else {
                abs(ver_complete_raw)
            };
            if !ver_uri.is_empty() {
                v["verification_uri"] = json!(ver_uri);
            }
            if !ver_complete.is_empty() {
                v["verification_uri_complete"] = json!(ver_complete);
            }
            if v["expires_in"].as_u64().unwrap_or(0) == 0 {
                v["expires_in"] = json!(600);
            }
            if v["interval"].as_u64().unwrap_or(0) == 0 {
                v["interval"] = json!(5);
            }
            Ok(v)
        }
        _ => Ok(v),
    }
}
pub async fn start(p: &str, _params: &Value) -> Result<Value> {
    if p == "glm" {
        return super::device_glm::start().await;
    }
    if super::device_kiro_buddy::supports(p) {
        return super::device_kiro_buddy::start(p, _params).await;
    }
    let verifier = random(32)?;
    if matches!(p, "qoder" | "qoder-cn") {
        return qoder_start(p, &verifier, &uuid()?, &uuid()?);
    }
    if matches!(p, "opendesign-go" | "opendesign") {
        return opendesign_start().await;
    }
    let c = client()?;
    let device = uuid()?;
    let challenge = URL_SAFE_NO_PAD.encode(digest(&SHA256, verifier.as_bytes()).as_ref());
    let (_, v) = send(start_request(&c, p, &challenge, &device)?, false).await?;
    let mut v = normalize_start(p, v, &device)?;
    v["codeVerifier"] = json!(verifier);
    Ok(v)
}
fn poll_request(c: &Client, p: &str, payload: &Value) -> Result<RequestBuilder> {
    let code = text(payload, "deviceCode");
    let extra = &payload["extraData"];
    let verifier = payload["codeVerifier"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| text(extra, "_qoderVerifier"));
    ensure!(!code.is_empty(), "device code required");
    match p {
        "qoder" | "qoder-cn" => {
            ensure!(!verifier.is_empty(), "Qoder verifier required");
            let mut u = reqwest::Url::parse(&format!("{}/api/v1/deviceToken/poll", qoder_base(p)))?;
            u.query_pairs_mut().extend_pairs([
                ("nonce", code),
                ("verifier", verifier),
                ("challenge_method", "S256"),
            ]);
            Ok(c.get(u)
                .header("Accept", "application/json")
                .header("User-Agent", "Go-http-client/2.0"))
        }
        "minimax-code" | "minimax-code-global" => {
            ensure!(!verifier.is_empty(), "MiniMax verifier required");
            form(
                c,
                &format!("{}/oauth2/token", minimax_base(p)),
                &[
                    ("grant_type", GRANT),
                    (
                        if extra["_minimaxPollByUser"] == true {
                            "user_code"
                        } else {
                            "device_code"
                        },
                        code,
                    ),
                    ("client_id", "mcode-public"),
                    ("code_verifier", verifier),
                ],
            )
        }
        "kilocode" => {
            let mut u = reqwest::Url::parse("https://api.kilo.ai/api/device-auth/codes/")?;
            u.path_segments_mut()
                .map_err(|_| anyhow::anyhow!("invalid Kilo endpoint"))?
                .pop_if_empty()
                .push(code);
            Ok(c.get(u))
        }
        "muse" => Ok(form(
            c,
            "https://auth.meta.com/oidc/device/token/",
            &[
                ("grant_type", GRANT),
                ("device_code", code),
                ("client_id", "1031625952748946"),
            ],
        )?
        .header("x-api-version", "1.0.0")),
        "kimi" | "kimi-coding" => Ok(kimi_headers(
            form(
                c,
                "https://auth.kimi.com/api/oauth/token",
                &[
                    ("grant_type", GRANT),
                    ("device_code", code),
                    ("client_id", "17e5f671-d194-4dfb-9706-5516cb48c098"),
                ],
            )?,
            text(extra, "_kimiDeviceId"),
        )),
        "opencode-go" | "opencode-zen" => Ok(c
            .post("https://opencode.ai/console/auth/device/token")
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .header("User-Agent", "opencode/1.18.31")
            .body(json!({
                "grant_type": GRANT,
                "device_code": code,
                "client_id": "opencode-cli"
            }).to_string())),
        _ => anyhow::bail!("unsupported device provider"),
    }
}
fn qoder_expiry(v: &Value) -> i64 {
    let at = v["expires_at"]
        .as_f64()
        .or_else(|| v["expires_at"].as_str().and_then(|s| s.parse().ok()))
        .or_else(|| crate::db::unix_millis_of(text(v, "expires_at")));
    at.map(|ms| ((ms - crate::routing::classify::now_ms() as f64) / 1000.0).floor() as i64)
        .unwrap_or_else(|| v["expires_in"].as_i64().unwrap_or(30 * 86400))
        .max(86400)
}
pub async fn poll(p: &str, payload: &Value) -> Result<Value> {
    if p == "glm" {
        return super::device_glm::poll(payload).await;
    }
    if super::device_kiro_buddy::supports(p) {
        return super::device_kiro_buddy::poll(p, payload).await;
    }
    if matches!(p, "opendesign-go" | "opendesign") {
        return opendesign_poll(payload).await;
    }
    let c = client()?;
    let req = poll_request(&c, p, payload)?;
    // Kilo communicates terminal states using status codes without JSON bodies.
    let (status, mut v) = if p == "kilocode" {
        let res = req
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("Kilo poll failed"))?;
        let status = res.status();
        if let Some(error) = match status.as_u16() {
            202 => Some("authorization_pending"),
            403 => Some("access_denied"),
            410 => Some("expired_token"),
            _ => None,
        } {
            return Ok(json!({"error":error}));
        }
        ensure!(status.is_success(), "Kilo poll rejected");
        let bytes = res
            .bytes()
            .await
            .map_err(|_| anyhow::anyhow!("invalid Kilo response"))?;
        (
            status,
            serde_json::from_slice::<Value>(&bytes)
                .map_err(|_| anyhow::anyhow!("invalid Kilo JSON"))?,
        )
    } else {
        send(req, true).await?
    };
    if v["error"].is_string() {
        return Ok(v);
    }
    match p {
        "qoder" | "qoder-cn" => {
            ensure!(
                status.is_success() && !text(&v, "token").is_empty(),
                "Qoder token missing"
            );
            let profile = send(
                c.get(format!("{}/api/v1/userinfo", qoder_base(p)))
                    .bearer_auth(text(&v, "token"))
                    .header("Accept", "application/json")
                    .header("User-Agent", "Go-http-client/2.0"),
                false,
            )
            .await
            .ok()
            .map(|(_, v)| v)
            .unwrap_or(json!({}));
            let email = text(&profile, "email").trim();
            let user = text(&v, "user_id");
            Ok(
                json!({"access_token":v["token"],"refresh_token":v["refresh_token"],"expires_in":qoder_expiry(&v),"email":if !email.is_empty() {email.to_owned()} else if !user.is_empty() {format!("qoder-user-{user}")} else {String::new()},"displayName":profile["name"].as_str().or_else(||profile["username"].as_str()),"providerSpecificData":{"authMethod":"device","userId":user,"machineId":text(&payload["extraData"],"_qoderMachineId"),"organizationId":text(&profile,"organization_id")}}),
            )
        }
        "kilocode" => {
            if v["status"] != "approved" || text(&v, "token").is_empty() {
                return Ok(json!({"error":"authorization_pending"}));
            }
            let profile = send(
                c.get("https://api.kilo.ai/api/profile")
                    .bearer_auth(text(&v, "token")),
                false,
            )
            .await
            .ok()
            .map(|(_, v)| v)
            .unwrap_or(json!({}));
            Ok(
                json!({"access_token":v["token"],"email":v["userEmail"],"providerSpecificData":if profile["organizations"][0]["id"].is_null() {json!({})} else {json!({"orgId":profile["organizations"][0]["id"]})}}),
            )
        }
        "muse" => {
            let oauth = text(&v, "access_token");
            ensure!(!oauth.is_empty(), "Muse token missing");
            let key = mint_muse_key(&c, oauth).await?;
            ensure!(
                key["is_subs_active"] != false && !text(&key, "api_key").is_empty(),
                "exchange_failed: Muse active subscription API key required; restart login"
            );
            Ok(
                json!({"access_token":key["api_key"],"email":text(&key,"user_email").trim().to_lowercase(),"providerSpecificData":{"authMethod":"device_code","oauthAccessToken":oauth,"subscriptionTier":key["subs_tier_name"]}}),
            )
        }
        "minimax-code" | "minimax-code-global" => {
            if let Some(s) = v["status"].as_str() {
                return Ok(
                    json!({"error":match s {"pending"=>"authorization_pending","slow_down"=>"slow_down","denied"|"access_denied"=>"access_denied","expired"|"expired_token"=>"expired_token",_=>"unexpected_status"}}),
                );
            }
            if v["expires_in"].as_i64().unwrap_or(0) <= 0 {
                v["expires_in"] = json!(3600);
            }
            Ok(v)
        }
        "kimi" | "kimi-coding" => {
            v["providerSpecificData"] = json!({"authMethod":"device_code","deviceId":payload["extraData"]["_kimiDeviceId"]});
            Ok(v)
        }
        "opencode-go" | "opencode-zen" => {
            let access = text(&v, "access_token").to_string();
            ensure!(!access.is_empty(), "No access token received");
            let server = "https://opencode.ai/console";
            let (user_res, orgs_res) = tokio::join!(
                send(
                    c.get(format!("{server}/api/user"))
                        .bearer_auth(&access)
                        .header("Accept", "application/json")
                        .header("User-Agent", "opencode/1.18.31"),
                    false
                ),
                send(
                    c.get(format!("{server}/api/orgs"))
                        .bearer_auth(&access)
                        .header("Accept", "application/json")
                        .header("User-Agent", "opencode/1.18.31"),
                    false
                ),
            );
            let user = user_res.ok().map(|(_, u)| u).unwrap_or(json!({}));
            let orgs = orgs_res.ok().map(|(_, o)| o).unwrap_or(json!([]));
            let org_list = orgs.as_array().cloned().unwrap_or_default();
            let preferred_org = text(&v, "org_id");
            let org = if !preferred_org.is_empty() {
                org_list.iter().find(|o| o["id"].as_str() == Some(preferred_org)).cloned()
            } else {
                let mut sorted = org_list;
                sorted.sort_by(|a, b| {
                    a["name"].as_str().unwrap_or("").cmp(b["name"].as_str().unwrap_or(""))
                        .then_with(|| a["id"].as_str().unwrap_or("").cmp(b["id"].as_str().unwrap_or("")))
                });
                sorted.into_iter().next()
            };
            let mut psd = serde_json::Map::new();
            psd.insert("authMethod".into(), json!("oauth"));
            psd.insert("server".into(), json!(server));
            if let Some(acc) = user["id"].as_str().filter(|s| !s.is_empty()) {
                psd.insert("accountId".into(), json!(acc));
            }
            if let Some(ref o) = org {
                if let Some(oid) = o["id"].as_str().filter(|s| !s.is_empty()) {
                    psd.insert("orgId".into(), json!(oid));
                }
                if let Some(oname) = o["name"].as_str().filter(|s| !s.is_empty()) {
                    psd.insert("orgName".into(), json!(oname));
                }
            }
            if let Some(email) = user["email"].as_str().filter(|s| !s.is_empty()) {
                v["email"] = json!(email);
            }
            v["providerSpecificData"] = Value::Object(psd);
            Ok(v)
        }
        _ => Ok(v),
    }
}
async fn mint_muse_key(c: &Client, token: &str) -> Result<Value> {
    for attempt in 0..3 {
        let res = c
            .post("https://api.meta.ai/muse-code/key")
            .bearer_auth(token)
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .header("x-api-version", "1.0.0")
            .body(r#"{"onboard":true}"#)
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("exchange_failed: Muse key mint failed; restart login"))?;
        let status = res.status();
        if (status.as_u16() == 429 || status.is_server_error()) && attempt < 2 {
            tokio::time::sleep(std::time::Duration::from_secs(5 * (attempt + 1))).await;
            continue;
        }
        ensure!(
            status.is_success(),
            "exchange_failed: Muse key mint HTTP {status}; restart login"
        );
        let bytes = res
            .bytes()
            .await
            .map_err(|_| anyhow::anyhow!("exchange_failed: invalid Muse key response"))?;
        return serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("exchange_failed: invalid Muse key JSON"));
    }
    anyhow::bail!("exchange_failed: Muse key mint failed")
}

const OPENDESIGN_API_BASE: &str = "https://amr-api.open-design.ai/api/v1";
const OPENDESIGN_UA: &str = "open-design-cli/1.0.0";

async fn opendesign_request_json(
    c: &Client,
    method: reqwest::Method,
    url: &str,
    body: Option<Value>,
    bearer: Option<&str>,
) -> Result<(u16, Value)> {
    for attempt in 0..3 {
        let mut req = c
            .request(method.clone(), url)
            .header("Accept", "application/json")
            .header("User-Agent", OPENDESIGN_UA)
            .timeout(std::time::Duration::from_secs(20));
        if let Some(tok) = bearer {
            req = req.bearer_auth(tok);
        }
        if let Some(ref b) = body {
            req = req.header("Content-Type", "application/json").body(b.to_string());
        }
        match req.send().await {
            Ok(resp) => {
                let status = resp.status().as_u16();
                if matches!(status, 502..=504 | 520..=524) && attempt < 2 {
                    tokio::time::sleep(std::time::Duration::from_millis(500 * (attempt + 1) as u64)).await;
                    continue;
                }
                let bytes = resp.bytes().await.unwrap_or_default();
                let val: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
                    json!({ "text": String::from_utf8_lossy(&bytes).to_string() })
                });
                return Ok((status, val));
            }
            Err(e) => {
                if attempt == 2 {
                    return Err(e.into());
                }
                tokio::time::sleep(std::time::Duration::from_millis(500 * (attempt + 1) as u64)).await;
            }
        }
    }
    anyhow::bail!("OpenDesign request failed")
}

fn opendesign_normalize_start(v: &Value) -> Result<Value> {
    let device_id = text(v, "deviceId").trim();
    let device_secret = text(v, "deviceSecret").trim();
    let activation_url = text(v, "activationUrl").trim();
    ensure!(
        !device_id.is_empty() && !device_secret.is_empty() && !activation_url.is_empty(),
        "OpenDesign sign-in response is missing device credentials"
    );
    let expires_in = v["expiresAt"]
        .as_str()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| (dt.timestamp() - chrono::Utc::now().timestamp()).max(1))
        .unwrap_or(600);
    let interval = v["pollIntervalSeconds"]
        .as_i64()
        .filter(|n| *n > 0)
        .unwrap_or(2);
    Ok(json!({
        "device_code": device_id,
        "user_code": text(v, "userCode").trim(),
        "verification_uri": activation_url,
        "verification_uri_complete": activation_url,
        "expires_in": expires_in,
        "interval": interval,
        "_deviceSecret": device_secret,
    }))
}

async fn opendesign_start() -> Result<Value> {
    let c = client()?;
    let host = std::env::var("HOSTNAME").unwrap_or_else(|_| "9router".to_string());
    let (status, body) = opendesign_request_json(
        &c,
        reqwest::Method::POST,
        &format!("{OPENDESIGN_API_BASE}/cli/device-authorizations"),
        Some(json!({
            "cliVersion": "9router",
            "host": host,
            "profile": "prod",
        })),
        None,
    )
    .await?;
    if !(200..300).contains(&status) {
        let detail = body["error"]["message"]
            .as_str()
            .or_else(|| body["message"].as_str())
            .unwrap_or("");
        anyhow::bail!(
            "OpenDesign sign-in failed (HTTP {status}){}",
            if detail.is_empty() { String::new() } else { format!(": {detail}") }
        );
    }
    opendesign_normalize_start(&body)
}

async fn opendesign_resolve_workspace(c: &Client, control_key: &str) -> Option<String> {
    if let Ok((st, body)) = opendesign_request_json(
        c,
        reqwest::Method::GET,
        &format!("{OPENDESIGN_API_BASE}/workspaces/current"),
        None,
        Some(control_key),
    )
    .await
        && (200..300).contains(&st)
        && let Some(id) = body["activeWorkspaceId"]
            .as_str()
            .or_else(|| body["workspaceId"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return Some(id.to_string());
    }
    if let Ok((st, body)) = opendesign_request_json(
        c,
        reqwest::Method::GET,
        &format!("{OPENDESIGN_API_BASE}/workspaces"),
        None,
        Some(control_key),
    )
    .await
        && (200..300).contains(&st)
    {
        let ids: Vec<&str> = body["items"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|i| i["workspaceId"].as_str().map(str::trim).filter(|s| !s.is_empty()))
                    .collect()
            })
            .unwrap_or_default();
        if ids.len() == 1 {
            return Some(ids[0].to_string());
        }
    }
    None
}

async fn opendesign_poll(payload: &Value) -> Result<Value> {
    let device_code = text(payload, "deviceCode");
    let device_secret = text(&payload["extraData"], "_deviceSecret");
    if device_secret.is_empty() {
        return Ok(json!({ "error": "missing_device_secret" }));
    }
    let c = client()?;
    let url = format!("{OPENDESIGN_API_BASE}/cli/device-authorizations/{device_code}/token");
    let Ok((status, body)) = opendesign_request_json(
        &c,
        reqwest::Method::POST,
        &url,
        Some(json!({ "deviceSecret": device_secret })),
        None,
    )
    .await
    else {
        return Ok(json!({ "error": "authorization_pending" }));
    };

    let st_str = text(&body, "status").to_ascii_lowercase();
    let control_key = text(&body, "controlKey").trim();
    let runtime_key = ["runtimeKey", "apiKey", "api_key", "access_token", "accessToken"]
        .iter()
        .find_map(|k| body[k].as_str().map(str::trim).filter(|s| !s.is_empty()));

    if (200..300).contains(&status)
        && let Some(rk) = runtime_key
    {
        let mut psd = serde_json::Map::new();
        psd.insert("authMethod".into(), json!("oauth"));
        if !control_key.is_empty() {
            psd.insert("opendesignControlKey".into(), json!(control_key));
            if let Some(ws) = opendesign_resolve_workspace(&c, control_key).await {
                psd.insert("opendesignWorkspaceId".into(), json!(ws));
            }
        }
        return Ok(json!({
            "access_token": rk,
            "email": body["user"]["email"].as_str().map(str::trim).filter(|s| !s.is_empty()),
            "providerSpecificData": Value::Object(psd),
        }));
    }
    if (200..300).contains(&status) && !control_key.is_empty() {
        anyhow::bail!("exchange_failed: no_runtime_key");
    }
    if matches!(status, 401 | 404 | 410)
        || matches!(st_str.as_str(), "expired" | "canceled" | "cancelled" | "denied" | "rejected")
    {
        let denied = matches!(st_str.as_str(), "denied" | "rejected");
        return Ok(json!({
            "error": if denied { "access_denied" } else { "expired_token" },
            "error_description": body["message"].as_str().or_else(|| body["error"]["message"].as_str()).unwrap_or(""),
        }));
    }
    Ok(json!({ "error": "authorization_pending" }))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fields(r: reqwest::Request) -> std::collections::HashMap<String, String> {
        let mut url = reqwest::Url::parse("https://localhost/").unwrap();
        url.set_query(Some(
            std::str::from_utf8(r.body().unwrap().as_bytes().unwrap()).unwrap(),
        ));
        url.query_pairs().into_owned().collect()
    }
    #[test]
    fn minimax_regions_pkce_and_user_code() {
        for p in ["minimax-code", "minimax-code-global"] {
            let c = client().unwrap();
            let r = start_request(&c, p, "challenge", "")
                .unwrap()
                .build()
                .unwrap();
            assert_eq!(
                r.url().as_str(),
                format!("{}/oauth2/device/code", minimax_base(p))
            );
            let f = fields(r);
            assert_eq!(f["audience"], "agent-backend");
            assert_eq!(f["code_challenge_method"], "S256");
            assert_eq!(f["code_challenge"], "challenge");
            let v = normalize_start(p,json!({"user_code":"abc","verification_url":"https://example.com","interval":5000,"expired_in":600}),"").unwrap();
            assert_eq!(v["device_code"], "abc");
            assert_eq!(v["interval"], 5.0);
            assert_eq!(v["_minimaxPollByUser"], true);
            let f = fields(poll_request(&c,p,&json!({"deviceCode":"abc","codeVerifier":"verifier","extraData":{"_minimaxPollByUser":true}})).unwrap().build().unwrap());
            assert_eq!(f["user_code"], "abc");
            assert_eq!(f["code_verifier"], "verifier");
            assert!(!f.contains_key("device_code"));
        }
    }
    #[test]
    fn qoder_regions_local_start_and_poll() {
        for p in ["qoder", "qoder-cn"] {
            let v = qoder_start(
                p,
                "verifier",
                "12345678-1234-4567-8901-123456789012",
                "machine",
            )
            .unwrap();
            let u = reqwest::Url::parse(v["verification_uri_complete"].as_str().unwrap()).unwrap();
            let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
            assert_eq!(q["challenge_method"], "S256");
            assert_eq!(q["machine_id"], "machine");
            assert!(!q["challenge"].is_empty());
            let r = poll_request(
                &client().unwrap(),
                p,
                &json!({"deviceCode":"nonce &","extraData":{"_qoderVerifier":"verifier +"}}),
            )
            .unwrap()
            .build()
            .unwrap();
            assert_eq!(r.method(), reqwest::Method::GET);
            assert_eq!(
                r.url().host_str(),
                reqwest::Url::parse(qoder_base(p)).unwrap().host_str()
            );
            let q: std::collections::HashMap<_, _> = r.url().query_pairs().into_owned().collect();
            assert_eq!(q["nonce"], "nonce &");
            assert_eq!(q["verifier"], "verifier +");
        }
        assert_eq!(qoder_expiry(&json!({"expires_in":0})), 86400);
    }
    #[test]
    fn muse_version_header_on_both_requests() {
        let c = client().unwrap();
        for r in [
            start_request(&c, "muse", "", "").unwrap(),
            poll_request(&c, "muse", &json!({"deviceCode":"code"})).unwrap(),
        ] {
            let r = r.build().unwrap();
            assert_eq!(r.headers()["x-api-version"], "1.0.0");
            assert_eq!(fields(r)["client_id"], "1031625952748946");
        }
    }
    #[test]
    fn kilo_start_empty_body_and_encoded_poll_segment() {
        let c = client().unwrap();
        let r = start_request(&c, "kilocode", "", "")
            .unwrap()
            .build()
            .unwrap();
        assert!(r.body().is_none());
        assert_eq!(r.method(), reqwest::Method::POST);
        let r = poll_request(&c, "kilocode", &json!({"deviceCode":"a/b?"}))
            .unwrap()
            .build()
            .unwrap();
        assert!(r.url().as_str().ends_with("a%2Fb%3F"));
        assert_eq!(
            normalize_start(
                "kilocode",
                json!({"code":"c","verificationUrl":"https://kilo.ai"}),
                ""
            )
            .unwrap()["interval"],
            3
        );
    }
    #[test]
    fn kimi_alias_device_identity_preserved() {
        for p in ["kimi", "kimi-coding"] {
            let c = client().unwrap();
            let r = start_request(&c, p, "", "device").unwrap().build().unwrap();
            assert_eq!(r.headers()["x-msh-device-id"], "device");
            let r = poll_request(
                &c,
                p,
                &json!({"deviceCode":"c","extraData":{"_kimiDeviceId":"same-device"}}),
            )
            .unwrap()
            .build()
            .unwrap();
            assert_eq!(r.headers()["x-msh-device-id"], "same-device");
            let v =
                normalize_start(p, json!({"device_code":"c","user_code":"u"}), "device").unwrap();
            assert_eq!(v["_kimiDeviceId"], "device");
            assert!(
                v["verification_uri_complete"]
                    .as_str()
                    .unwrap()
                    .contains("user_code=u")
            );
        }
    }
}
