//! Gemini 4 long decode (upstream `utils/geminiLongDecode.js`).
//!
//! One request returns at most 64K tokens. When budget remains, the candidate ends with
//! `CONTINUATION` and a token, and the caller repeats the same request with that token.
//! The hops are joined here so clients see one answer with the summed usage.

use std::collections::VecDeque;

use axum::body::{Body, BodyDataStream, Bytes};
use futures_core::Stream;
use serde_json::{Map, Value, json};

use super::ExecutorRequest;

const HOP_TOKENS: u64 = 65_536;
pub(super) const MAX_OUTPUT: u64 = 1_048_576;
const MAX_HOPS: u64 = 20;
const CONTINUATION: &str = "CONTINUATION";

fn inner(body: &Value) -> &Value {
    if body["request"].is_object() { &body["request"] } else { body }
}

/// Hops this request may take, or 0 when one is enough.
pub(super) fn max_hops(request: &ExecutorRequest) -> u64 {
    if !matches!(request.provider.as_str(), "gemini" | "antigravity") {
        return 0;
    }
    let Some(asked) = inner(&request.body)["generationConfig"]["maxOutputTokens"].as_u64() else { return 0 };
    let caps = crate::services::capabilities::get_capabilities_for_model(Some(&request.provider), &request.model, None);
    let limit = if request.stream { HOP_TOKENS } else { caps.non_streaming_hop_tokens.unwrap_or(HOP_TOKENS) };
    if !caps.long_decode || asked <= limit { 0 } else { MAX_HOPS.max(MAX_OUTPUT.div_ceil(limit)) }
}

fn with_token(request: &ExecutorRequest, token: &str) -> ExecutorRequest {
    let mut next = request.clone();
    let enveloped = next.body["request"].is_object();
    let target = if enveloped { &mut next.body["request"] } else { &mut next.body };
    target["continuationToken"] = json!(token);
    next
}

/// Cloud Code wraps the Gemini response in `response`; the Gemini API does not.
fn unwrap(root: &mut Value) -> &mut Value {
    if root["candidates"].is_null() && root["response"].is_object() { &mut root["response"] } else { root }
}

/// Takes the continuation token out of a response, leaving no trace of the hop in it.
fn take_token(resp: &mut Value) -> Option<String> {
    let outer = resp.as_object_mut().and_then(|o| o.remove("continuationToken"));
    let candidate = resp.pointer_mut("/candidates/0")?.as_object_mut()?;
    let own = candidate.remove("continuationToken");
    if candidate.get("finishReason").and_then(Value::as_str) != Some(CONTINUATION) {
        return None;
    }
    let token = own.or(outer).and_then(|t| t.as_str().map(str::to_owned)).filter(|t| !t.is_empty());
    if token.is_some() {
        candidate.remove("finishReason");
    } else {
        candidate.insert("finishReason".into(), json!("MAX_TOKENS"));
    }
    token
}

fn add_usage(total: &mut Map<String, Value>, usage: &Value) {
    for (key, value) in usage.as_object().into_iter().flatten() {
        let sum = value.as_u64().map(|v| json!(v + total.get(key).and_then(Value::as_u64).unwrap_or(0)));
        total.insert(key.clone(), sum.unwrap_or_else(|| value.clone()));
    }
}

async fn next_hop(client: &reqwest::Client, request: &ExecutorRequest, token: &str) -> Option<reqwest::Response> {
    match Box::pin(super::execute_once(client, with_token(request, token))).await {
        Ok(r) if r.status().is_success() => Some(r),
        Ok(r) => {
            tracing::warn!("long decode hop failed: {}", r.status());
            None
        }
        Err(e) => {
            tracing::warn!("long decode hop failed: {e}");
            None
        }
    }
}

fn rebuild(status: reqwest::StatusCode, headers: &reqwest::header::HeaderMap, body: reqwest::Body) -> anyhow::Result<reqwest::Response> {
    let mut out = axum::http::Response::builder().status(status);
    for (name, value) in headers {
        if name != reqwest::header::CONTENT_LENGTH && name != reqwest::header::CONTENT_ENCODING {
            out = out.header(name, value);
        }
    }
    Ok(reqwest::Response::from(out.body(body)?))
}

pub(super) async fn run(client: &reqwest::Client, request: ExecutorRequest, max_hops: u64) -> anyhow::Result<reqwest::Response> {
    let first = Box::pin(super::execute_once(client, request.clone())).await?;
    if !first.status().is_success() {
        return Ok(first);
    }
    let (status, headers) = (first.status(), first.headers().clone());
    let body = if request.stream {
        let hops = Hops { client: client.clone(), request, max_hops, hop: 1, body: Body::from_stream(first.bytes_stream()).into_data_stream(), line: vec![], token: None, base: Map::new(), usage: Value::Null, wrapped: false };
        reqwest::Body::wrap_stream(hops.into_stream())
    } else {
        reqwest::Body::from(join(client, &request, first.bytes().await?, max_hops).await)
    };
    rebuild(status, &headers, body)
}

