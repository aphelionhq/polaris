//! ZCode CLI login followed by Z.ai coding-plan credential resolution.
use anyhow::{Context, Result, ensure};
use reqwest::{Client, RequestBuilder};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
fn c() -> Result<Client> {
    Ok(Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(30))
        .build()?)
}
fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}
fn good(v: &Value) -> bool {
    v.is_null() || matches!(v.as_i64(), Some(0 | 200)) || matches!(v.as_str(), Some("0" | "200"))
}
fn init(c: &Client, token: &str) -> RequestBuilder {
    c.post("https://zcode.z.ai/api/v1/oauth/cli/init")
        .bearer_auth(token)
        .header("Content-Type", "application/json")
        .body(r#"{"provider":"zai"}"#)
}
fn poll_request(c: &Client, code: &str, token: &str) -> Result<RequestBuilder> {
    ensure!(!token.is_empty(), "ZCode poll token required");
    let mut u = reqwest::Url::parse("https://zcode.z.ai/api/v1/oauth/cli/poll/")?;
    u.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("invalid endpoint"))?
        .pop_if_empty()
        .push(code);
    Ok(c.get(u).bearer_auth(token))
}
async fn send(r: RequestBuilder) -> Result<Value> {
    let r = r
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("ZCode request failed"))?;
    ensure!(
        r.status().is_success(),
        "ZCode request rejected (HTTP {})",
        r.status()
    );
    let bytes = r
        .bytes()
        .await
        .map_err(|_| anyhow::anyhow!("invalid ZCode response"))?;
    let v: Value =
        serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("invalid ZCode JSON"))?;
    ensure!(
        good(&v["code"]) && v["success"] != false,
        "ZCode business request rejected"
    );
    Ok(v.get("data").cloned().unwrap_or(v))
}
pub async fn start() -> Result<Value> {
    let c = c()?;
    let mut b = [0u8; 32];
    SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| anyhow::anyhow!("random generation failed"))?;
    let token: String = b.iter().map(|b| format!("{b:02x}")).collect();
    let v = send(init(&c, &token)).await?;
    ensure!(
        !s(&v, "flow_id").is_empty() && !s(&v, "authorize_url").is_empty(),
        "invalid ZCode init response"
    );
    let expiry = v["expires_at"]
        .as_f64()
        .and_then(|n| {
            let ms = if n > 1e12 { n } else { n * 1000.0 };
            let n = ((ms - crate::routing::classify::now_ms() as f64) / 1000.0).floor() as i64;
            (n > 0).then_some(n)
        })
        .unwrap_or(300);
    Ok(
        json!({"device_code":v["flow_id"],"verification_uri":v["authorize_url"],"expires_in":expiry,"interval":v["poll_interval_sec"].as_i64().unwrap_or(3),"_zcodePollToken":token}),
    )
}
fn default_name(v: &str) -> bool {
    let n = v.trim().to_lowercase();
    n == "default" || n.contains("默认机构") || n.contains("默认项目")
}
fn location(v: &Value) -> Result<(String, String)> {
    let orgs = v["organizations"]
        .as_array()
        .context("Z.ai organizations missing")?;
    let eligible: Vec<_> = orgs
        .iter()
        .filter(|o| {
            !s(o, "organizationId").is_empty()
                && o["projects"].as_array().is_some_and(|ps| {
                    ps.iter()
                        .any(|p| p["projectType"] != "2" && p["projectType"] != 2)
                })
        })
        .collect();
    let org = eligible
        .iter()
        .find(|o| default_name(s(o, "organizationName")))
        .or_else(|| eligible.first())
        .context("Z.ai personal organization missing")?;
    let projects: Vec<_> = org["projects"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["projectType"] != "2" && p["projectType"] != 2)
        .collect();
    let project = projects
        .iter()
        .find(|p| default_name(s(p, "projectName")))
        .or_else(|| projects.first())
        .context("Z.ai project missing")?;
    ensure!(
        !s(project, "projectId").is_empty(),
        "Z.ai project ID missing"
    );
    Ok((
        s(org, "organizationId").into(),
        s(project, "projectId").into(),
    ))
}
fn segment(s: &str) -> String {
    let mut u = reqwest::Url::parse("https://localhost/").unwrap();
    u.path_segments_mut().unwrap().pop_if_empty().push(s);
    u.path().trim_start_matches('/').into()
}
pub async fn poll(payload: &Value) -> Result<Value> {
    let c = c()?;
    let v = send(poll_request(
        &c,
        s(payload, "deviceCode"),
        s(&payload["extraData"], "_zcodePollToken"),
    )?)
    .await?;
    if v["status"] == "failed" {
        return Ok(json!({"error":"access_denied"}));
    }
    if v["status"] != "ready" {
        return Ok(json!({"error":"authorization_pending"}));
    }
    let provider = &v["zai"];
    let access = provider["access_token"]
        .as_str()
        .or_else(|| provider["accessToken"].as_str())
        .or_else(|| v["accessToken"].as_str())
        .or_else(|| v["access_token"].as_str())
        .filter(|s| !s.is_empty())
        .context("Z.ai OAuth token missing")?;
    let login = send(
        c.post("https://api.z.ai/api/auth/z/login")
            .header("Content-Type", "application/json")
            .body(json!({"token":access}).to_string()),
    )
    .await?;
    let business = login["access_token"]
        .as_str()
        .or_else(|| login["accessToken"].as_str())
        .filter(|s| !s.is_empty())
        .context("Z.ai business token missing")?;
    let customer = send(
        c.get("https://api.z.ai/api/biz/customer/getCustomerInfo")
            .bearer_auth(business)
            .header("Content-Type", "application/json"),
    )
    .await?;
    let (org, project) = location(&customer)?;
    let url = format!(
        "https://api.z.ai/api/biz/v1/organization/{}/projects/{}/api_keys",
        segment(&org),
        segment(&project)
    );
    let keys = send(
        c.get(&url)
            .bearer_auth(business)
            .header("Content-Type", "application/json"),
    )
    .await?;
    let key = if let Some(k) = keys
        .as_array()
        .and_then(|ks| ks.iter().find(|k| k["name"] == "zcode-api-key"))
    {
        k.clone()
    } else {
        send(
            c.post(&url)
                .bearer_auth(business)
                .header("Content-Type", "application/json")
                .body(r#"{"name":"zcode-api-key"}"#),
        )
        .await?
    };
    let public = s(&key, "apiKey").trim();
    ensure!(!public.is_empty(), "Z.ai API key missing");
    let secret = send(
        c.get(format!("{url}/copy/{}", segment(public)))
            .bearer_auth(business)
            .header("Content-Type", "application/json"),
    )
    .await?;
    let secret = s(&secret, "secretKey").trim();
    ensure!(!secret.is_empty(), "Z.ai secret key missing");
    let user = &v["user"];
    Ok(
        json!({"access_token":format!("{public}.{secret}"),"email":user["email"],"displayName":user["name"].as_str().or_else(||user["email"].as_str()),"providerSpecificData":{"authMethod":"cli_poll","username":user["name"],"userId":user["user_id"],"zcodeJwtToken":v["token"],"zaiBusinessToken":business,"zaiRefreshToken":provider["refresh_token"].as_str().or_else(||provider["refreshToken"].as_str()).or_else(||v["refresh_token"].as_str()).or_else(||v["refreshToken"].as_str())}}),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn glm_init_poll_and_default_personal_project() {
        let c = c().unwrap();
        let r = init(&c, "poll-token").build().unwrap();
        assert_eq!(r.headers()["authorization"], "Bearer poll-token");
        assert_eq!(
            r.body().unwrap().as_bytes().unwrap(),
            br#"{"provider":"zai"}"#
        );
        let r = poll_request(&c, "code /?", "poll-token")
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(r.method(), reqwest::Method::GET);
        assert!(r.url().as_str().ends_with("code%20%2F%3F"));
        assert!(poll_request(&c, "code", "").is_err());
        let v = json!({"organizations":[{"organizationId":"org","organizationName":"default","projects":[{"projectId":"team","projectType":"2"},{"projectId":"personal","projectName":"default"}]}]});
        assert_eq!(location(&v).unwrap(), ("org".into(), "personal".into()));
        for v in [json!(null), json!(0), json!(200), json!("0")] {
            assert!(good(&v));
        }
        assert!(!good(&json!(401)));
    }
}
