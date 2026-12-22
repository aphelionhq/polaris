//! Server-side replay of signed reasoning, ported from 9router v0.6.5
//! (`claudeThinkingStore.js`, `codexThinkingStore.js`, `thoughtSignatureStore.js`).
//!
//! Clients drop provider signatures between turns. We keep them encrypted in PostgreSQL, bound to the
//! caller, account, session, model and the exact visible history, and put them back on the next turn.
//! Every lookup may miss: a lost entry costs reasoning continuity, never the request.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde_json::{Map, Value, json};
use sqlx::PgPool;

use crate::handlers::Credentials;
use crate::translator::schema::defaults;

const MAX_FRAME: usize = 2 * 1024 * 1024;
const MAX_STREAM: usize = 4 * MAX_FRAME;
const MAX_NATIVE: usize = 32 * 1024 * 1024;
const MAX_ITEMS: usize = 256;
const CODEX_PREFIX: &str = "gAAAA";
const SIGNED_ID: &str = "__thought__";
const IMPORTED_HISTORY: &str = "skip_thought_signature_validator";
/// Set on blocks whose signature this gateway issued, so the Claude filter keeps unknown formats.
pub const ISSUED: &str = "_issued";
const DB_TIMEOUT: Duration = Duration::from_secs(2);

const ISSUER: &str = "thinking-issuer";
const CLAUDE_TURN: &str = "claude-turn";
const SIGNED_TURN: &str = "signed-turn";
const ANCHOR: &str = "responses-turn";
const REJECTED: &str = "responses-rejected";

const THOUGHT_FIELDS: [&str; 2] = ["thoughtSignature", "thought_signature"];
const PRIVATE_FIELDS: [&str; 11] = [
    "reasoning_signature", "reasoning_opaque", "encrypted_content", "thoughtSignature", "thought_signature", "signature",
    "reasoning_encrypted_content", "redactedContent", "reasoningOpaque", "reasoningEncryptedContent", "redactedData",
];
/// Chat fields that carry a signature: (key, whole value replaces, restores reasoning_content too).
const CHAT_FIELDS: [(&str, bool, bool); 3] =
    [("reasoning_signature", false, false), ("reasoning_opaque", true, true), ("encrypted_content", true, true)];

type Change = (String, Option<Value>);
/// Message index -> (turn id, blocks put back), needed to undo a restore the provider rejects.
type Restored = HashMap<usize, (String, Vec<Value>)>;

#[derive(Clone, Debug)]
pub struct ReplayContext {
    pub db: PgPool,
    pub secret: Option<[u8; 32]>,
    pub caller: Option<String>,
    /// This attempt runs on another account than the one the conversation started on.
    pub account_changed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Adapter { Chat, Responses, Claude, Gemini }

#[derive(Clone, Copy, Debug, PartialEq)]
enum Protocol { Other, Anthropic, Codex, Grok }

#[derive(Clone, Debug)]
pub struct ReplayScope {
    store: Option<(PgPool, [u8; 32])>,
    adapter: Option<Adapter>,
    protocol: Protocol,
    provider: String,
    model: String,
    connection: String,
    source: String,
    target: String,
    owner: String,
    preserve_details: bool,
    text_only: bool,
    store_blocks: bool,
    native: bool,
    capture: bool,
    track_issuer: bool,
    allow_history: bool,
    replay: bool,
    translated: bool,
    prefix: Option<String>,
    restored: Restored,
}

pub struct ScopeInput<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    pub source: &'a str,
    pub target: &'a str,
    pub body: &'a Value,
    pub credentials: &'a Credentials,
    pub client_tool: Option<&'a str>,
    pub context: Option<&'a ReplayContext>,
}

// ---- hashing and signatures ----

/// JSON clients rewrite 1.0 as 1, so integral floats must hash like integers.
fn canonical(value: Value) -> Value {
    match value {
        Value::Array(a) => Value::Array(a.into_iter().map(canonical).collect()),
        Value::Object(o) => Value::Object(o.into_iter().map(|(k, v)| (k, canonical(v))).collect()),
        Value::Number(n) if n.is_f64() => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 9e15 => json!(f as i64),
            _ => Value::Number(n),
        },
        other => other,
    }
}

fn digest(value: Value) -> String {
    let bytes = canonical(value).to_string();
    ring::digest::digest(&ring::digest::SHA256, bytes.as_bytes()).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn record_key(kind: &str, id: &str) -> String {
    digest(json!([kind, id]))
}

pub fn is_placeholder_signature(value: &str) -> bool {
    let value = value.trim();
    value.is_empty()
        || value == IMPORTED_HISTORY
        || value == defaults::DEFAULT_THINKING_AG_SIGNATURE
        || value == defaults::DEFAULT_THINKING_GEMINI_CLI_SIGNATURE
        || value == defaults::DEFAULT_THINKING_VERTEX_SIGNATURE
        || value == defaults::DEFAULT_CLAUDE_SIGNATURE
}

fn signature(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| s.len() <= MAX_FRAME && !is_placeholder_signature(s))
}

fn is_thinking(block: &Value) -> bool {
    matches!(block["type"].as_str(), Some("thinking" | "redacted_thinking"))
}

fn is_thought_type(block: &Value) -> bool {
    is_thinking(block) || block["type"] == "reasoning"
}

/// The opaque value a Claude thinking block carries, valid or not.
fn claude_value(block: &Value) -> Option<&str> {
    match block["type"].as_str()? {
        "thinking" => block["signature"].as_str(),
        "redacted_thinking" => block["data"].as_str(),
        _ => None,
    }
    .filter(|s| !s.is_empty())
}

fn thought(part: &Value) -> Option<(&'static str, &Value)> {
    THOUGHT_FIELDS.iter().find_map(|k| part.get(*k).filter(|v| !v.is_null()).map(|v| (*k, v)))
}

fn nonblank(value: &Value) -> bool {
    value.as_str().is_some_and(|s| !s.trim().is_empty())
}

fn text_parts(content: &Value) -> Option<Vec<Value>> {
    match content {
        Value::String(s) => Some(vec![json!({"type":"text","text":s})]),
        Value::Array(a) => Some(a.clone()),
        _ => None,
    }
}

// ---- storage ----

/// Records loaded for one pass. A pure function runs, reports what it missed, and runs again.
#[derive(Default)]
struct Records {
    known: HashMap<String, Option<Value>>,
    missing: Vec<String>,
}

impl Records {
    fn read(&mut self, kind: &str, id: &str) -> Option<Value> {
        let key = record_key(kind, id);
        match self.known.get(&key) {
            Some(value) => value.clone(),
            None => { self.missing.push(key); None }
        }
    }

    /// None: never seen. Some(false): issued to someone else, or rejected.
    fn issued(&mut self, value: &str, owner: &str) -> Option<bool> {
        self.read(ISSUER, &digest(json!(value))).map(|record| record["owner"] == owner)
    }

    fn issuer_changes(&mut self, values: &[String], owner: &str) -> Option<Vec<Change>> {
        let mut changes = Vec::new();
        for value in values.iter().collect::<HashSet<_>>() {
            if self.issued(value, owner) == Some(false) { return None; }
            changes.push((record_key(ISSUER, &digest(json!(value))), Some(json!({"owner":owner}))));
        }
        Some(changes)
    }
}

/// Each pass hashes the whole history, so keep the number of passes small and bounded.
const MAX_PASSES: usize = 5;

