//! ChatGPT "Sign in with ChatGPT" (SIWC) plan-usage executor.

use serde_json::{Map, Value, json};

pub const CHATGPT_ISSUER: &str = "https://auth.openai.com";
pub const CHATGPT_TOKEN_URL: &str = "https://auth.openai.com/api/accounts/oauth/token";
pub const CHATGPT_AUTHORIZE_URL: &str = "https://auth.openai.com/api/accounts/authorize";
pub const CHATGPT_RESOURCE: &str = "https://api.openai.com/v1";
pub const CHATGPT_RESPONSES_URL: &str = "https://api.openai.com/v1/responses";
pub const CHATGPT_PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
pub const CHATGPT_SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
pub const CHATGPT_CLIENT_ID: &str = "dynamic_agent_client";
pub const CHATGPT_AGENT_NAME: &str = "ChatGPT";

const OMIT_FIELDS: &[&str] = &[
    "background",
    "conversation",
    "max_output_tokens",
    "max_tokens",
    "max_completion_tokens",
    "max_tool_calls",
    "metadata",
    "moderation",
    "multi_agent",
    "prompt",
    "prompt_cache_retention",
    "safety_identifier",
    "temperature",
    "top_logprobs",
    "top_p",
    "truncation",
    "user",
    "previous_response_id",
];

fn is_hosted_tool(t: &str) -> bool {
    matches!(t, "web_search" | "web_search_preview")
}

fn is_client_tool(t: &str) -> bool {
    matches!(t, "function" | "custom")
}

fn sanitize_tools(tools: &Value, depth: usize) -> Result<Vec<Value>, String> {
    if depth > 5 {
        return Err("Invalid ChatGPT tools.".to_string());
    }
    let Some(arr) = tools.as_array() else {
        return Err("Invalid ChatGPT tools.".to_string());
    };
    let mut supported = Vec::new();
    for item in arr {
        let Some(obj) = item.as_object() else {
            return Err("Invalid ChatGPT tools.".to_string());
        };
        let typ = obj.get("type").and_then(Value::as_str).unwrap_or("");
        if typ == "namespace" {
            let sub = obj
                .get("tools")
                .ok_or_else(|| "Invalid ChatGPT tools.".to_string())?;
            supported.extend(sanitize_tools(sub, depth + 1)?);
        } else if is_hosted_tool(typ) || is_client_tool(typ) {
            supported.push(item.clone());
        }
    }
    Ok(supported)
}

pub fn has_chatgpt_plan_scope(psd: Option<&Value>) -> bool {
    let Some(scopes) = psd.and_then(|d| d.get("scopes")).and_then(Value::as_array) else {
        return true;
    };
    scopes
        .iter()
        .any(|s| s.as_str() == Some(CHATGPT_PLAN_SCOPE))
}

pub fn prepare_chatgpt_request(model: &str, source: &Value) -> Result<Value, String> {
    let mut body = source.as_object().cloned().unwrap_or_default();
    body.insert("model".into(), json!(model));
    body.insert("store".into(), json!(false));
    body.insert("stream".into(), json!(true));

    body.retain(|k, _| !k.starts_with('_') && !OMIT_FIELDS.contains(&k.as_str()));

    let mut input: Vec<Value> = match body.get("input") {
        Some(Value::String(s)) => vec![json!({ "role": "user", "content": s })],
        Some(Value::Array(arr)) => arr.clone(),
        _ => Vec::new(),
    };

    for item in &mut input {
        let Some(obj) = item.as_object_mut() else {
            continue;
        };
        if obj.get("type").and_then(Value::as_str) == Some("additional_tools") {
            let sub = obj
                .get("tools")
                .ok_or_else(|| "Invalid ChatGPT tools.".to_string())?;
            obj.insert("tools".into(), Value::Array(sanitize_tools(sub, 0)?));
        }
        if obj.get("role").and_then(Value::as_str) == Some("system") {
            obj.insert("role".into(), json!("developer"));
        }
    }

    if let Some(tools_val) = body.get("tools") {
        let arr = sanitize_tools(tools_val, 0)?;
        let mut client_tools = Vec::new();
        let mut hosted_tools = Vec::new();
        for tool in arr {
            let typ = tool.get("type").and_then(Value::as_str).unwrap_or("");
            if is_client_tool(typ) {
                client_tools.push(tool);
            } else {
                hosted_tools.push(tool);
            }
        }
        body.insert("tools".into(), Value::Array(hosted_tools));
        if !client_tools.is_empty() {
            input.insert(
                0,
                json!({
                    "type": "additional_tools",
                    "role": "developer",
                    "tools": client_tools,
                }),
            );
        }
    }

    body.insert("input".into(), Value::Array(input));
    Ok(Value::Object(body))
}

