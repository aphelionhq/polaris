use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use ring::digest::{SHA256, digest};
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub struct ReplayContext {
    pub db: sqlx::PgPool,
    pub caller: String,
}

impl ReplayContext {
    pub async fn remember_claude(&self, connection: &str, session: &str, model: &str, content: &[Value]) {
        let Some(secret) = crate::crypto::key() else { return };
        let Some((segments, _)) = collect_segments(content) else { return };
        let model = normalize_model(model);
        let scope = [self.caller.as_str(), connection, session, model.as_str()];
        for segment in segments {
            if let Some(tool) = content.iter().find(|b| b["type"] == "tool_use" && b["id"] == segment.tool_use_id) {
                let _ = crate::db::write_replay(&self.db, &secret, &scope, "claude", &tool.to_string(), &json!(segment.blocks)).await;
            }
        }
    }

    pub async fn restore_claude(&self, connection: &str, session: &str, model: &str, body: &mut Value) {
        let Some(secret) = crate::crypto::key() else { return };
        if !matches!(body["thinking"]["type"].as_str(), Some("enabled" | "adaptive")) { return }
        let Some(messages) = body["messages"].as_array_mut() else { return };
        let model = normalize_model(model);
        let scope = [self.caller.as_str(), connection, session, model.as_str()];
        for message in messages.iter_mut().filter(|m| m["role"] == "assistant") {
            let Some(blocks) = message["content"].as_array_mut() else { continue };
            if blocks.iter().any(|b| matches!(b["type"].as_str(), Some("thinking" | "redacted_thinking"))) { continue }
            for i in (0..blocks.len()).rev() {
                if blocks[i]["type"] == "tool_use"
                    && let Some(Value::Array(saved)) = crate::db::read_replay(&self.db, &secret, &scope, "claude", &blocks[i].to_string()).await
                {
                    blocks.splice(i..i, saved);
                }
            }
        }
    }
}

pub const TTL_MS: u64 = 60 * 60 * 1000;
pub const MAX_ENTRIES: usize = 1000;
pub const MAX_ENTRY_CHARS: usize = 2 * 1024 * 1024;
pub const MAX_TOTAL_CHARS: usize = 64 * 1024 * 1024;
pub const SEEN_TTL_MS: u64 = 12 * 60 * 60 * 1000;
pub const MAX_SEEN: usize = 50_000;
const MAX_WARN_PREFIXES: usize = 100;

#[derive(Debug, Clone, PartialEq)]
pub struct StoredSegment {
    pub tool_use_id: String,
    pub blocks: Vec<Value>,
}

#[derive(Debug, Clone)]
struct StoredEntry {
    id: u64,
    key: String,
    size: usize,
    expires_at: u64,
    segments: Vec<StoredSegment>,
}

#[derive(Default)]
struct ThinkingState {
    next_id: u64,
    total_chars: usize,
    order: VecDeque<(u64, String)>, // (entry_id, primary_tool_use_id)
    by_tool_use_id: HashMap<String, StoredEntry>,
    seen: HashMap<String, u64>,
    seen_order: VecDeque<String>,
    warned_prefixes: HashSet<String>,
}

static STATE: LazyLock<Mutex<ThinkingState>> = LazyLock::new(|| Mutex::new(ThinkingState::default()));

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn normalize_model(model: &str) -> String {
    let tail = model.trim().to_ascii_lowercase();
    let tail = tail.rsplit('/').next().unwrap_or(&tail).trim();
    let no_suffix = if tail.ends_with(')')
        && let Some(idx) = tail.rfind('(')
        && !tail[idx + 1..tail.len() - 1].contains(['(', ')'])
    {
        tail[..idx].trim()
    } else if tail.ends_with(']')
        && let Some(idx) = tail.rfind('[')
        && !tail[idx + 1..tail.len() - 1].contains(['[', ']'])
    {
        tail[..idx].trim()
    } else {
        tail
    };
    if no_suffix.len() > 9
        && no_suffix.as_bytes()[no_suffix.len() - 9] == b'-'
        && no_suffix[no_suffix.len() - 8..].bytes().all(|b| b.is_ascii_digit())
    {
        no_suffix[..no_suffix.len() - 9].to_string()
    } else {
        no_suffix.to_string()
    }
}