impl ReplayScope {
    pub fn new(input: ScopeInput<'_>) -> Self {
        let ScopeInput { provider, model, source, target, body, credentials, client_tool, context } = input;
        let adapter = match target {
            "openai" => Some(Adapter::Chat),
            "openai-responses" => Some(Adapter::Responses),
            "claude" => Some(Adapter::Claude),
            "gemini" | "gemini-cli" | "vertex" | "antigravity" => Some(Adapter::Gemini),
            _ => None,
        };
        let protocol = match provider {
            "claude" | "anthropic" => Protocol::Anthropic,
            "codex" => Protocol::Codex,
            "xai" | "grok-cli" => Protocol::Grok,
            _ => Protocol::Other,
        };
        let text_only = provider == "deepseek"
            || (provider == "opencode-go" && target == "claude" && model.to_ascii_lowercase().contains("deepseek"));
        let connection = credentials.connection_id.clone();
        let account = &credentials.provider_specific_data;
        let session = conversation_id(&credentials.raw_headers, body);
        let shared = matches!(provider, "codex" | "deepseek") && session.is_some() && adapter.is_some();
        let caller = context.and_then(|c| c.caller.clone()).filter(|s| !s.is_empty());
        let header = |name: &str| header(&credentials.raw_headers, name);
        let client = json!([caller, session, header("x-claude-code-session-id"), header("x-claude-code-agent-id")]);
        let workspace = ["workspaceId", "chatgptAccountId", "accountId"].iter().find_map(|k| account[*k].as_str().filter(|s| !s.is_empty()));
        let identity = match (&session, shared) {
            (None, _) => json!([workspace, caller, body["prompt_cache_key"]]),
            (Some(_), true) => client,
            (Some(_), false) => json!([workspace, client, account["projectId"]]),
        };
        let owner = digest(json!([provider, (!shared).then_some(&connection), model, identity, target]));
        // Without a caller two users could share a scope, so nothing is stored for them.
        let store = context.filter(|_| caller.is_some()).and_then(|c| c.secret.map(|k| (c.db.clone(), k)));
        let set = |key: &str| body.get(key).is_some_and(|v| !v.is_null() && *v != json!(false) && *v != json!(""));
        let usable = store.is_some() && adapter.is_some() && !connection.is_empty() && !model.is_empty() && !set("_compact");
        let capture = usable && session.is_some() && !set("previous_response_id") && !set("previous_interaction_id")
            && !set("conversation") && body["n"].as_u64().unwrap_or(1) <= 1;
        let allow_history = shared || !context.is_some_and(|c| c.account_changed);
        let native = body["input"].is_array();
        Self {
            store, adapter, protocol, provider: provider.into(), model: model.into(), connection,
            source: source.into(), target: target.into(), owner,
            preserve_details: provider == "openrouter",
            text_only,
            // Claude Code replays its own thinking. Remember who issued it, not the text.
            store_blocks: !(provider == "claude" && client_tool == Some("claude")),
            native, capture, allow_history,
            track_issuer: usable && adapter == Some(Adapter::Responses),
            replay: capture && allow_history,
            translated: adapter == Some(Adapter::Responses) && !native && matches!(source, "claude" | "openai"),
            prefix: None,
            restored: HashMap::new(),
        }
    }

    async fn load(&self, records: &mut Records) {
        let keys = std::mem::take(&mut records.missing);
        let mut found = HashMap::new();
        if let Some((db, secret)) = &self.store {
            match tokio::time::timeout(DB_TIMEOUT, crate::db::read_replay(db, secret, &keys)).await {
                Ok(Ok(rows)) => found = rows,
                Ok(Err(error)) => tracing::warn!("reasoning replay unavailable: {error}"),
                Err(_) => tracing::warn!("reasoning replay lookup timed out"),
            }
        }
        for key in keys {
            let value = found.remove(&key);
            records.known.entry(key).or_insert(value);
        }
    }

    async fn resolve<T>(&self, mut pass: impl FnMut(&mut Records) -> T) -> T {
        let mut records = Records::default();
        for _ in 0..MAX_PASSES {
            let out = pass(&mut records);
            if self.store.is_none() || records.missing.is_empty() { return out; }
            self.load(&mut records).await;
        }
        pass(&mut records)
    }

    async fn write(&self, changes: Vec<Change>) {
        let Some((db, secret)) = self.store.as_ref().filter(|_| !changes.is_empty()) else { return };
        match tokio::time::timeout(DB_TIMEOUT, crate::db::write_replay(db, secret, &changes)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::warn!("reasoning replay not saved: {error}"),
            Err(_) => tracing::warn!("reasoning replay save timed out"),
        }
    }

    fn seed(&self, body: &Value) -> String {
        digest(json!([self.owner, body["system"], body["systemInstruction"], body["instructions"], body["tools"],
            body["tool_choice"], body["response_format"], body["text"]["format"]]))
    }

    // ---- request side ----

    /// Remove blocks the target cannot accept before a translator can turn them into visible text.
    pub async fn isolate(&self, body: &mut Value) {
        let Some(messages) = body["messages"].as_array() else { return };
        let out = self.resolve(|records| {
            messages.iter().filter_map(|m| self.isolate_message(records, m)).collect::<Vec<_>>()
        }).await;
        body["messages"] = Value::Array(out);
    }

    fn isolate_message(&self, records: &mut Records, original: &Value) -> Option<Value> {
        let mut msg = clean_chat_message(original);
        if msg["role"] != "assistant" { return Some(msg); }
        let details = &original["reasoning_details"];
        if self.preserve_details && self.source == "openai" && self.target == "openai" && self.allow_history
            && details.as_array().is_some_and(|d| d.len() <= MAX_ITEMS && d.iter().any(signed_detail))
            && let Some((signatures, _)) = self.chat_payload(&json!({"reasoning_details":details}))
            && signatures.iter().all(|s| records.issued(s, &self.owner) != Some(false))
        {
            msg["reasoning_details"] = details.clone();
        }
        let parts = match &msg["content"] {
            Value::Array(a) => a.clone(),
            Value::Object(_) => vec![msg["content"].clone()],
            _ => return Some(msg),
        };
        let mut kept: Vec<Value> = parts.iter().filter_map(|part| self.isolate_part(records, part)).collect();
        // Anthropic rejects a turn that keeps only some of its thinking blocks.
        if self.target == "claude" && parts.iter().filter(|p| is_thinking(p)).count() != kept.iter().filter(|p| is_thinking(p)).count() {
            kept.retain(|p| !is_thinking(p));
        }
        if kept.is_empty() && !parts.is_empty() && msg["tool_calls"].as_array().is_none_or(Vec::is_empty) { return None; }
        msg["content"] = Value::Array(kept);
        Some(msg)
    }

    fn isolate_part(&self, records: &mut Records, part: &Value) -> Option<Value> {
        if !is_thought_type(part) { return Some(part.clone()); }
        if part["type"] == "reasoning" || self.adapter == Some(Adapter::Responses) { return None; }
        let mut part = part.clone();
        part.as_object_mut()?.remove(ISSUED);
        let Some(value) = claude_value(&part) else {
            return (part["type"] == "thinking" && part["encrypted_content"].is_null() && part["thoughtSignature"].is_null()).then_some(part);
        };
        if self.target != "claude" || self.source != "claude" || !self.allow_history || self.text_only
            || signature(&json!(value)).is_none() || value.starts_with(CODEX_PREFIX) { return None; }
        match records.issued(value, &self.owner) {
            Some(false) => None,
            Some(true) => { part[ISSUED] = json!(true); Some(part) }
            None => Some(part),
        }
    }

    /// Restore saved reasoning. Runs last, so changed history cannot match an old turn.
    pub async fn prepare(&mut self, body: &mut Value) {
        match self.adapter {
            Some(Adapter::Responses) if body["input"].is_array() => {
                let (input, prefix) = self.resolve(|records| self.responses_input(records, body)).await;
                body["input"] = Value::Array(input);
                self.prefix = prefix;
            }
            Some(Adapter::Claude) if self.capture && body["messages"].is_array() => {
                let (messages, prefix, restored) = self.resolve(|records| self.claude_turns(records, body)).await;
                body["messages"] = Value::Array(messages);
                (self.prefix, self.restored) = (prefix, restored);
            }
            Some(Adapter::Chat) if self.capture && body["messages"].is_array() => {
                let (messages, prefix) = self.resolve(|records| self.chat_turns(records, body)).await;
                body["messages"] = Value::Array(messages);
                self.prefix = prefix;
            }
            Some(Adapter::Gemini) => {
                let target = if body["request"].is_object() { &mut body["request"] } else { &mut *body };
                if target["contents"].is_array() {
                    let (mut contents, prefix) = self.resolve(|records| self.gemini_turns(records, target)).await;
                    self.prefix = prefix;
                    if self.imported_fallback() { complete_imported_tools(&mut contents); }
                    target["contents"] = Value::Array(contents);
                }
            }
            _ => {}
        }
        if self.target == "claude" { self.add_default_thinking(body); }
    }