async fn join(client: &reqwest::Client, request: &ExecutorRequest, first: Bytes, max_hops: u64) -> Vec<u8> {
    let Ok(mut root) = serde_json::from_slice::<Value>(&first) else { return first.to_vec() };
    let mut token = take_token(unwrap(&mut root));
    if token.is_none() {
        return root.to_string().into_bytes();
    }
    let mut parts = VecDeque::new();
    let mut usage = Map::new();
    let mut hop = 1;
    loop {
        let resp = unwrap(&mut root);
        if let Some(Value::Array(p)) = resp.pointer_mut("/candidates/0/content/parts").map(Value::take) {
            parts.extend(p);
        }
        add_usage(&mut usage, &resp["usageMetadata"]);
        let Some(t) = token.take().filter(|_| hop < max_hops) else { break };
        let Some(response) = next_hop(client, request, &t).await else { break };
        let Some(mut next) = response.bytes().await.ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { break };
        token = take_token(unwrap(&mut next));
        root = next;
        hop += 1;
    }
    let resp = unwrap(&mut root);
    let candidate = &mut resp["candidates"][0];
    if candidate["finishReason"].is_null() {
        candidate["finishReason"] = json!("MAX_TOKENS");
    }
    if candidate["content"]["role"].is_null() {
        candidate["content"]["role"] = json!("model");
    }
    candidate["content"]["parts"] = Value::Array(parts.into());
    if !usage.is_empty() {
        resp["usageMetadata"] = Value::Object(usage);
    }
    root.to_string().into_bytes()
}

/// Streaming hops: events pass through, with intermediate finishes hidden and usage kept cumulative.
struct Hops {
    client: reqwest::Client,
    request: ExecutorRequest,
    max_hops: u64,
    hop: u64,
    body: BodyDataStream,
    line: Vec<u8>,
    token: Option<String>,
    base: Map<String, Value>,
    usage: Value,
    wrapped: bool,
}

impl Hops {
    fn rewrite(&mut self, line: &[u8]) -> Vec<u8> {
        let raw = || [line, b"\n"].concat();
        let Some(mut root) = line.strip_prefix(b"data:").and_then(|d| serde_json::from_slice::<Value>(d).ok()).filter(Value::is_object) else {
            return raw();
        };
        self.wrapped |= root["candidates"].is_null() && root["response"].is_object();
        let resp = unwrap(&mut root);
        if let Some(token) = take_token(resp) {
            self.token = Some(token);
        }
        if resp["usageMetadata"].is_object() {
            self.usage = resp["usageMetadata"].clone();
            let mut total = self.base.clone();
            add_usage(&mut total, &self.usage);
            resp["usageMetadata"] = Value::Object(total);
        }
        format!("data: {root}\n").into_bytes()
    }

    fn truncated(&mut self) -> Vec<u8> {
        let mut resp = json!({ "candidates": [{ "finishReason": "MAX_TOKENS", "index": 0 }] });
        add_usage(&mut self.base, &self.usage);
        if !self.base.is_empty() {
            resp["usageMetadata"] = json!(self.base);
        }
        let root = if self.wrapped { json!({ "response": resp }) } else { resp };
        format!("data: {root}\n\n").into_bytes()
    }

    fn into_stream(self) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static {
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        tokio::spawn(self.pump(tx));
        Receiver(rx)
    }

    /// Stops as soon as the client goes away: the send fails and the upstream body is dropped.
    async fn pump(mut self, tx: tokio::sync::mpsc::Sender<Result<Bytes, std::io::Error>>) {
        loop {
            while let Some(chunk) = tokio::select! {
                c = std::future::poll_fn(|cx| std::pin::Pin::new(&mut self.body).poll_next(cx)) => c,
                _ = tx.closed() => return,
            } {
                let data = match chunk {
                    Ok(data) => data,
                    Err(e) => {
                        let _ = tx.send(Err(std::io::Error::other(e))).await;
                        return;
                    }
                };
                self.line.extend_from_slice(&data);
                let mut out = Vec::new();
                while let Some(end) = self.line.iter().position(|b| *b == b'\n') {
                    let line: Vec<u8> = self.line.drain(..=end).collect();
                    let line = line[..end].strip_suffix(b"\r").unwrap_or(&line[..end]).to_vec();
                    out.extend(self.rewrite(&line));
                }
                if !out.is_empty() && tx.send(Ok(out.into())).await.is_err() {
                    return;
                }
            }
            if !self.line.is_empty() {
                let line = std::mem::take(&mut self.line);
                let mut out = self.rewrite(&line);
                out.push(b'\n');
                if tx.send(Ok(out.into())).await.is_err() {
                    return;
                }
            }
            let Some(token) = self.token.take() else { return };
            let next = if self.hop < self.max_hops {
                tokio::select! { r = next_hop(&self.client, &self.request, &token) => r, _ = tx.closed() => return }
            } else {
                None
            };
            let Some(next) = next else {
                let end = self.truncated();
                let _ = tx.send(Ok(end.into())).await;
                return;
            };
            let usage = std::mem::take(&mut self.usage);
            add_usage(&mut self.base, &usage);
            self.body = Body::from_stream(next.bytes_stream()).into_data_stream();
            self.hop += 1;
        }
    }
}