fn binding_key(provider: &str, model: &str, connection_id: &str) -> Option<String> {
    let p = provider.trim().to_ascii_lowercase();
    let m = normalize_model(model);
    let c = connection_id.trim();
    if p.is_empty() || m.is_empty() || c.is_empty() {
        return None;
    }
    Some(format!("{p}\0{m}\0{c}"))
}

fn seen_key(provider: &str, model: &str, signature: &str) -> Option<String> {
    let p = provider.trim().to_ascii_lowercase();
    let m = normalize_model(model);
    let sig = signature.trim();
    if p.is_empty() || m.is_empty() || sig.is_empty() {
        return None;
    }
    let d = digest(&SHA256, sig.as_bytes());
    let mut hex = String::with_capacity(d.as_ref().len() * 2);
    for b in d.as_ref() {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Some(format!("{p}\0{m}\0{hex}"))
}

fn replayable_block(block: &Value) -> Option<(Value, usize)> {
    let obj = block.as_object()?;
    match obj.get("type").and_then(Value::as_str)? {
        "thinking" => {
            let sig = obj.get("signature").and_then(Value::as_str).filter(|s| !s.is_empty())?;
            let thinking = obj.get("thinking").and_then(Value::as_str).unwrap_or("");
            let size = thinking.len() + sig.len();
            Some((
                json!({ "type": "thinking", "thinking": thinking, "signature": sig }),
                size,
            ))
        }
        "redacted_thinking" => {
            let data = obj.get("data").and_then(Value::as_str).filter(|s| !s.is_empty())?;
            Some((
                json!({ "type": "redacted_thinking", "data": data }),
                data.len(),
            ))
        }
        _ => None,
    }
}

fn collect_segments(content: &[Value]) -> Option<(Vec<StoredSegment>, usize)> {
    let mut pending: Vec<Value> = Vec::new();
    let mut segments: Vec<StoredSegment> = Vec::new();
    let mut total_size = 0usize;

    for block in content {
        let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
        if btype == "thinking" || btype == "redacted_thinking" {
            let (replayable, sz) = replayable_block(block)?;
            total_size = total_size.saturating_add(sz);
            if total_size > MAX_ENTRY_CHARS {
                return None;
            }
            pending.push(replayable);
        } else if btype == "tool_use"
            && let Some(id) = block.get("id").and_then(Value::as_str).filter(|s| !s.is_empty())
        {
            if !pending.is_empty() {
                segments.push(StoredSegment {
                    tool_use_id: id.to_owned(),
                    blocks: std::mem::take(&mut pending),
                });
            }
        }
    }

    if segments.is_empty() || !pending.is_empty() || total_size == 0 || total_size > MAX_ENTRY_CHARS {
        return None;
    }
    Some((segments, total_size))
}

fn prune_entries(st: &mut ThinkingState, now: u64) {
    let expired_keys: Vec<String> = st
        .by_tool_use_id
        .iter()
        .filter(|(_, e)| e.expires_at <= now)
        .map(|(k, _)| k.clone())
        .collect();
    let mut removed_ids = HashSet::new();
    for k in expired_keys {
        if let Some(entry) = st.by_tool_use_id.remove(&k)
            && removed_ids.insert(entry.id)
        {
            st.total_chars = st.total_chars.saturating_sub(entry.size);
        }
    }
    if !removed_ids.is_empty() {
        st.order.retain(|(id, _)| !removed_ids.contains(id));
    }
}

fn remove_entry_by_id(st: &mut ThinkingState, target_id: u64, tool_use_ids: &[String]) {
    let mut decremented = false;
    for tid in tool_use_ids {
        if let Some(existing) = st.by_tool_use_id.get(tid)
            && existing.id == target_id
            && let Some(removed) = st.by_tool_use_id.remove(tid)
            && !decremented
        {
            st.total_chars = st.total_chars.saturating_sub(removed.size);
            decremented = true;
        }
    }
    st.order.retain(|(id, _)| *id != target_id);
}

fn evict_oldest_entry(st: &mut ThinkingState) -> bool {
    while let Some((id, primary)) = st.order.pop_front() {
        if let Some(entry) = st.by_tool_use_id.get(&primary)
            && entry.id == id
        {
            let tids: Vec<String> = entry.segments.iter().map(|s| s.tool_use_id.clone()).collect();
            remove_entry_by_id(st, id, &tids);
            return true;
        }
    }
    false
}

pub fn store_claude_thinking(
    provider: &str,
    model: &str,
    connection_id: &str,
    content: &[Value],
) {
    let Some(key) = binding_key(provider, model, connection_id) else {
        return;
    };
    let Some((segments, size)) = collect_segments(content) else {
        return;
    };
    let now = now_ms();
    let Ok(mut st) = STATE.lock() else {
        return;
    };
    prune_entries(&mut st, now);

    // Clear any prior entries mapped to any of these tool_use_ids
    let mut seen_old_ids = Vec::new();
    for seg in &segments {
        if let Some(old) = st.by_tool_use_id.get(&seg.tool_use_id) {
            let tids: Vec<String> = old.segments.iter().map(|s| s.tool_use_id.clone()).collect();
            seen_old_ids.push((old.id, tids));
        }
    }
    for (old_id, tids) in seen_old_ids {
        remove_entry_by_id(&mut st, old_id, &tids);
    }

    st.next_id = st.next_id.wrapping_add(1);
    let entry_id = st.next_id;
    let entry = StoredEntry {
        id: entry_id,
        key,
        size,
        expires_at: now.saturating_add(TTL_MS),
        segments: segments.clone(),
    };
    let primary = segments[0].tool_use_id.clone();
    for seg in &segments {
        st.by_tool_use_id.insert(seg.tool_use_id.clone(), entry.clone());
    }
    st.order.push_back((entry_id, primary));
    st.total_chars = st.total_chars.saturating_add(size);

    while st.order.len() > MAX_ENTRIES || st.total_chars > MAX_TOTAL_CHARS {
        if !evict_oldest_entry(&mut st) {
            break;
        }
    }
}

pub fn restore_claude_thinking(
    provider: &str,
    model: &str,
    connection_id: &str,
    tool_use_ids: &[String],
) -> Option<Vec<StoredSegment>> {
    let key = binding_key(provider, model, connection_id)?;
    if tool_use_ids.is_empty() {
        return None;
    }
    let now = now_ms();
    let mut st = STATE.lock().ok()?;
    prune_entries(&mut st, now);
    for tid in tool_use_ids {
        if let Some(entry) = st.by_tool_use_id.get(tid) {
            if entry.key != key {
                return None;
            }
            return Some(entry.segments.clone());
        }
    }
    None
}

pub fn forget_claude_thinking(tool_use_ids: &[String]) {
    if tool_use_ids.is_empty() {
        return;
    }
    let Ok(mut st) = STATE.lock() else {
        return;
    };
    let mut targets = Vec::new();
    for tid in tool_use_ids {
        if let Some(entry) = st.by_tool_use_id.get(tid) {
            let tids: Vec<String> = entry.segments.iter().map(|s| s.tool_use_id.clone()).collect();
            targets.push((entry.id, tids));
        }
    }
    for (id, tids) in targets {
        remove_entry_by_id(&mut st, id, &tids);
    }
}

fn prune_seen(st: &mut ThinkingState, now: u64) {
    st.seen.retain(|_, exp| *exp > now);
    if st.seen_order.len() > st.seen.len() * 2 + 128 {
        let active: HashSet<String> = st.seen.keys().cloned().collect();
        st.seen_order.retain(|k| active.contains(k));
    }
}

pub fn remember_claude_signatures(provider: &str, model: &str, content: &[Value]) {
    let sigs: Vec<&str> = content
        .iter()
        .filter_map(|b| {
            if b.get("type").and_then(Value::as_str) == Some("thinking") {
                b.get("signature").and_then(Value::as_str).filter(|s| !s.is_empty())
            } else {
                None
            }
        })
        .collect();
    if sigs.is_empty() {
        return;
    }
    let now = now_ms();
    let Ok(mut st) = STATE.lock() else {
        return;
    };
    prune_seen(&mut st, now);
    let exp = now.saturating_add(SEEN_TTL_MS);
    for sig in sigs {
        let Some(k) = seen_key(provider, model, sig) else {
            continue;
        };
        st.seen.insert(k.clone(), exp);
        st.seen_order.push_back(k);
        while st.seen.len() > MAX_SEEN {
            let Some(old) = st.seen_order.pop_front() else {
                break;
            };
            if st.seen.get(&old).is_some_and(|e| *e <= exp) {
                st.seen.remove(&old);
            }
        }
    }
}

pub fn is_known_claude_signature(provider: &str, model: &str, signature: &str) -> bool {
    let Some(k) = seen_key(provider, model, signature) else {
        return false;
    };
    let now = now_ms();
    let Ok(mut st) = STATE.lock() else {
        return false;
    };
    prune_seen(&mut st, now);
    st.seen.get(&k).is_some_and(|exp| *exp > now)
}

pub fn is_keepable_claude_signature(signature: &str, provider: Option<&str>, model: Option<&str>) -> bool {
    if let (Some(p), Some(m)) = (provider, model)
        && is_known_claude_signature(p, m, signature)
    {
        return true;
    }
    if crate::services::claude_signature::is_valid_claude_signature(signature) {
        return true;
    }
    let trimmed = signature.trim();
    let prefix: String = trimmed.chars().take(4).collect();
    if !prefix.is_empty()
        && let Ok(mut st) = STATE.lock()
        && st.warned_prefixes.len() < MAX_WARN_PREFIXES
        && st.warned_prefixes.insert(prefix.clone())
    {
        tracing::warn!(
            prefix = %prefix,
            len = trimmed.len(),
            "claude | dropping unrecognized thinking signature"
        );
    }
    false
}

fn is_thinking_rejection_error(error_text: &str) -> bool {
    let lower = error_text.to_ascii_lowercase();
    let invalid_sig = lower.contains("signature") && lower.contains("in") && lower.contains("thinking") && lower.contains("block") && lower.contains("invalid");
    let modified_block = (lower.contains("thinking") || lower.contains("redacted_thinking"))
        && lower.contains("blocks in the latest assistant message cannot be modified");
    invalid_sig || modified_block
}

pub fn build_thinking_recovery_body(error_text: &str, body: &Value) -> Option<Value> {
    if !is_thinking_rejection_error(error_text) {
        return None;
    }
    let messages = body.get("messages").and_then(Value::as_array)?;
    let now = now_ms();
    let mut next_body = body.clone();
    let next_messages = next_body.get_mut("messages").and_then(Value::as_array_mut)?;

    let mut matched_owners: Vec<String> = Vec::new();
    {
        let mut st = STATE.lock().ok()?;
        prune_entries(&mut st, now);
        for (idx, msg) in messages.iter().enumerate() {
            if msg.get("role").and_then(Value::as_str) != Some("assistant") {
                continue;
            }
            let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
                continue;
            };
            let mut filtered = Vec::with_capacity(blocks.len());
            let mut changed_here = false;
            for block in blocks {
                let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
                let owner = match btype {
                    "thinking" => block
                        .get("signature")
                        .and_then(Value::as_str)
                        .and_then(|sig| {
                            st.by_tool_use_id.values().find_map(|entry| {
                                entry.segments.iter().find_map(|seg| {
                                    seg.blocks.iter().any(|sb| {
                                        sb.get("type").and_then(Value::as_str) == Some("thinking")
                                            && sb.get("signature").and_then(Value::as_str) == Some(sig)
                                    }).then(|| seg.tool_use_id.clone())
                                })
                            })
                        }),
                    "redacted_thinking" => block
                        .get("data")
                        .and_then(Value::as_str)
                        .and_then(|data| {
                            st.by_tool_use_id.values().find_map(|entry| {
                                entry.segments.iter().find_map(|seg| {
                                    seg.blocks.iter().any(|sb| {
                                        sb.get("type").and_then(Value::as_str) == Some("redacted_thinking")
                                            && sb.get("data").and_then(Value::as_str) == Some(data)
                                    }).then(|| seg.tool_use_id.clone())
                                })
                            })
                        }),
                    _ => None,
                };
                if let Some(tid) = owner {
                    matched_owners.push(tid);
                    changed_here = true;
                } else {
                    filtered.push(block.clone());
                }
            }
            if changed_here && let Some(obj) = next_messages[idx].as_object_mut() {
                obj.insert("content".into(), Value::Array(filtered));
            }
        }
    }

    if matched_owners.is_empty() {
        return None;
    }
    forget_claude_thinking(&matched_owners);
    Some(next_body)
}