    /// Gemini 3 and later reject a tool call without a signature, even for history made elsewhere.
    fn imported_fallback(&self) -> bool {
        if !matches!(self.provider.as_str(), "gemini" | "gemini-cli" | "vertex" | "antigravity") { return false; }
        if self.provider == "antigravity" && self.model == "gemini-pro-agent" { return true; }
        let model = self.model.to_ascii_lowercase();
        let leaf = model.rsplit('/').next().unwrap_or(&model);
        ["gemini-3", "gemini-4", "gemini-helium"].iter().any(|p| {
            leaf.strip_prefix(p).is_some_and(|rest| rest.is_empty() || rest.starts_with(['-', '.', '(']))
        })
    }

    fn add_default_thinking(&self, body: &mut Value) {
        if self.protocol != Protocol::Anthropic && !self.text_only && !self.provider.starts_with("anthropic-compatible") { return; }
        let kind = body["thinking"]["type"].as_str();
        if kind != Some("enabled") && !(self.text_only && kind == Some("adaptive")) { return; }
        let Some(messages) = body["messages"].as_array_mut() else { return };
        if messages.last().is_none_or(|m| m["role"] != "user") { return; }
        for msg in messages.iter_mut().filter(|m| m["role"] == "assistant") {
            let Some(content) = msg["content"].as_array_mut() else { continue };
            if content.iter().any(is_thinking) || !content.iter().any(|b| b["type"] == "tool_use") { continue; }
            let mut block = json!({"type":"thinking","thinking":"."});
            if !self.text_only { block["signature"] = json!(defaults::DEFAULT_CLAUDE_SIGNATURE); }
            content.insert(0, block);
        }
    }

    fn claude_id(&self, prefix: &str, content: &[Value]) -> Option<String> {
        let ids: Vec<&str> = content.iter().filter(|b| b["type"] == "tool_use")
            .map(|b| b["id"].as_str().filter(|s| !s.is_empty())).collect::<Option<_>>()?;
        (ids.iter().collect::<HashSet<_>>().len() == ids.len()).then(|| digest(json!([self.owner, prefix, ids])))
    }

    fn claude_turns(&self, records: &mut Records, body: &Value) -> (Vec<Value>, Option<String>, Restored) {
        let mut prefix = Some(self.seed(body));
        let mut restored = HashMap::new();
        let active = self.replay && body["thinking"]["type"] != "disabled"
            && (!self.text_only || body["tools"].as_array().is_some_and(|t| !t.is_empty()));
        let messages = body["messages"].as_array().into_iter().flatten().enumerate().map(|(at, msg)| {
            prefix = prefix.as_deref().and_then(|p| advance(p, &msg["role"], &msg["content"]));
            let Some(prefix) = prefix.as_deref().filter(|_| active && msg["role"] == "assistant") else { return msg.clone() };
            self.claude_restore(records, msg, prefix).map_or_else(|| msg.clone(), |(msg, id, blocks)| {
                restored.insert(at, (id, blocks));
                msg
            })
        }).collect();
        (messages, prefix, restored)
    }

    fn claude_restore(&self, records: &mut Records, msg: &Value, prefix: &str) -> Option<(Value, String, Vec<Value>)> {
        let parts = text_parts(&msg["content"])?;
        let id = self.claude_id(prefix, &parts)?;
        let record = records.read(CLAUDE_TURN, &id)?;
        let saved: Vec<(usize, Value)> = record["blocks"].as_array()?.iter()
            .map(|e| Some((e["index"].as_u64()? as usize, e["block"].clone()))).collect::<Option<_>>()?;
        if saved.is_empty() || (self.text_only && parts.iter().any(|b| is_thinking(b) && nonblank(&b["thinking"]))) { return None; }
        let supplied: Vec<&str> = parts.iter().filter_map(claude_value).filter(|s| !is_placeholder_signature(s)).collect();
        if supplied.iter().any(|s| !saved.iter().any(|(_, b)| claude_value(b) == Some(s))) { return None; }
        if supplied.len() == saved.len() && saved.iter().all(|(i, b)| parts.get(*i).and_then(claude_value) == claude_value(b)) { return None; }
        let mut content: Vec<Value> = parts.iter().filter(|b| !is_thinking(b)).cloned().collect();
        for (index, block) in &saved {
            if *index > content.len() || (!self.text_only && records.issued(claude_value(block)?, &self.owner) != Some(true)) { return None; }
            content.insert(*index, block.clone());
        }
        let mut msg = msg.clone();
        msg["content"] = Value::Array(content);
        Some((msg, id, saved.into_iter().map(|(_, b)| b).collect()))
    }

    /// Resend once without the blocks we restored, and only when the provider rejected one of them.
    pub async fn claude_recovery(&self, error: &str, body: &Value) -> Option<Value> {
        if self.provider != "claude" || self.restored.is_empty() || !is_thinking_rejection(error) { return None; }
        let rejected = error.split("messages.").skip(1).find_map(|s| {
            let (index, rest) = s.split_once('.')?;
            rest.starts_with("content").then(|| index.parse::<usize>().ok()).flatten()
        });
        let mut body = body.clone();
        let mut changes = Vec::new();
        for (at, msg) in body["messages"].as_array_mut()?.iter_mut().enumerate() {
            if rejected.is_some_and(|r| r != at) { continue; }
            let (Some((id, blocks)), Some(content)) = (self.restored.get(&at), msg["content"].as_array_mut()) else { continue };
            let before = content.len();
            content.retain(|b| claude_value(b).is_none_or(|v| !blocks.iter().any(|s| claude_value(s) == Some(v))));
            if content.len() != before { changes.push((record_key(CLAUDE_TURN, id), None)); }
        }
        if changes.is_empty() { return None; }
        self.write(changes).await;
        self.add_default_thinking(&mut body);
        Some(body)
    }

    fn can_keep(&self, records: &mut Records, value: &str, item_id: &Value) -> bool {
        if !self.allow_history || (!self.native && !self.replay) { return false; }
        let codex = self.protocol == Protocol::Codex;
        let limit = if self.native && codex { MAX_NATIVE } else { MAX_FRAME };
        if value.len() > limit || is_placeholder_signature(value) { return false; }
        if codex && self.capture && records.read(REJECTED, &self.rejected_id(value)).is_some() { return false; }
        if let Some(known) = records.issued(value, &self.owner) { return known; }
        if !self.native { return false; }
        let grok_item = item_id.as_str().is_some_and(is_grok_item);
        if codex { !grok_item && native_envelope(value) }
        else { !value.starts_with(CODEX_PREFIX) && (!grok_item || self.protocol == Protocol::Grok) }
    }

    /// A rejection on one account does not invalidate another account's history.
    fn rejected_id(&self, value: &str) -> String {
        digest(json!([self.owner, self.connection, digest(json!(value))]))
    }

    fn replay_item(&self, item: &Value) -> Value {
        if self.protocol != Protocol::Codex { return item.clone(); }
        json!({"type":item["type"],"encrypted_content":item["encrypted_content"],"summary":item["summary"].as_array().cloned().unwrap_or_default()})
    }

