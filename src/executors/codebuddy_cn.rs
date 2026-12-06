use anyhow::Context;
use serde_json::{Value, json};

const NEUTRAL_PROMPT: &str =
    "You are a helpful AI assistant that helps with software engineering tasks.";

fn flatten_content(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn has_ordered(haystack: &str, parts: &[&str]) -> bool {
    let mut rest = haystack;
    for (idx, part) in parts.iter().enumerate() {
        let Some(pos) = rest.find(part) else {
            return false;
        };
        if idx > 0 && pos == 0 {
            return false;
        }
        rest = &rest[pos + part.len()..];
    }
    true
}

fn matches_agent_pattern(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let direct = [
        "you are claude code",
        "you are cursor",
        "you are windsurf",
        "you are cline",
        "you are aider",
        "you are continue",
        "you are copilot",
        "you are cody",
        "you are a coding agent",
        "you are an ai agent",
        "you are an ai coding agent",
        "you are an ai code agent",
        "you are a code agent",
        "you are a agent",
        "you are an agent",
        "orchestration capabilities",
        "ohmyopencode",
        "<agent-identity>",
        "<role>",
        "<behavior_instructions>",
    ];
    if direct.iter().any(|p| lower.contains(p)) {
        return true;
    }
    if has_ordered(&lower, &["anthropic", "official", "cli"])
        || has_ordered(&lower, &["anxthxropic", "official", "cli"])
        || has_ordered(&lower, &["claude", "code", "official", "cli"])
        || has_ordered(&lower, &["claude", "code", "issues"])
        || has_ordered(&lower, &["give feedback", "claude", "code"])
    {
        return true;
    }
    if let Some(pos) = lower.find("cc_entrypoint") {
        let after = lower[pos + "cc_entrypoint".len()..].trim_start();
        if let Some(after_eq) = after.strip_prefix('=') {
            let val = after_eq.trim_start();
            if ["cli", "vscode", "jetbrains", "gui"]
                .iter()
                .any(|k| val.starts_with(k))
            {
                return true;
            }
        }
    }
    let mut search = lower.as_str();
    while let Some(pos) = search.find("you are ") {
        let after = &search[pos + "you are ".len()..];
        let window: String = after.chars().take(48).collect();
        if let Some(idx) = window.find("ai agent") {
            if idx <= 30 || window[..idx].ends_with("powerful ") {
                return true;
            }
        }
        search = &search[pos + 8..];
    }
    false
}

pub(super) fn prepare(body: &mut Value) -> anyhow::Result<()> {
    let object = body
        .as_object_mut()
        .context("CodeBuddy CN request body must be an object")?;
    object.insert("stream".into(), Value::Bool(true));

    if let Some(messages) = object.get_mut("messages").and_then(Value::as_array_mut) {
        for message in messages.iter_mut() {
            let Some(msg_obj) = message.as_object_mut() else {
                continue;
            };
            if msg_obj.get("role").and_then(Value::as_str) != Some("system") {
                continue;
            }
            let Some(content) = msg_obj.get("content") else {
                continue;
            };
            let text = flatten_content(content);
            if text.is_empty() {
                continue;
            }
            if text.len() > 2000 || matches_agent_pattern(&text) {
                let replacement = if content.is_string() {
                    json!(NEUTRAL_PROMPT)
                } else {
                    json!([{"type": "text", "text": NEUTRAL_PROMPT}])
                };
                msg_obj.insert("content".into(), replacement);
            }
        }
    }

    if let Some(eff) = object.get("reasoning_effort").and_then(Value::as_str) {
        if matches!(eff, "none" | "off") {
            object.remove("reasoning_effort");
        } else if !eff.is_empty() {
            object.insert("reasoning_summary".into(), json!("auto"));
        }
    }
    Ok(())
}

pub(crate) fn parse_code_6004_reset_ms(body: &Value, now_ms: u64) -> Option<u64> {
    let msg = body
        .pointer("/error/message")
        .or_else(|| body.get("msg"))
        .or_else(|| body.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let code = body
        .pointer("/error/code")
        .or_else(|| body.get("code"))
        .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()));
    if code != Some(6004) && !msg.contains("frequency limit") && !msg.contains("超出频率限制") && !msg.contains("限额") {
        return None;
    }
    // Upstream text such as "2026-11-14 12:00:00 UTC+8" carries the reset instant (commandcode-style parity with codebuddy-cn.js).
    if let Some(reset) = reset_from_message(msg) {
        return Some(reset.saturating_sub(now_ms)).filter(|d| *d > 0);
    }
    if let Some(ms) = body
        .pointer("/error/retryAfterMs")
        .or_else(|| body.get("retryAfterMs"))
        .and_then(Value::as_u64)
    {
        return Some(ms);
    }
    if let Some(sec) = body
        .pointer("/error/retryAfter")
        .or_else(|| body.get("retryAfter"))
        .and_then(Value::as_u64)
    {
        return Some(sec * 1000);
    }
    Some(60_000)
}