struct Receiver(tokio::sync::mpsc::Receiver<Result<Bytes, std::io::Error>>);

impl Stream for Receiver {
    type Item = Result<Bytes, std::io::Error>;
    fn poll_next(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

#[cfg(test)]
mod tests {
    use axum::{Router, routing::post};

    use super::*;

    fn request(base: &str, stream: bool, tokens: u64) -> ExecutorRequest {
        ExecutorRequest {
            provider: "gemini".into(),
            model: "gemini-4-hydrogen".into(),
            body: json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}],"generationConfig":{"maxOutputTokens":tokens}}),
            stream,
            api_key: Some("k".into()),
            base_url: Some(base.into()),
            ..Default::default()
        }
    }

    /// Hop 1 asks to continue; hop 2 ends, or fails when `broken`.
    async fn upstream(broken: bool) -> String {
        let reply = move |uri: axum::http::Uri, body: String| async move {
            let sent: Value = serde_json::from_str(&body).unwrap();
            let second = sent["continuationToken"] == "next";
            assert_eq!(sent["contents"].as_array().unwrap().len(), 1, "partial output is never sent back");
            if second && broken {
                return Err(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
            }
            let (text, finish) = if second { ("b", "STOP") } else { ("a", CONTINUATION) };
            let mut resp = json!({"candidates":[{"content":{"role":"model","parts":[{"text":text}]},"finishReason":finish}],"usageMetadata":{"totalTokenCount":10}});
            if !second {
                resp["candidates"][0]["continuationToken"] = json!("next");
            }
            Ok(if uri.path().contains("stream") { format!("data: {resp}\r\n\r\n") } else { resp.to_string() })
        };
        let app = Router::new().fallback(post(reply));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/models", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        base
    }

    #[test]
    fn only_long_budgets_on_long_decode_models_take_hops() {
        assert_eq!(max_hops(&request("", true, 65_536)), 0);
        assert_eq!(max_hops(&request("", true, 65_537)), 20);
        let mut carbon = request("", false, 40_000);
        carbon.model = "gemini-4-carbon".into();
        assert_eq!(max_hops(&carbon), 32);
        carbon.stream = true;
        assert_eq!(max_hops(&carbon), 0);
        carbon.model = "gemini-3.8-flash".into();
        carbon.body["generationConfig"]["maxOutputTokens"] = json!(200_000);
        assert_eq!(max_hops(&carbon), 0);
    }

    #[tokio::test]
    async fn json_hops_join_into_one_response() {
        let client = reqwest::Client::new();
        for (broken, text, finish, tokens) in [(false, "ab", "STOP", 20), (true, "a", "MAX_TOKENS", 10)] {
            let base = upstream(broken).await;
            let resp = crate::executors::execute(&client, request(&base, false, 200_000)).await.unwrap();
            let v: Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap();
            let parts = v["candidates"][0]["content"]["parts"].as_array().unwrap();
            assert_eq!(parts.iter().map(|p| p["text"].as_str().unwrap()).collect::<String>(), text);
            assert_eq!(v["candidates"][0]["finishReason"], finish);
            assert_eq!(v["usageMetadata"]["totalTokenCount"], tokens);
            assert!(!v.to_string().contains("continuationToken"));
        }
    }

    #[tokio::test]
    async fn stream_hops_look_like_one_turn() {
        let client = reqwest::Client::new();
        for (broken, finish, tokens) in [(false, "STOP", 20), (true, "MAX_TOKENS", 10)] {
            let base = upstream(broken).await;
            let resp = crate::executors::execute(&client, request(&base, true, 200_000)).await.unwrap();
            let text = resp.text().await.unwrap();
            let events: Vec<Value> = text.lines().filter_map(|l| l.strip_prefix("data: ")).map(|l| serde_json::from_str(l).unwrap()).collect();
            assert_eq!(events.len(), 2);
            assert!(events[0]["candidates"][0]["finishReason"].is_null());
            assert_eq!(events[1]["candidates"][0]["finishReason"], finish);
            assert_eq!(events[1]["usageMetadata"]["totalTokenCount"], tokens);
            assert!(!text.contains("continuationToken") && !text.contains(CONTINUATION));
        }
    }
}