    fn responses_input(&self, records: &mut Records, body: &Value) -> (Vec<Value>, Option<String>) {
        let codex = self.protocol == Protocol::Codex;
        let input = body["input"].as_array().map(Vec::as_slice).unwrap_or_default();
        let outputs: HashSet<&str> = input.iter().filter(|i| is_output(i)).filter_map(|i| i["call_id"].as_str()).collect();
        let mut present: HashSet<String> = input.iter().filter_map(opaque).map(str::to_owned).collect();
        let mut prefix = (self.translated && self.capture).then(|| self.seed(body));
        let mut result: Vec<Value> = Vec::with_capacity(input.len());
        let mut has_reasoning = false;
        for item in input {
            if item["type"] == "reasoning" {
                let value = opaque(item);
                if let Some(value) = value
                    && self.can_keep(records, value, &item["id"])
                    && (!codex || nonblank(&item["encrypted_content"]))
                    && (!nonblank(&item["signature"]) || !nonblank(&item["encrypted_content"])
                        || self.can_keep(records, item["signature"].as_str().unwrap_or(""), &Value::Null))
                {
                    result.push(self.replay_item(item));
                    has_reasoning = true;
                } else if !codex && value.is_none() && item["reasoning_encrypted_content"].is_null() && thought(item).is_none() {
                    result.push(item.clone());
                } else if let Some(summary) = summary_only(item) {
                    result.push(summary);
                }
                continue;
            }
            if is_thought_type(item) { continue; }
            let mut clean = item.clone();
            if (nonblank(&item["role"]) || signs_calls(item)) && let Some(object) = clean.as_object_mut() {
                for field in PRIVATE_FIELDS { object.remove(field); }
                if !codex && let Some(value) = opaque(item) && self.can_keep(records, value, &Value::Null) {
                    object.insert("thought_signature".into(), json!(value));
                }
                if item["role"] == "assistant" && let Some(content) = object.get_mut("content").and_then(Value::as_array_mut) {
                    let before = content.len();
                    content.retain(|p| !is_thought_type(p));
                    if content.is_empty() && before > 0 { continue; }
                }
            }
            if let Some(before) = prefix.take()
                && let Some(marker) = item_hash(item)
            {
                let at = digest(json!([before, marker]));
                let matched = if is_call(item) { item["call_id"].as_str().is_some_and(|id| outputs.contains(id)) } else { item["role"] == "assistant" };
                if matched && !has_reasoning && self.replay
                    && let Some(saved) = records.read(ANCHOR, &at)
                    && let Some(items) = saved["items"].as_array()
                    && items.iter().all(|r| opaque(r).is_some_and(|v| !present.contains(v) && self.can_keep(records, v, &r["id"])))
                {
                    if !items.is_empty() && result.last().is_some_and(|l| l["type"] == "reasoning" && opaque(l).is_none()) { result.pop(); }
                    for r in items {
                        result.push(self.replay_item(r));
                        present.extend(opaque(r).map(str::to_owned));
                    }
                    if is_call(item) && !codex && let Some(value) = signature(&saved["signature"])
                        && records.issued(value, &self.owner) == Some(true)
                    {
                        clean["thought_signature"] = json!(value);
                    }
                }
                prefix = Some(at);
            }
            has_reasoning = false;
            result.push(clean);
        }
        (result, prefix)
    }

    /// Drop encrypted reasoning the provider refused and remember the refusal for this account.
    pub async fn codex_recovery(&self, body: &Value) -> Option<Value> {
        let input = body["input"].as_array()?;
        let rejected: Vec<&str> = input.iter().filter(|i| i["type"] == "reasoning")
            .filter_map(|i| i["encrypted_content"].as_str()).filter(|s| !s.trim().is_empty()).collect();
        if rejected.is_empty() { return None; }
        if self.capture {
            self.write(rejected.iter().map(|v| (record_key(REJECTED, &self.rejected_id(v)), Some(json!(true)))).collect()).await;
        }
        let input: Vec<Value> = input.iter().filter_map(|i| if i["type"] == "reasoning" { summary_only(i) } else { Some(i.clone()) }).collect();
        let mut body = body.clone();
        body["input"] = Value::Array(input);
        Some(body)
    }

    fn chat_turns(&self, records: &mut Records, body: &Value) -> (Vec<Value>, Option<String>) {
        let mut prefix = Some(self.seed(body));
        let mut signed_ids: HashMap<String, String> = HashMap::new();
        let no_text = self.text_only
            && (body["tools"].as_array().is_none_or(Vec::is_empty) || body["thinking"]["type"] == "disabled");
        let messages = body["messages"].as_array().into_iter().flatten().map(|msg| {
            let Some(before) = prefix.take() else { return msg.clone() };
            let Some(visible) = chat_marker(msg) else { return msg.clone() };
            let at = digest(json!([before, visible]));
            prefix = Some(at.clone());
            let mut out = msg.clone();
            if msg["role"] != "assistant" {
                if msg["role"] == "tool" && let Some(id) = msg["tool_call_id"].as_str().and_then(|id| signed_ids.remove(id)) {
                    out["tool_call_id"] = json!(id);
                }
                return out;
            }
            if self.replay && !no_text && let Some(saved) = records.read(SIGNED_TURN, &at)
                && let Some(restored) = self.apply_chat(msg, &saved)
            {
                for (old, new) in msg["tool_calls"].as_array().into_iter().flatten().zip(restored["tool_calls"].as_array().into_iter().flatten()) {
                    if old["id"] != new["id"] && let (Some(old), Some(new)) = (old["id"].as_str(), new["id"].as_str()) {
                        signed_ids.insert(old.into(), new.into());
                    }
                }
                return restored;
            }
            out
        }).collect();
        (messages, prefix)
    }

    /// Signatures found in a chat turn, plus what is needed to put them back.
    fn chat_payload(&self, msg: &Value) -> Option<(Vec<String>, Value)> {
        let reasoning = &msg["reasoning_content"];
        if self.text_only {
            return nonblank(reasoning).then(|| (vec![], json!({"fields":{"reasoning_content":reasoning},"calls":[],"blocks":[]})));
        }
        let mut fields = Map::new();
        let mut found = Vec::new();
        for (key, _, with_content) in CHAT_FIELDS {
            if let Some(value) = signature(&msg[key]) {
                found.push(value.to_owned());
                fields.insert(key.into(), json!(value));
                if with_content && reasoning.is_string() { fields.insert("reasoning_content".into(), reasoning.clone()); }
            }
        }
        if let Some(details) = msg["reasoning_details"].as_array()
            && !details.is_empty() && (self.preserve_details || details.iter().any(signed_detail))
        {
            if details.len() > MAX_ITEMS || !details.iter().all(Value::is_object) { return None; }
            for part in details.iter().filter(|p| signed_detail(p)) {
                let key = match part["type"].as_str() {
                    Some("reasoning.encrypted") => "data",
                    Some("reasoning.text") | None => "signature",
                    Some(_) => return None,
                };
                found.push(signature(&part[key])?.to_owned());
            }
            fields.insert("reasoning_details".into(), msg["reasoning_details"].clone());
        }
        if let Some(blocks) = msg["thinking_blocks"].as_array().filter(|b| !b.is_empty()) {
            for block in blocks { found.push(claude_value(block).filter(|v| !is_placeholder_signature(v))?.to_owned()); }
            fields.insert("thinking_blocks".into(), msg["thinking_blocks"].clone());
        }
        let calls: Vec<Value> = msg["tool_calls"].as_array().into_iter().flatten().map(|call| {
            let mut metadata = tool_metadata(call);
            if let Some((_, suffix)) = call["id"].as_str().and_then(|id| id.split_once(SIGNED_ID)) && !is_placeholder_signature(suffix) {
                metadata.insert("suffix".into(), json!(suffix));
            }
            found.extend(metadata.values().filter_map(Value::as_str).map(str::to_owned));
            Value::Object(metadata)
        }).collect();
        // Mistral keeps signed thinking as an array inside the content list.
        let blocks: Vec<Value> = msg["content"].as_array().into_iter().flatten().enumerate()
            .filter(|(_, p)| p["type"] == "thinking" && p["thinking"].is_array())
            .filter_map(|(index, p)| signature(&p["signature"]).map(|s| { found.push(s.to_owned()); json!({"index":index,"block":p}) })).collect();
        (!found.is_empty() || fields.contains_key("reasoning_details"))
            .then(|| (found, json!({"fields":fields,"calls":calls,"blocks":blocks})))
    }

    fn apply_chat(&self, msg: &Value, saved: &Value) -> Option<Value> {
        if self.text_only && nonblank(&msg["reasoning_content"]) { return None; }
        let mut out = msg.clone();
        for (key, value) in saved["fields"].as_object()? { out[key] = value.clone(); }
        if self.preserve_details && msg["reasoning_details"].as_array().is_some_and(|d| !d.is_empty()) {
            out["reasoning_details"] = msg["reasoning_details"].clone();
        }
        if let (Some(calls), Some(targets)) = (saved["calls"].as_array(), out["tool_calls"].as_array_mut()) {
            for (call, metadata) in targets.iter_mut().zip(calls) {
                let Some(metadata) = metadata.as_object() else { continue };
                set_tool_metadata(call, metadata);
                if let (Some(id), Some(suffix)) = (call["id"].as_str(), metadata.get("suffix").and_then(Value::as_str)) {
                    call["id"] = json!(format!("{id}{SIGNED_ID}{suffix}"));
                }
            }
        }
        if let Some(blocks) = saved["blocks"].as_array().filter(|b| !b.is_empty()) {
            let mut content = text_parts(&msg["content"])?;
            for entry in blocks {
                let index = entry["index"].as_u64()? as usize;
                if index > content.len() { return None; }
                content.insert(index, entry["block"].clone());
            }
            out["content"] = Value::Array(content);
        }
        Some(out)
    }