pub async fn execute(
    client: &reqwest::Client,
    endpoint: &str,
    request: &super::ExecutorRequest,
) -> anyhow::Result<reqwest::Response> {
    if !has_chatgpt_plan_scope(request.provider_specific_data.as_ref()) {
        let body = json!({
            "error": {
                "message": "ChatGPT plan usage was not authorized. Sign in again to enable it.",
                "type": "permission_error"
            }
        })
        .to_string()
        .into_bytes();
        let rebuilt = axum::http::Response::builder()
            .status(403)
            .header("content-type", "application/json")
            .body(reqwest::Body::from(body))?;
        return Ok(reqwest::Response::from(rebuilt));
    }

    let prepared = match prepare_chatgpt_request(&request.model, &request.body) {
        Ok(b) => b,
        Err(msg) => {
            let body = json!({
                "error": {
                    "message": msg,
                    "type": "invalid_request_error"
                }
            })
            .to_string()
            .into_bytes();
            let rebuilt = axum::http::Response::builder()
                .status(400)
                .header("content-type", "application/json")
                .body(reqwest::Body::from(body))?;
            return Ok(reqwest::Response::from(rebuilt));
        }
    };

    let token = request
        .access_token
        .as_deref()
        .filter(|s| !s.is_empty())
        .or(request.api_key.as_deref())
        .unwrap_or("");
    let url = reqwest::Url::parse(endpoint)?;
    let req = client
        .post(url)
        .header("Content-Type", "application/json")
        .header("Accept", "text/event-stream")
        .header("User-Agent", "9Router")
        .bearer_auth(token)
        .body(prepared.to_string())
        .build()?;
    super::send_request(client, req, request.provider_specific_data.as_ref()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepares_chatgpt_request_strips_omitted_fields_and_moves_client_tools() {
        let req = prepare_chatgpt_request(
            "gpt-6.3-astra",
            &json!({
                "_internal": true,
                "temperature": 0.4,
                "max_output_tokens": 1000,
                "input": [
                    {"role": "system", "content": "Be brief"},
                    {"role": "user", "content": "Hi"}
                ],
                "tools": [
                    {"type": "web_search"},
                    {"type": "function", "name": "get_time", "parameters": {"type": "object"}}
                ]
            }),
        )
        .unwrap();
        assert_eq!(req["model"], "gpt-6.3-astra");
        assert_eq!(req["store"], false);
        assert_eq!(req["stream"], true);
        assert!(req.get("_internal").is_none());
        assert!(req.get("temperature").is_none());
        assert!(req.get("max_output_tokens").is_none());
        assert_eq!(req["tools"], json!([{"type": "web_search"}]));
        assert_eq!(req["input"][0]["type"], "additional_tools");
        assert_eq!(req["input"][0]["role"], "developer");
        assert_eq!(req["input"][0]["tools"][0]["name"], "get_time");
        assert_eq!(req["input"][1]["role"], "developer");
    }

    #[test]
    fn strips_unsupported_tool_types_and_checks_scope() {
        let request = prepare_chatgpt_request(
            "gpt-6.3-astra",
            &json!({
                "input": "hello",
                "tools": [{"type": "code_interpreter"}, {"type": "namespace", "tools": [{"type": "function", "name": "search"}]}]
            }),
        )
        .unwrap();
        assert_eq!(request["tools"], json!([]));
        assert_eq!(request["input"][0]["tools"], json!([{"type": "function", "name": "search"}]));
        assert!(!has_chatgpt_plan_scope(Some(&json!({"scopes": ["openid", "profile"]}))));
        assert!(has_chatgpt_plan_scope(Some(&json!({"scopes": ["openid", "chatgpt.tokens.use.direct"]}))));
    }
}