#[derive(Default)]
pub struct ClaudeSseThinkingAssembler {
    pending: String,
    model: String,
    blocks: Vec<Value>,
}

impl ClaudeSseThinkingAssembler {
    pub fn push(&mut self, chunk: &[u8]) {
        let text = String::from_utf8_lossy(chunk);
        self.pending.push_str(&text);
        while let Some(pos) = self.pending.find('\n') {
            let line = self.pending[..pos].trim_end_matches('\r').to_string();
            self.pending.drain(..=pos);
            self.process_line(&line);
        }
    }

    fn process_line(&mut self, line: &str) {
        let Some(data) = line.strip_prefix("data:") else {
            return;
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            return;
        }
        let Ok(ev) = serde_json::from_str::<Value>(data) else {
            return;
        };
        match ev.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                if let Some(m) = ev.pointer("/message/model").and_then(Value::as_str) {
                    self.model = m.to_owned();
                }
            }
            Some("content_block_start") => {
                let idx = ev.get("index").and_then(Value::as_u64).unwrap_or(self.blocks.len() as u64) as usize;
                if let Some(cb) = ev.get("content_block") {
                    if self.blocks.len() <= idx {
                        self.blocks.resize(idx + 1, Value::Null);
                    }
                    self.blocks[idx] = cb.clone();
                }
            }
            Some("content_block_delta") => {
                let idx = ev.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let Some(delta) = ev.get("delta") else {
                    return;
                };
                if let Some(block) = self.blocks.get_mut(idx).and_then(Value::as_object_mut) {
                    match delta.get("type").and_then(Value::as_str) {
                        Some("thinking_delta") => {
                            if let Some(t) = delta.get("thinking").and_then(Value::as_str) {
                                let cur = block.get("thinking").and_then(Value::as_str).unwrap_or("");
                                block.insert("thinking".into(), json!(format!("{cur}{t}")));
                            }
                        }
                        Some("signature_delta") => {
                            if let Some(s) = delta.get("signature").and_then(Value::as_str) {
                                let cur = block.get("signature").and_then(Value::as_str).unwrap_or("");
                                block.insert("signature".into(), json!(format!("{cur}{s}")));
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    pub fn into_content(mut self) -> Vec<Value> {
        let rem = std::mem::take(&mut self.pending);
        if !rem.trim().is_empty() { self.process_line(&rem); }
        self.blocks.into_iter().filter(|b| !b.is_null()).collect()
    }

    pub fn finish(
        mut self,
        provider: &str,
        fallback_model: &str,
        connection_id: Option<&str>,
        client_tool: Option<&str>,
    ) {
        if !self.pending.trim().is_empty() {
            let rem = std::mem::take(&mut self.pending);
            self.process_line(&rem);
        }
        let model = if self.model.is_empty() {
            fallback_model
        } else {
            self.model.as_str()
        };
        let content: Vec<Value> = self.blocks.into_iter().filter(|b| !b.is_null()).collect();
        record_captured_content(provider, model, connection_id, client_tool, &content);
    }
}

pub fn capture_claude_thinking_from_json(
    provider: &str,
    fallback_model: &str,
    connection_id: Option<&str>,
    client_tool: Option<&str>,
    parsed: &Value,
) {
    let model = parsed
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_model);
    if let Some(content) = parsed.get("content").and_then(Value::as_array) {
        record_captured_content(provider, model, connection_id, client_tool, content);
    }
}

fn record_captured_content(
    provider: &str,
    model: &str,
    connection_id: Option<&str>,
    client_tool: Option<&str>,
    content: &[Value],
) {
    if content.is_empty() {
        return;
    }
    remember_claude_signatures(provider, model, content);
    if client_tool != Some("claude")
        && let Some(cid) = connection_id.filter(|s| !s.is_empty())
    {
        store_claude_thinking(provider, model, cid, content);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_model_strips_prefix_suffix_and_date() {
        assert_eq!(
            normalize_model("claude/claude-sonnet-4-6-20261101"),
            "claude-sonnet-4-6"
        );
        assert_eq!(normalize_model("claude-sonnet-4-6[1m]"), "claude-sonnet-4-6");
        assert_eq!(normalize_model("claude-sonnet-4-6 (high)"), "claude-sonnet-4-6");
    }

    #[test]
    fn store_restore_and_recover_lifecycle() {
        let content = vec![
            json!({ "type": "thinking", "thinking": "step 1", "signature": "sig-uniq-store-1" }),
            json!({ "type": "tool_use", "id": "tu-store-1", "name": "bash", "input": {} }),
        ];
        store_claude_thinking("claude", "claude-sonnet-4-6-20261101", "conn-store-1", &content);
        let restored = restore_claude_thinking(
            "claude",
            "claude-sonnet-4-6[1m]",
            "conn-store-1",
            &["tu-store-1".into()],
        )
        .unwrap();
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].blocks[0]["signature"], "sig-uniq-store-1");

        // Cross-connection rejected
        assert!(restore_claude_thinking(
            "claude",
            "claude-sonnet-4-6",
            "conn-other",
            &["tu-store-1".into()]
        )
        .is_none());

        // 400 recovery strips only stored block & forgets it
        let req = json!({
            "messages": [{
                "role": "assistant",
                "content": [
                    { "type": "thinking", "thinking": "step 1", "signature": "sig-uniq-store-1" },
                    { "type": "text", "text": "calling tool" }
                ]
            }]
        });
        let rec = build_thinking_recovery_body(
            "messages.1.content.0: Invalid `signature` in `thinking` block",
            &req,
        )
        .unwrap();
        let blocks = rec["messages"][0]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "text");
        assert!(restore_claude_thinking(
            "claude",
            "claude-sonnet-4-6",
            "conn-store-1",
            &["tu-store-1".into()]
        )
        .is_none());
    }

    #[test]
    fn seen_signatures_and_sse_capture_respect_client_tool() {
        let mut asm = ClaudeSseThinkingAssembler::default();
        asm.push(b"data: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-opus-4-6\"}}\n\n");
        asm.push(b"data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n");
        asm.push(b"data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"hmm\"}}\n\n");
        asm.push(b"data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"opaque-seen-1\"}}\n\n");
        asm.push(b"data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu-cc-1\"}}\n\n");
        asm.finish("claude", "claude-opus-4-6", Some("conn-cc-1"), Some("claude"));

        assert!(is_known_claude_signature("claude", "claude-opus-4-6", "opaque-seen-1"));
        assert!(is_keepable_claude_signature("opaque-seen-1", Some("claude"), Some("claude-opus-4-6")));
        // client_tool == "claude" does not store blocks for replay
        assert!(restore_claude_thinking("claude", "claude-opus-4-6", "conn-cc-1", &["tu-cc-1".into()]).is_none());
    }
}