    fn gemini_turns(&self, records: &mut Records, target: &Value) -> (Vec<Value>, Option<String>) {
        let mut prefix = self.capture.then(|| self.seed(target));
        let contents = target["contents"].as_array().into_iter().flatten().map(|turn| {
            let model = turn["role"] == "model";
            let mut clean = turn.clone();
            for part in clean["parts"].as_array_mut().into_iter().flatten() {
                let keep = thought(part).is_none_or(|(_, value)| {
                    model && self.allow_history && signature(value).is_some_and(|v| records.issued(v, &self.owner) != Some(false))
                });
                if !keep && let Some(object) = part.as_object_mut() {
                    for field in THOUGHT_FIELDS { object.remove(field); }
                }
            }
            let Some(before) = prefix.take() else { return clean };
            let Some(visible) = gemini_marker(&clean) else { return clean };
            let at = digest(json!([before, visible]));
            prefix = Some(at.clone());
            if model && self.replay && let Some(saved) = records.read(SIGNED_TURN, &at)
                && let Some(restored) = apply_gemini(&clean, &saved["entries"]) { return restored; }
            clean
        }).collect();
        (contents, prefix)
    }

    // ---- response side ----

    pub fn observes(&self) -> bool {
        self.track_issuer || (self.capture && self.prefix.is_some())
    }

    pub fn observer(&self, json: bool) -> Observer {
        Observer { adapter: self.adapter, json, pending: Vec::new(), size: 0, event: String::new(), done: false, turn: Turn::default() }
    }

    /// Save a finished turn. One transaction holds the turn and the issuer of each signature.
    pub async fn remember(&self, turn: Turn) {
        let changes = self.resolve(|records| match self.adapter {
            Some(Adapter::Claude) => self.claude_changes(records, &turn.items),
            Some(Adapter::Responses) => self.responses_changes(records, &turn.items),
            Some(_) => self.signed_changes(records, &turn.message),
            None => None,
        }).await;
        self.write(changes.unwrap_or_default()).await;
    }

    fn claude_changes(&self, records: &mut Records, content: &[Value]) -> Option<Vec<Change>> {
        if content.len() > MAX_ITEMS { return None; }
        let values: Vec<String> = content.iter().filter_map(claude_value).filter(|s| !is_placeholder_signature(s)).map(str::to_owned).collect();
        let mut changes = if self.text_only { vec![] } else { records.issuer_changes(&values, &self.owner)? };
        let blocks = if self.store_blocks { self.claude_blocks(content) } else { None };
        let id = advance(self.prefix.as_deref()?, &json!("assistant"), &json!(content)).and_then(|p| self.claude_id(&p, content));
        if let Some(id) = id {
            match blocks {
                Some(blocks) => changes.push((record_key(CLAUDE_TURN, &id), Some(json!({"blocks":blocks})))),
                None if records.read(CLAUDE_TURN, &id).is_some() => changes.push((record_key(CLAUDE_TURN, &id), None)),
                None => {}
            }
        }
        Some(changes)
    }

    /// Positions of all signed blocks, or nothing: a partial set would be rejected.
    fn claude_blocks(&self, content: &[Value]) -> Option<Vec<Value>> {
        let mut blocks = Vec::new();
        let (mut skipped, mut last) = (0, 0);
        for (index, part) in content.iter().enumerate().filter(|(_, p)| is_thinking(p)) {
            let block = if self.text_only {
                if part["type"] != "thinking" || !nonblank(&part["thinking"]) { skipped += 1; continue; }
                json!({"type":"thinking","thinking":part["thinking"]})
            } else {
                let value = claude_value(part).filter(|v| signature(&json!(v)).is_some())?;
                if part["type"] == "thinking" { json!({"type":"thinking","thinking":part["thinking"].as_str().unwrap_or(""),"signature":value}) }
                else { json!({"type":"redacted_thinking","data":value}) }
            };
            last = index - skipped;
            blocks.push(json!({"index":last,"block":block}));
        }
        (!blocks.is_empty() && last + 1 != content.len() - skipped && json!(blocks).to_string().len() <= MAX_FRAME).then_some(blocks)
    }

    fn responses_changes(&self, records: &mut Records, items: &[Value]) -> Option<Vec<Change>> {
        let mut prefix = self.prefix.clone();
        let (mut changes, mut pending, mut seen) = (Vec::new(), Vec::new(), HashSet::new());
        for item in items {
            let value = opaque(item);
            if let Some(value) = value {
                signature(&json!(value))?;
                if !seen.insert(value) || records.issued(value, &self.owner) == Some(false) { return None; }
                changes.push((record_key(ISSUER, &digest(json!(value))), Some(json!({"owner":self.owner}))));
                if item["type"] == "reasoning" { pending.push(item.clone()); }
            }
            if !is_call(item) && item["role"] != "assistant" { continue; }
            let Some(before) = prefix.take() else { continue };
            let at = digest(json!([before, item_hash(item)?]));
            let signed = value.filter(|_| is_call(item));
            if !pending.is_empty() || signed.is_some() {
                changes.push((record_key(ANCHOR, &at), Some(json!({"items":std::mem::take(&mut pending),"signature":signed}))));
            } else if self.protocol != Protocol::Codex && records.read(ANCHOR, &at).is_some() {
                changes.push((record_key(ANCHOR, &at), None));
            }
            prefix = Some(at);
        }
        Some(changes)
    }

    fn signed_changes(&self, records: &mut Records, msg: &Value) -> Option<Vec<Change>> {
        let gemini = self.adapter == Some(Adapter::Gemini);
        let visible = if gemini { gemini_marker(msg)? } else { chat_marker(msg)? };
        let id = digest(json!([self.prefix.as_deref()?, visible]));
        let Some((values, payload)) = (if gemini { gemini_payload(msg) } else { self.chat_payload(msg) }) else {
            return records.read(SIGNED_TURN, &id).map(|_| vec![(record_key(SIGNED_TURN, &id), None)]);
        };
        if values.len() > MAX_ITEMS || payload.to_string().len() > MAX_FRAME { return None; }
        let mut changes = records.issuer_changes(&values, &self.owner)?;
        changes.push((record_key(SIGNED_TURN, &id), Some(payload)));
        Some(changes)
    }
}

// ---- helpers per wire format ----

fn header<'a>(headers: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim()).filter(|v| !v.is_empty() && v.len() <= 256)
}

