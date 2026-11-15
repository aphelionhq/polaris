//! AWS registration and CodeBuddy browser polling protocols.
use anyhow::{Context, Result, ensure};
use reqwest::{Client, RequestBuilder};
use serde_json::{Value, json};
const GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
pub fn supports(p: &str) -> bool {
    matches!(p, "kiro" | "codebuddy-cn" | "codebuddy-intl")
}
fn client() -> Result<Client> {
    Ok(Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(30))
        .build()?)
}
fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}
fn region(v: &Value) -> Result<&str> {
    let r = v["_region"]
        .as_str()
        .or_else(|| v["region"].as_str())
        .unwrap_or("us-east-1")
        .trim();
    let parts: Vec<_> = r.split('-').collect();
    ensure!(
        parts.len() == 3
            && parts[0].len() == 2
            && parts[0].bytes().all(|b| b.is_ascii_lowercase())
            && !parts[1].is_empty()
            && parts[1].bytes().all(|b| b.is_ascii_lowercase())
            && (1..=2).contains(&parts[2].len())
            && parts[2].bytes().all(|b| b.is_ascii_digit()),
        "invalid AWS region"
    );
    Ok(r)
}
fn json_post(c: &Client, url: &str, v: Value) -> RequestBuilder {
    c.post(url)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .body(v.to_string())
}
fn register(c: &Client, r: &str) -> RequestBuilder {
    json_post(
        c,
        &format!("https://oidc.{r}.amazonaws.com/client/register"),
        json!({"clientName":"kiro-oauth-client","clientType":"public","scopes":["codewhisperer:completions","codewhisperer:analysis","codewhisperer:conversations"],"grantTypes":[GRANT,"refresh_token"],"issuerUrl":"https://identitycenter.amazonaws.com/ssoins-722374e8c3c8e6c6"}),
    )
}
fn buddy_request(c: &Client, p: &str, code: Option<&str>) -> Result<RequestBuilder> {
    let (host, platform, agent) = if p == "codebuddy-cn" {
        ("copilot.tencent.com", "CLI", "CLI/2.63.2 CodeBuddy/2.63.2")
    } else {
        ("www.codebuddy.ai", "ide", "IDE/2.63.2 CodeBuddy/2.63.2")
    };
    let mut u = reqwest::Url::parse(&format!(
        "https://{host}/v2/plugin/auth/{}",
        if code.is_some() { "token" } else { "state" }
    ))?;
    u.query_pairs_mut().append_pair(
        if code.is_some() { "state" } else { "platform" },
        code.unwrap_or(platform),
    );
    let mut r = if code.is_some() {
        c.get(u)
    } else {
        c.post(u)
            .header("Content-Type", "application/json")
            .body("{}")
    };
    r = r
        .header("Accept", "application/json")
        .header("User-Agent", agent)
        .header("X-Requested-With", "XMLHttpRequest")
        .header("X-Domain", host)
        .header("X-No-Authorization", "true")
        .header("X-No-User-Id", "true")
        .header("X-Product", "SaaS");
    if code.is_some() {
        r = r
            .header("X-No-Enterprise-Id", "true")
            .header("X-No-Department-Info", "true");
    }
    Ok(r)
}
async fn send(r: RequestBuilder, poll: bool) -> Result<Value> {
    let res = r
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("OAuth request failed"))?;
    let status = res.status();
    let bytes = res
        .bytes()
        .await
        .map_err(|_| anyhow::anyhow!("invalid OAuth response"))?;
    let v: Value =
        serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("invalid OAuth JSON"))?;
    ensure!(
        status.is_success() || poll && v["error"].is_string(),
        "OAuth endpoint returned HTTP {status}"
    );
    Ok(v)
}
fn kiro_poll(c: &Client, payload: &Value) -> Result<RequestBuilder> {
    let e = &payload["extraData"];
    let r = region(e)?;
    ensure!(
        !s(e, "_clientId").is_empty() && !s(e, "_clientSecret").is_empty(),
        "Kiro client registration required"
    );
    Ok(json_post(
        c,
        &format!("https://oidc.{r}.amazonaws.com/token"),
        json!({"clientId":e["_clientId"],"clientSecret":e["_clientSecret"],"deviceCode":payload["deviceCode"],"grantType":GRANT}),
    ))
}
pub async fn start(p: &str, params: &Value) -> Result<Value> {
    let c = client()?;
    if p != "kiro" {
        let v = send(buddy_request(&c, p, None)?, false).await?;
        ensure!(
            v["code"] == 0
                && !s(&v["data"], "state").is_empty()
                && !s(&v["data"], "authUrl").is_empty(),
            "CodeBuddy state response invalid"
        );
        return Ok(
            json!({"device_code":v["data"]["state"],"verification_uri":v["data"]["authUrl"],"user_code":"","interval":5,"_isCodeBuddy":true}),
        );
    }
    let r = region(params)?;
    let info = send(register(&c, r), false).await?;
    let id = info["clientId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("Kiro registration missing client ID")?;
    let secret = info["clientSecret"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("Kiro registration missing client secret")?;
    let start = params["start_url"]
        .as_str()
        .or_else(|| params["startUrl"].as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("https://view.awsapps.com/start");
    let method = if params["auth_method"] == "idc" || params["authMethod"] == "idc" {
        "idc"
    } else {
        "builder-id"
    };
    let v = send(
        json_post(
            &c,
            &format!("https://oidc.{r}.amazonaws.com/device_authorization"),
            json!({"clientId":id,"clientSecret":secret,"startUrl":start}),
        ),
        false,
    )
    .await?;
    Ok(
        json!({"device_code":v["deviceCode"],"user_code":v["userCode"],"verification_uri":v["verificationUri"],"verification_uri_complete":v["verificationUriComplete"],"expires_in":v["expiresIn"],"interval":v["interval"].as_i64().unwrap_or(5),"_clientId":id,"_clientSecret":secret,"_region":r,"_authMethod":method,"_startUrl":start}),
    )
}
fn map_kiro(v: &Value, e: &Value) -> Value {
    json!({"access_token":v["accessToken"],"refresh_token":v["refreshToken"],"expires_in":v["expiresIn"],"providerSpecificData":{"profileArn":v["profileArn"],"clientId":e["_clientId"],"clientSecret":e["_clientSecret"],"region":e["_region"].as_str().unwrap_or("us-east-1"),"authMethod":e["_authMethod"].as_str().unwrap_or("builder-id"),"startUrl":e["_startUrl"].as_str().unwrap_or("https://view.awsapps.com/start")}})
}
pub async fn poll(p: &str, payload: &Value) -> Result<Value> {
    let c = client()?;
    if p == "kiro" {
        let v = send(kiro_poll(&c, payload)?, true).await?;
        if v["error"].is_string() {
            return Ok(v);
        }
        return Ok(map_kiro(&v, &payload["extraData"]));
    }
    let v = send(buddy_request(&c, p, Some(s(payload, "deviceCode")))?, true).await?;
    if v["code"] == 11217 {
        return Ok(json!({"error":"authorization_pending"}));
    }
    ensure!(v["code"] == 0, "CodeBuddy grant rejected");
    let d = &v["data"];
    Ok(
        json!({"access_token":d["accessToken"],"refresh_token":d["refreshToken"],"token_type":d["tokenType"].as_str().unwrap_or("Bearer"),"expires_in":d["expiresIn"].as_i64().filter(|n|*n>0).unwrap_or(86400),"providerSpecificData":{}}),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn kiro_registration_poll_and_storage() {
        let c = client().unwrap();
        let r = register(&c, "eu-west-1").build().unwrap();
        assert_eq!(
            r.url().as_str(),
            "https://oidc.eu-west-1.amazonaws.com/client/register"
        );
        let b: Value = serde_json::from_slice(r.body().unwrap().as_bytes().unwrap()).unwrap();
        assert_eq!(b["clientType"], "public");
        assert_eq!(b["scopes"].as_array().unwrap().len(), 3);
        let e = json!({"_clientId":"public-id","_clientSecret":"test-only","_region":"eu-west-1","_authMethod":"idc","_startUrl":"https://sso.awsapps.com/start"});
        let r = kiro_poll(&c, &json!({"deviceCode":"code","extraData":e}))
            .unwrap()
            .build()
            .unwrap();
        let b: Value = serde_json::from_slice(r.body().unwrap().as_bytes().unwrap()).unwrap();
        assert_eq!(b["deviceCode"], "code");
        assert_eq!(b["clientSecret"], "test-only");
        assert_eq!(
            map_kiro(&json!({"accessToken":"token"}), &e)["providerSpecificData"]["authMethod"],
            "idc"
        );
        assert!(region(&json!({"region":"evil.test/path"})).is_err());
    }
    #[test]
    fn buddy_regions_state_post_token_get() {
        for p in ["codebuddy-cn", "codebuddy-intl"] {
            let c = client().unwrap();
            let r = buddy_request(&c, p, None).unwrap().build().unwrap();
            assert_eq!(r.method(), reqwest::Method::POST);
            assert_eq!(r.body().unwrap().as_bytes().unwrap(), b"{}");
            assert!(r.url().query().unwrap().contains(if p == "codebuddy-cn" {
                "platform=CLI"
            } else {
                "platform=ide"
            }));
            let r = buddy_request(&c, p, Some("a &b")).unwrap().build().unwrap();
            assert_eq!(r.method(), reqwest::Method::GET);
            assert!(r.body().is_none());
            assert_eq!(r.headers()["X-No-Enterprise-Id"], "true");
            assert_eq!(r.url().query_pairs().next().unwrap().1, "a &b");
        }
    }
}