/// Parses `YYYY-MM-DD HH:MM:SS [UTC[+]H[:MM]]` (default +08:00) into unix ms, as codebuddy-cn.js does.
fn reset_from_message(msg: &str) -> Option<u64> {
    let re = regex_lite_match(msg)?;
    let (date, time, tz) = re;
    let tz = tz.map_or_else(
        || "+08:00".to_string(),
        |t| {
            if t.contains(':') {
                if t.starts_with('+') { t.to_string() } else { format!("+{t}") }
            } else {
                format!("+{:0>2}:00", t)
            }
        },
    );
    let dt = chrono_free_parse(&date, &time, &tz)?;
    Some(dt)
}

fn regex_lite_match(msg: &str) -> Option<(String, String, Option<String>)> {
    let lower = msg.trim();
    let idx = lower.find(|c: char| c.is_ascii_digit())?;
    let rest = &lower[idx..];
    let mut parts = rest.split_whitespace();
    let date = parts.next()?;
    let time = parts.next()?;
    if date.len() != 10 || time.len() < 8 {
        return None;
    }
    let tz = parts
        .find_map(|p| p.strip_prefix("UTC").or_else(|| p.strip_prefix("utc")))
        .map(|s| s.trim_start_matches('+').to_string());
    Some((date.to_string(), time[..8].to_string(), tz))
}

fn chrono_free_parse(date: &str, time: &str, tz: &str) -> Option<u64> {
    let y: i64 = date.get(0..4)?.parse().ok()?;
    let mo: i64 = date.get(5..7)?.parse().ok()?;
    let d: i64 = date.get(8..10)?.parse().ok()?;
    let h: i64 = time.get(0..2)?.parse().ok()?;
    let mi: i64 = time.get(3..5)?.parse().ok()?;
    let s: i64 = time.get(6..8)?.parse().ok()?;
    let sign = if tz.starts_with('-') { -1 } else { 1 };
    let tzb = tz.trim_start_matches(['+', '-']);
    let (th, tm) = tzb.split_once(':')?;
    let off = sign * (th.parse::<i64>().ok()? * 3600 + tm.parse::<i64>().ok()? * 60);
    // Days from civil (Howard Hinnant), no chrono dependency.
    let yy = if mo <= 2 { y - 1 } else { y };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + h * 3600 + mi * 60 + s - off;
    u64::try_from(secs).ok().map(|s| s * 1000)
}

#[derive(Default)]
pub struct SseNormalizer {
    open_choices: std::collections::BTreeMap<i64, bool>,
    finished_choices: std::collections::HashSet<i64>,
    buffer: String,
    last_chunk: Option<Value>,
    usage: Option<Value>,
    error_seen: bool,
    done_seen: bool,
}

impl SseNormalizer {
    pub fn new() -> Self {
        Self::default()
    }