/// Only an explicit conversation qualifies. A cache key or request id can be shared between chats.
fn conversation_id(headers: &HashMap<String, String>, body: &Value) -> Option<String> {
    let metadata = body["metadata"]["user_id"].as_str().unwrap_or("");
    let short = |v: &Value| v.as_str().map(str::trim).filter(|s| !s.is_empty() && s.len() <= 256).map(str::to_owned);
    let claude = metadata.rsplit_once("_session_").map(|(_, s)| s)
        .filter(|s| !s.is_empty() && s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f' | b'-'))).map(str::to_owned)
        .or_else(|| serde_json::from_str::<Value>(metadata).ok().and_then(|v| short(&v["session_id"])))
        .or_else(|| header(headers, "x-claude-code-session-id").map(str::to_owned));
    if let Some(id) = claude { return Some(format!("claude:{id}")); }
    if let Some(id) = short(&body["request"]["sessionId"]) { return Some(format!("antigravity:{id}")); }
    ["x-session-id", "session-id", "session_id", "x-amp-thread-id"].iter().find_map(|k| header(headers, k)).map(str::to_owned)
        .or_else(|| short(&body["session_id"])).or_else(|| short(&body["conversation_id"]))
}

/// Ignore cache breakpoints, but bind the exact visible content, tools and results.
fn advance(prefix: &str, role: &Value, content: &Value) -> Option<String> {
    let parts = text_parts(content)?;
    if !parts.iter().all(Value::is_object) { return None; }
    let visible: Vec<Value> = parts.into_iter().filter(|b| !is_thinking(b)).map(|mut b| match b["type"].as_str() {
        Some("tool_use") => json!(["tool_use", b["id"], b["name"], b["input"]]),
        Some("text") => json!(["text", b["text"]]),
        _ => { if let Some(o) = b.as_object_mut() { o.remove("cache_control"); } b }
    }).collect();
    Some(digest(json!([prefix, role, visible])))
}

fn is_thinking_rejection(error: &str) -> bool {
    let text: String = error.to_ascii_lowercase().chars().filter(|c| !matches!(c, '`' | '\'' | '"' | '\\')).collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    text.contains("invalid signature in thinking block")
        || text.contains("thinking or redacted_thinking blocks in the latest assistant message cannot be modified")
}

fn is_call(item: &Value) -> bool {
    matches!(item["type"].as_str(), Some("function_call" | "custom_tool_call"))
}
fn is_output(item: &Value) -> bool {
    matches!(item["type"].as_str(), Some("function_call_output" | "custom_tool_call_output"))
}
fn signs_calls(item: &Value) -> bool {
    is_call(item) || item["type"] == "mcp_approval_request"
}

fn opaque(item: &Value) -> Option<&str> {
    let value = if item["type"] == "reasoning" {
        item["encrypted_content"].as_str().filter(|s| !s.is_empty()).or_else(|| item["signature"].as_str())
    } else if signs_calls(item) { item["thought_signature"].as_str() } else { None };
    value.filter(|s| !s.is_empty())
}

fn summary_only(item: &Value) -> Option<Value> {
    item["summary"].as_array().filter(|s| !s.is_empty()).map(|s| json!({"type":"reasoning","summary":s}))
}

/// Hash only the fields that survive a client round trip.
fn item_hash(item: &Value) -> Option<String> {
    if is_call(item) && nonblank(&item["call_id"]) {
        let args = if item["arguments"].is_null() { &item["input"] } else { &item["arguments"] };
        return Some(digest(json!([item["type"], item["call_id"], item["name"], arguments(args)])));
    }
    if is_output(item) { return Some(digest(json!([item["type"], item["call_id"], item["output"]]))); }
    if item["role"] != "user" && item["role"] != "assistant" { return item.is_object().then(|| digest(item.clone())); }
    match &item["content"] {
        Value::String(s) if !s.is_empty() => Some(digest(json!([item["role"], s]))),
        Value::Array(parts) if !parts.is_empty() => {
            let mut parts: Vec<Value> = parts.iter().map(|p| if p["text"].is_string() { p["text"].clone() } else { p.clone() }).collect();
            let content = if parts.len() == 1 { parts.remove(0) } else { Value::Array(parts) };
            Some(digest(json!([item["role"], content])))
        }
        _ => None,
    }
}

fn arguments(args: &Value) -> Value {
    match args {
        Value::String(s) => serde_json::from_str(s).unwrap_or_else(|_| args.clone()),
        Value::Null => json!({}),
        _ => args.clone(),
    }
}

/// xAI item ids: `tco_*`, or `rs_` followed by a UUID.
fn is_grok_item(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    id.starts_with("tco_") || id.strip_prefix("rs_").is_some_and(|rest| {
        rest.split('-').map(str::len).eq([8, 4, 4, 4, 12]) && rest.bytes().all(|c| c == b'-' || c.is_ascii_hexdigit())
    })
}

/// Cold native history has no record yet. This checks the transport shape only, not who made it.
fn native_envelope(value: &str) -> bool {
    let body = value.trim_end_matches('=');
    let padding = value.len() - body.len();
    if !value.starts_with(CODEX_PREFIX) || padding > 2 || !body.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        || body.len() % 4 == 1 || (padding > 0 && !value.len().is_multiple_of(4)) { return false; }
    // Version, timestamp, IV and MAC surround whole cipher blocks.
    (body.len() * 3 / 4).checked_sub(1 + 8 + 16 + 32).is_some_and(|size| size > 0 && size % 16 == 0)
}

fn signed_detail(part: &Value) -> bool {
    part["type"] == "reasoning.encrypted" || !part["signature"].is_null()
}

fn tool_metadata(call: &Value) -> Map<String, Value> {
    [("extra_content", &call["extra_content"]["google"]), ("provider_specific_fields", &call["provider_specific_fields"]), ("function", &call["function"])]
        .into_iter().filter_map(|(key, at)| signature(&at["thought_signature"]).map(|s| (key.to_owned(), json!(s)))).collect()
}

fn set_tool_metadata(call: &mut Value, fields: &Map<String, Value>) {
    for (key, value) in fields {
        match key.as_str() {
            "extra_content" => call["extra_content"]["google"]["thought_signature"] = value.clone(),
            "provider_specific_fields" | "function" => call[key.as_str()]["thought_signature"] = value.clone(),
            _ => {}
        }
    }
}

/// Never carry an opaque chat extension through a lossy translation or into another backend.
fn clean_chat_message(msg: &Value) -> Value {
    let mut msg = msg.clone();
    let Some(object) = msg.as_object_mut() else { return msg };
    for field in PRIVATE_FIELDS { object.remove(field); }
    object.remove("thinking_blocks");
    if let Some(reasoning) = object.get_mut("reasoning").and_then(Value::as_object_mut) {
        for field in PRIVATE_FIELDS { reasoning.remove(field); }
    }
    if object.get("reasoning_details").and_then(Value::as_array).is_some_and(|d| d.iter().any(signed_detail)) { object.remove("reasoning_details"); }
    for call in object.get_mut("tool_calls").and_then(Value::as_array_mut).into_iter().flatten() {
        if let Some(id) = call["id"].as_str().and_then(|id| id.split_once(SIGNED_ID)).map(|(id, _)| id.to_owned()) { call["id"] = json!(id); }
        let Some(call) = call.as_object_mut() else { continue };
        for key in ["function", "provider_specific_fields"] {
            if let Some(at) = call.get_mut(key).and_then(Value::as_object_mut) && at.remove("thought_signature").is_some() && at.is_empty() { call.remove(key); }
        }
        if let Some(extra) = call.get_mut("extra_content").and_then(Value::as_object_mut)
            && let Some(google) = extra.get_mut("google").and_then(Value::as_object_mut)
            && google.remove("thought_signature").is_some() && google.is_empty()
        {
            extra.remove("google");
            if extra.is_empty() { call.remove("extra_content"); }
        }
    }
    if let Some(id) = object.get("tool_call_id").and_then(Value::as_str).and_then(|id| id.split_once(SIGNED_ID)).map(|(id, _)| id.to_owned()) {
        object.insert("tool_call_id".into(), json!(id));
    }
    msg
}

/// The visible part of a chat turn, with the whole ordered call group.
fn chat_marker(msg: &Value) -> Option<Value> {
    if !msg.is_object() { return None; }
    if msg["role"] != "assistant" { return Some(json!([msg["role"], msg["tool_call_id"], msg["name"], msg["content"]])); }
    let calls = match &msg["tool_calls"] {
        Value::Null => &[][..],
        Value::Array(a) if a.len() <= MAX_ITEMS => a.as_slice(),
        _ => return None,
    };
    let mut ids = HashSet::new();
    let calls: Vec<Value> = calls.iter().map(|c| {
        let id = c["id"].as_str().filter(|s| !s.is_empty())?;
        let id = id.split_once(SIGNED_ID).map_or(id, |(id, _)| id);
        (nonblank(&c["function"]["name"]) && ids.insert(id)).then(|| json!([id, c["function"]["name"], arguments(&c["function"]["arguments"])]))
    }).collect::<Option<_>>()?;
    let text = match &msg["content"] {
        Value::Array(parts) => {
            if parts.iter().any(|p| p["type"] != "text" && !is_thinking(p)) { return None; }
            parts.iter().filter(|p| p["type"] == "text").filter_map(|p| p["text"].as_str()).collect()
        }
        other => other.as_str().unwrap_or("").to_owned(),
    };
    (!text.is_empty() || !calls.is_empty()).then(|| json!(["assistant", text, calls]))
}

fn gemini_marker(turn: &Value) -> Option<Value> {
    let parts = turn["parts"].as_array()?;
    if !parts.iter().all(Value::is_object) { return None; }
    if turn["role"] != "model" { return Some(json!([turn["role"], parts])); }
    if parts.iter().any(|p| ["inlineData", "inline_data", "fileData", "functionResponse"].iter().any(|k| p.get(*k).is_some())
        || (p.get("functionCall").is_some() && !nonblank(&p["functionCall"]["name"]))) { return None; }
    let calls: Vec<Value> = parts.iter().filter_map(|p| p.get("functionCall")).map(|c| json!([c["name"], arguments(&c["args"])])).collect();
    let text: String = parts.iter().filter(|p| p["thought"] != true).filter_map(|p| p["text"].as_str()).collect();
    (!text.is_empty() || !calls.is_empty()).then(|| json!(["model", text, calls]))
}

/// Keep part boundaries without saving visible text or tool arguments.
fn gemini_payload(turn: &Value) -> Option<(Vec<String>, Value)> {
    let (mut entries, mut found, mut ordinal) = (Vec::new(), Vec::new(), 0);
    for part in turn["parts"].as_array()? {
        let mut entry = json!({});
        let signed = thought(part);
        if let Some((key, value)) = signed {
            found.push(signature(value)?.to_owned());
            entry[key] = value.clone();
        }
        if let Some(call) = part.get("functionCall") {
            entry["ordinal"] = json!(ordinal);
            entry["id"] = call["id"].clone();
            ordinal += 1;
        } else if part["thought"] == true {
            if signed.is_none() { continue; }
            entry["thought"] = json!(true);
            entry["text"] = part["text"].clone();
        } else if let Some(text) = part["text"].as_str() {
            entry["length"] = json!(text.chars().count());
        } else if signed.is_none() || part.as_object()?.len() != 1 { return None; }
        entries.push(entry);
    }
    (!found.is_empty()).then(|| (found, json!({"entries":entries})))
}

fn apply_gemini(turn: &Value, entries: &Value) -> Option<Value> {
    let parts = turn["parts"].as_array()?;
    if parts.iter().any(|p| thought(p).is_some() || p["thought"] == true) { return None; }
    let calls: Vec<&Value> = parts.iter().filter(|p| p.get("functionCall").is_some()).collect();
    let text: Vec<char> = parts.iter().filter_map(|p| p["text"].as_str()).flat_map(str::chars).collect();
    let (mut out, mut cursor) = (Vec::new(), 0);
    for entry in entries.as_array()? {
        let mut part = json!({});
        if let Some(ordinal) = entry["ordinal"].as_u64() {
            part = (*calls.get(ordinal as usize)?).clone();
            let (saved, sent) = (&entry["id"], &part["functionCall"]["id"]);
            if nonblank(saved) && nonblank(sent) && saved != sent { return None; }
        } else if let Some(length) = entry["length"].as_u64() {
            let end = cursor + length as usize;
            part["text"] = json!(text.get(cursor..end)?.iter().collect::<String>());
            cursor = end;
        } else if entry["thought"] == true {
            part["thought"] = json!(true);
            part["text"] = json!(entry["text"].as_str().unwrap_or(""));
        }
        if let Some((key, value)) = thought(entry) { part[key] = value.clone(); }
        out.push(part);
    }
    if cursor != text.len() { return None; }
    let mut turn = turn.clone();
    turn["parts"] = Value::Array(out);
    Some(turn)
}

/// Google's documented marker for tool history made elsewhere. Only the first call of an answered
/// group carries it, and only after real signatures were restored. It is never stored.
fn complete_imported_tools(contents: &mut [Value]) {
    for at in 1..contents.len() {
        let (before, rest) = contents.split_at_mut(at);
        let (turn, next) = (&mut before[at - 1], &rest[0]);
        if turn["role"] != "model" || next["role"] != "user" { continue; }
        let reply = next["parts"].as_array().into_iter().flatten().find_map(|p| p.get("functionResponse"));
        let Some(first) = turn["parts"].as_array_mut().into_iter().flatten().find(|p| p.get("functionCall").is_some()) else { continue };
        let Some(reply) = reply.filter(|_| thought(first).is_none()) else { continue };
        let call = &first["functionCall"];
        if !nonblank(&call["name"]) || reply["name"] != call["name"]
            || (nonblank(&reply["id"]) && nonblank(&call["id"]) && reply["id"] != call["id"]) { continue; }
        first["thoughtSignature"] = json!(IMPORTED_HISTORY);
    }
}

// ---- response observer ----

/// A finished turn: content blocks or output items, or one merged chat/Gemini message.
#[derive(Default, Debug)]
pub struct Turn {
    items: Vec<Value>,
    message: Value,
    stop: Option<String>,
}

/// Reads a copy of the provider stream. Anything malformed, oversized or unfinished is discarded.
pub struct Observer {
    adapter: Option<Adapter>,
    json: bool,
    pending: Vec<u8>,
    size: usize,
    event: String,
    done: bool,
    turn: Turn,
}

impl Observer {
    /// Returns the turn once its terminal event arrives.
    pub fn push(&mut self, chunk: &[u8]) -> Option<Turn> {
        if self.done { return None; }
        self.size += chunk.len();
        self.pending.extend_from_slice(chunk);
        if self.json {
            if self.pending.len() > MAX_FRAME { self.stop(); }
            return None;
        }
        while let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            if let Some(turn) = self.line(&line) { return Some(turn); }
            if self.done { return None; }
        }
        if self.pending.len() > MAX_FRAME || self.size > MAX_STREAM { self.stop(); }
        None
    }

    pub fn finish(&mut self) -> Option<Turn> {
        if self.done { return None; }
        let rest = std::mem::take(&mut self.pending);
        if self.json { return serde_json::from_slice(&rest).ok().and_then(|v| self.accept(&v)); }
        self.line(&rest)
    }

    fn stop(&mut self) {
        self.done = true;
        self.pending = Vec::new();
        self.turn = Turn::default();
    }

    fn line(&mut self, line: &[u8]) -> Option<Turn> {
        let Ok(line) = std::str::from_utf8(line) else { self.stop(); return None };
        let line = line.trim();
        if let Some(event) = line.strip_prefix("event:") { self.event = event.trim().to_owned(); return None; }
        let data = line.strip_prefix("data:")?.trim();
        if data.is_empty() { return None; }
        let Ok(value) = serde_json::from_str::<Value>(data) else { self.stop(); return None };
        let turn = self.accept(&value);
        self.event.clear();
        turn
    }

    fn accept(&mut self, event: &Value) -> Option<Turn> {
        let kind = event["type"].as_str().filter(|_| !self.json).unwrap_or(&self.event).to_owned();
        let failed = !event["error"].is_null() || kind == "error";
        match if failed { None } else { self.collect(event, &kind) } {
            Some(false) => None,
            Some(true) => {
                let turn = std::mem::take(&mut self.turn);
                self.stop();
                Some(turn)
            }
            None => { self.stop(); None }
        }
    }

    /// None discards the turn, Some(true) completes it.
    fn collect(&mut self, event: &Value, kind: &str) -> Option<bool> {
        match self.adapter? {
            Adapter::Claude => self.collect_claude(event, kind),
            Adapter::Responses => self.collect_responses(event, kind),
            Adapter::Gemini => self.collect_gemini(event),
            Adapter::Chat => self.collect_chat(event),
        }
    }

    fn slot(items: &mut Vec<Value>, index: usize) -> Option<&mut Value> {
        if index >= MAX_ITEMS { return None; }
        if items.len() <= index { items.resize(index + 1, Value::Null); }
        items.get_mut(index)
    }

    fn collect_claude(&mut self, event: &Value, kind: &str) -> Option<bool> {
        let finished = |stop: Option<&str>| matches!(stop, None | Some("end_turn" | "tool_use" | "stop_sequence"));
        if self.json {
            self.turn.items = event["content"].as_array()?.clone();
            return finished(event["stop_reason"].as_str()).then_some(true);
        }
        match kind {
            "content_block_start" => *Self::slot(&mut self.turn.items, event["index"].as_u64()? as usize)? = event["content_block"].clone(),
            "content_block_delta" => {
                let delta = &event["delta"];
                let block = self.turn.items.get_mut(event["index"].as_u64()? as usize).filter(|b| b.is_object())?;
                let (key, value) = match delta["type"].as_str()? {
                    "text_delta" => ("text", &delta["text"]),
                    "thinking_delta" => ("thinking", &delta["thinking"]),
                    "signature_delta" => ("signature", &delta["signature"]),
                    "input_json_delta" => ("partial", &delta["partial_json"]),
                    _ => return Some(false),
                };
                append(block, key, value.as_str()?);
            }
            "message_delta" => if let Some(stop) = event["delta"]["stop_reason"].as_str() { self.turn.stop = Some(stop.into()); },
            "message_stop" => {
                if !finished(self.turn.stop.as_deref()) { return None; }
                for block in &mut self.turn.items {
                    if let Some(partial) = block.as_object_mut()?.remove("partial") {
                        block["input"] = serde_json::from_str(partial.as_str()?).ok()?;
                    }
                }
                return Some(true);
            }
            _ => {}
        }
        Some(false)
    }

    fn collect_responses(&mut self, event: &Value, kind: &str) -> Option<bool> {
        if matches!(kind, "response.failed" | "response.incomplete") { return None; }
        if kind == "response.output_item.done" && event["item"].is_object() {
            let index = event["output_index"].as_u64().map_or(self.turn.items.len(), |i| i as usize);
            *Self::slot(&mut self.turn.items, index)? = event["item"].clone();
        }
        if !self.json && !matches!(kind, "response.completed" | "response.done") { return Some(false); }
        let result = if self.json { event } else { &event["response"] };
        if !result.is_object() || !result["error"].is_null() || result["status"].as_str().is_some_and(|s| s != "completed") { return None; }
        for (index, item) in result["output"].as_array().into_iter().flatten().enumerate() {
            let slot = Self::slot(&mut self.turn.items, index)?;
            if slot.is_null() || opaque(item).is_some() { *slot = item.clone(); }
        }
        self.turn.items.retain(|i| !i.is_null());
        Some(true)
    }

    fn collect_gemini(&mut self, event: &Value) -> Option<bool> {
        let event = if event["response"].is_object() { &event["response"] } else { event };
        let Some(candidates) = event["candidates"].as_array().filter(|c| !c.is_empty()) else { return Some(false) };
        if candidates.len() != 1 || candidates[0]["index"].as_u64().unwrap_or(0) > 0 { return None; }
        if self.turn.message.is_null() { self.turn.message = json!({"role":"model","parts":[]}); }
        let parts = self.turn.message["parts"].as_array_mut()?;
        for part in candidates[0]["content"]["parts"].as_array().into_iter().flatten() {
            if let Some(text) = part["text"].as_str() && let Some(last) = parts.last_mut()
                && last["text"].is_string() && thought(part).is_none() && thought(last).is_none()
                && last.get("thought") == part.get("thought") && part.get("functionCall").is_none() && last.get("functionCall").is_none()
            {
                append(last, "text", text);
            } else { parts.push(part.clone()); }
            if parts.len() > MAX_ITEMS { return None; }
        }
        match candidates[0]["finishReason"].as_str() {
            Some("STOP") => Some(true),
            Some(_) => None,
            None => Some(self.json),
        }
    }

    fn collect_chat(&mut self, event: &Value) -> Option<bool> {
        let Some(choices) = event["choices"].as_array().filter(|c| !c.is_empty()) else { return Some(false) };
        if choices.len() != 1 || choices[0]["index"].as_u64().unwrap_or(0) > 0 { return None; }
        let choice = &choices[0];
        if self.turn.message.is_null() { self.turn.message = json!({}); }
        let message = &mut self.turn.message;
        if choice["delta"].is_object() { merge_chat(message, &choice["delta"])?; }
        for (key, value) in choice["message"].as_object().into_iter().flatten() { message[key] = value.clone(); }
        message["role"] = json!("assistant");
        let count = |key: &str| message[key].as_array().map_or(0, Vec::len);
        if count("reasoning_details") + count("thinking_blocks") > MAX_ITEMS { return None; }
        match choice["finish_reason"].as_str() {
            Some("stop" | "tool_calls") => Some(true),
            Some(_) => None,
            None => Some(self.json),
        }
    }
}

fn append(target: &mut Value, key: &str, text: &str) {
    match &mut target[key] {
        Value::String(current) => current.push_str(text),
        slot => *slot = json!(text),
    }
}

fn merge_chat(message: &mut Value, delta: &Value) -> Option<()> {
    for (key, replace, _) in CHAT_FIELDS {
        let Some(value) = delta[key].as_str().filter(|s| !s.is_empty()) else { continue };
        if key == "encrypted_content" && message[key].as_str().is_some_and(|current| current != value) { return None; }
        if replace { message[key] = json!(value); } else { append(message, key, value); }
    }
    for key in ["reasoning_content", "content"] {
        if let Some(text) = delta[key].as_str().filter(|s| !s.is_empty()) { append(message, key, text); }
    }
    for key in ["content", "thinking_blocks"] {
        if let Some(parts) = delta[key].as_array() {
            if !message[key].is_array() { message[key] = json!([]); }
            message[key].as_array_mut()?.extend(parts.iter().cloned());
        }
    }
    if let Some(incoming) = delta["reasoning_details"].as_array() {
        if !message["reasoning_details"].is_array() { message["reasoning_details"] = json!([]); }
        let details = message["reasoning_details"].as_array_mut()?;
        for part in incoming {
            let fields = part.as_object()?;
            let same = |d: &Value, key: &str| part[key].is_null() || d[key].is_null() || d[key] == part[key];
            match details.iter().position(|d| !part["index"].is_null() && d["index"] == part["index"] && same(d, "type") && same(d, "id")) {
                Some(at) => for (key, value) in fields.iter().filter(|(_, v)| !v.is_null()) {
                    match value.as_str() {
                        Some(text) if matches!(key.as_str(), "text" | "signature" | "data" | "summary") => append(&mut details[at], key, text),
                        _ => details[at][key] = value.clone(),
                    }
                },
                None if details.len() < MAX_ITEMS => details.push(part.clone()),
                None => return None,
            }
        }
    }
    for part in delta["tool_calls"].as_array().into_iter().flatten() {
        let index = part["index"].as_u64().unwrap_or(0) as usize;
        if !message["tool_calls"].is_array() { message["tool_calls"] = json!([]); }
        let call = Observer::slot(message["tool_calls"].as_array_mut()?, index)?;
        if call.is_null() { *call = json!({"function":{}}); }
        if nonblank(&part["id"]) { call["id"] = part["id"].clone(); }
        for key in ["name", "arguments"] {
            if let Some(text) = part["function"][key].as_str() { append(&mut call["function"], key, text); }
        }
        set_tool_metadata(call, &tool_metadata(part));
    }
    Some(())
}