    fn process_line(&mut self, mut line: String, out: &mut Vec<u8>) {
        if self.done_seen {
            return;
        }
        let trimmed = line.trim();
        if trimmed == "event: error" {
            self.error_seen = true;
        }
        if let Some(after_data) = trimmed.strip_prefix("data:") {
            let data = after_data.trim();
            if data == "[DONE]" {
                self.done_seen = true;
                if !self.error_seen && !self.open_choices.is_empty() {
                    if let Some(last) = &self.last_chunk {
                        let choices: Vec<Value> = self
                            .open_choices
                            .iter()
                            .map(|(&index, &tool_seen)| {
                                json!({
                                    "index": index,
                                    "delta": {},
                                    "finish_reason": if tool_seen { "tool_calls" } else { "stop" }
                                })
                            })
                            .collect();
                        let mut terminal = serde_json::Map::new();
                        if let Some(id) = last.get("id") {
                            terminal.insert("id".into(), id.clone());
                        }
                        if let Some(model) = last.get("model") {
                            terminal.insert("model".into(), model.clone());
                        }
                        if let Some(created) = last.get("created") {
                            terminal.insert("created".into(), created.clone());
                        }
                        terminal.insert("object".into(), json!("chat.completion.chunk"));
                        terminal.insert("choices".into(), Value::Array(choices));
                        if let Some(usage) = &self.usage {
                            terminal.insert("usage".into(), usage.clone());
                        }
                        let serialized = serde_json::to_string(&Value::Object(terminal)).unwrap_or_default();
                        out.extend_from_slice(format!("data: {serialized}\n\n").as_bytes());
                    }
                }
                out.extend_from_slice(b"data: [DONE]\n\n");
                return;
            }
            if let Ok(mut chunk) = serde_json::from_str::<Value>(data) {
                if chunk.get("error").is_some_and(|v| !v.is_null())
                    || chunk.get("type").and_then(Value::as_str) == Some("error")
                {
                    self.error_seen = true;
                }
                if let Some(u) = chunk.get("usage").filter(|v| !v.is_null()) {
                    self.usage = Some(u.clone());
                }
                if let Some(choices) = chunk.get_mut("choices").and_then(Value::as_array_mut) {
                    let mut changed = false;
                    let mut pending_updates: Vec<(i64, Option<bool>, bool)> = Vec::new();
                    for (pos, choice) in choices.iter_mut().enumerate() {
                        let Some(c_obj) = choice.as_object_mut() else {
                            continue;
                        };
                        let index = c_obj.get("index").and_then(Value::as_i64).unwrap_or(pos as i64);
                        if c_obj.get("finish_reason").and_then(Value::as_str) == Some("") {
                            c_obj.insert("finish_reason".into(), Value::Null);
                            changed = true;
                        }
                        let has_finish = c_obj
                            .get("finish_reason")
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.is_empty());
                        if has_finish {
                            pending_updates.push((index, None, true));
                        } else if c_obj.get("delta").is_some_and(|d| !d.is_null())
                            && !self.finished_choices.contains(&index)
                        {
                            let has_tool = c_obj["delta"]
                                .get("tool_calls")
                                .and_then(Value::as_array)
                                .is_some_and(|a| !a.is_empty());
                            pending_updates.push((index, Some(has_tool), false));
                        }
                    }
                    let mut save_last = false;
                    for (index, tool_seen, finished) in pending_updates {
                        if finished {
                            self.finished_choices.insert(index);
                            self.open_choices.remove(&index);
                        } else if let Some(tool) = tool_seen {
                            let prev = self.open_choices.get(&index).copied().unwrap_or(false);
                            self.open_choices.insert(index, tool || prev);
                            save_last = true;
                        }
                    }
                    if save_last {
                        self.last_chunk = Some(chunk.clone());
                    }
                    if changed {
                        line = format!("data: {}", serde_json::to_string(&chunk).unwrap_or_default());
                    }
                }
            }
        }
        out.extend_from_slice(line.as_bytes());
        out.push(b'\n');
    }

    pub fn push(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.buffer.push_str(&String::from_utf8_lossy(bytes));
        let mut out = Vec::new();
        while let Some(pos) = self.buffer.find('\n') {
            let line = self.buffer[..pos].to_owned();
            self.buffer.drain(..=pos);
            self.process_line(line, &mut out);
        }
        out
    }

    pub fn finish(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        if !self.buffer.is_empty() {
            let tail = std::mem::take(&mut self.buffer);
            self.process_line(tail, &mut out);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codebuddy_cn_6004_reset_parsing_works() {
        assert_eq!(
            parse_code_6004_reset_ms(&json!({"error": {"code": 6004, "retryAfter": 45}}), 0),
            Some(45_000)
        );
        assert_eq!(parse_code_6004_reset_ms(&json!({"error": {"code": 500}}), 0), None);
        // Text reset instant: 2026-11-14 12:00:00 at UTC+8 is 2026-11-14 04:00:00 UTC.
        let msg = json!({"error": {"code": 6004, "message": "frequency limit 2026-11-14 12:00:00 UTC+8"}});
        assert_eq!(parse_code_6004_reset_ms(&msg, 0), Some(1_794_628_800_000));
    }

    #[test]
    fn sse_normalizer_handles_empty_finish_synthesized_terminal_single_done_and_errors() {
        let mut norm = SseNormalizer::new();
        let input = concat!(
            "data: {\"id\":\"1\",\"model\":\"m\",\"created\":1,\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"\"}]}\n",
            "data: [DONE]\n",
            "data: [DONE]\n"
        );
        let mut out = norm.push(input.as_bytes());
        out.extend(norm.finish());
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("\"finish_reason\":null"));
        assert!(text.contains("\"finish_reason\":\"stop\""));
        assert_eq!(text.matches("data: [DONE]").count(), 1);

        let mut err_norm = SseNormalizer::new();
        let err_in = concat!(
            "data: {\"id\":\"1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"x\"}}]}\n",
            "event: error\n",
            "data: {\"error\":{\"message\":\"boom\"}}\n",
            "data: [DONE]\n"
        );
        let mut err_out = err_norm.push(err_in.as_bytes());
        err_out.extend(err_norm.finish());
        let err_text = String::from_utf8(err_out).unwrap();
        assert!(!err_text.contains("\"finish_reason\":\"stop\""));
        assert_eq!(err_text.matches("data: [DONE]").count(), 1);
    }
}