/// Key for replay entries only, made on first use in the data directory. It never enters the database
/// or a backup. Losing it costs saved reasoning, nothing else.
pub fn secret() -> Option<[u8; 32]> {
    static SECRET: std::sync::OnceLock<Option<[u8; 32]>> = std::sync::OnceLock::new();
    *SECRET.get_or_init(|| {
        let dir = crate::services::process_supervisor::data_dir().join("auth");
        load_secret(&dir).inspect_err(|error| tracing::warn!("reasoning replay is off, no key in {}: {error}", dir.display())).ok()
    })
}

fn load_secret(dir: &std::path::Path) -> std::io::Result<[u8; 32]> {
    use std::io::Write;
    use ring::rand::SecureRandom;
    let path = dir.join("thinking-cache.key");
    if !path.exists() {
        std::fs::create_dir_all(dir)?;
        let mut key = [0u8; 32];
        ring::rand::SystemRandom::new().fill(&mut key).map_err(|_| std::io::Error::other("no random source"))?;
        // Write aside, then link: another process either sees a whole key or none.
        let temporary = dir.join(format!("thinking-cache.{}.tmp", crate::server::uuid_like()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(&temporary)?.write_all(&key)?;
        let linked = std::fs::hard_link(&temporary, &path);
        let _ = std::fs::remove_file(&temporary);
        linked.or_else(|e| if e.kind() == std::io::ErrorKind::AlreadyExists { Ok(()) } else { Err(e) })?;
    }
    std::fs::read(&path)?.try_into().map_err(|_| std::io::Error::other("invalid key file"))
}

/// Hourly sweep. Writes also prune, so this only matters while the gateway is idle.
pub fn start_cleanup(db: PgPool) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(60 * 60));
        loop {
            tick.tick().await;
            if let Err(error) = crate::db::prune_replay(&db).await { tracing::warn!("reasoning replay cleanup failed: {error}"); }
        }
    });
}

#[cfg(test)]
#[path = "replay_tests.rs"]
mod tests;
