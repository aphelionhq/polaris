// RTK port: compress tool_result content in LLM request bodies.
// Applied in chatCore on the source-format body (cursor) or translated body (all others).

use serde_json::Value;
use std::collections::HashMap;

use crate::services::rtk_apply_filter::safe_apply;
use crate::services::rtk_autodetect::auto_detect_filter;

use crate::services::rtk_constants::{MIN_COMPRESS_SIZE, NORMALIZE_MIN_CHARS, RAW_CAP};

const READ_TOOL_NAMES: &[&str] = &[
    "read",
    "read_file",
    "readfile",
    "read_file_v2",
    "view",
    "view_file",
];

fn is_read_tool(name: Option<&str>) -> bool {
    name.is_some_and(|n| READ_TOOL_NAMES.iter().any(|r| r.eq_ignore_ascii_case(n)))
}

fn strip_ansi_osc(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b']') {
            let mut j = i + 2;
            let mut end = None;
            while j < bytes.len() {
                if bytes[j] == 0x07 {
                    end = Some(j + 1);
                    break;
                }
                if bytes[j] == 0x1b && bytes.get(j + 1) == Some(&b'\\') {
                    end = Some(j + 2);
                    break;
                }
                j += 1;
            }
            if let Some(after) = end {
                i = after;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub(crate) fn strip_ansi_csi(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'[') {
            let mut j = i + 2;
            while j < bytes.len() && (0x30..=0x3f).contains(&bytes[j]) {
                j += 1;
            }
            while j < bytes.len() && (0x20..=0x2f).contains(&bytes[j]) {
                j += 1;
            }
            if j < bytes.len() && (0x40..=0x7e).contains(&bytes[j]) {
                i = j + 1;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn normalize_line(line: &str) -> &str {
    let l = line.strip_suffix('\r').unwrap_or(line);
    let l = match l.rfind('\r') {
        Some(pos) => &l[pos + 1..],
        None => l,
    };
    l.trim_end()
}

pub fn normalize_tool_result(text: &str) -> String {
    if text.len() < NORMALIZE_MIN_CHARS {
        return text.to_owned();
    }
    let cleaned = if text.contains('\x1b') {
        let osc = strip_ansi_osc(text);
        std::borrow::Cow::Owned(strip_ansi_csi(&osc))
    } else {
        std::borrow::Cow::Borrowed(text)
    };
    let out: String = cleaned
        .split('\n')
        .map(normalize_line)
        .collect::<Vec<_>>()
        .join("\n");
    if out.len() < text.len() {
        out
    } else {
        text.to_owned()
    }
}

fn build_tool_name_map(items: &[Value]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if let Some(Value::Array(blocks)) = obj.get("content") {
            for b in blocks {
                if b.get("type").and_then(Value::as_str) == Some("tool_use")
                    && let (Some(id), Some(name)) = (
                        b.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()),
                        b.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()),
                    )
                {
                    map.insert(id.to_owned(), name.to_owned());
                }
            }
        }
        if let Some(Value::Array(tcs)) = obj.get("tool_calls") {
            for tc in tcs {
                if let (Some(id), Some(name)) = (
                    tc.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()),
                    tc.pointer("/function/name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty()),
                ) {
                    map.insert(id.to_owned(), name.to_owned());
                }
            }
        }
        if obj.get("type").and_then(Value::as_str) == Some("function_call")
            && let (Some(call_id), Some(name)) = (
                obj.get("call_id").and_then(Value::as_str).filter(|s| !s.is_empty()),
                obj.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()),
            )
        {
            map.insert(call_id.to_owned(), name.to_owned());
        }
    }
    map
}

fn build_kiro_tool_name_map(state: &serde_json::Map<String, Value>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let collect_msg = |msg: &Value, map: &mut HashMap<String, String>| {
        if let Some(uses) = msg
            .pointer("/assistantResponseMessage/toolUses")
            .and_then(Value::as_array)
        {
            for u in uses {
                if let (Some(id), Some(name)) = (
                    u.get("toolUseId").and_then(Value::as_str).filter(|s| !s.is_empty()),
                    u.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()),
                ) {
                    map.insert(id.to_owned(), name.to_owned());
                }
            }
        }
    };
    if let Some(Value::Array(hist)) = state.get("history") {
        for m in hist {
            collect_msg(m, &mut map);
        }
    }
    if let Some(curr) = state.get("currentMessage") {
        collect_msg(curr, &mut map);
    }
    map
}

/// Mirrors `HEADROOM_TOOL_OUTPUT_MAX_DEPTH` in `open-sse/rtk/constants.js`.
const TOOL_OUTPUT_MAX_DEPTH: usize = 8;

#[derive(Debug, Clone)]
pub struct RtkHit {
    pub filter: &'static str,
}

#[derive(Debug, Clone, Default)]
pub struct RtkStats {
    pub bytes_before: usize,
    pub bytes_after: usize,
    pub hits: Vec<RtkHit>,
}

pub fn compress_messages(body: &mut Value, enabled: bool) -> Option<RtkStats> {
    if !enabled || !body.is_object() {
        return None;
    }

    if body.get("conversationState").is_some_and(Value::is_object) {
        return Some(compress_kiro_format(body));
    }

    // Gemini / Cloud Code: tool output lives in (request.)contents[].parts[].functionResponse.response.
    // Envelope first, matching upstream `collectToolOutputText` format selection.
    if body.get("contents").is_some_and(Value::is_array) || body.pointer("/request/contents").is_some_and(Value::is_array) {
        return Some(compress_gemini_format(body));
    }

    let items_ref = body
        .get("messages")
        .or_else(|| body.get("input"))
        .and_then(Value::as_array)?;
    let tool_names = build_tool_name_map(items_ref);

    let items = if body.get("messages").is_some_and(Value::is_array) {
        body.get_mut("messages").and_then(Value::as_array_mut)
    } else if body.get("input").is_some_and(Value::is_array) {
        body.get_mut("input").and_then(Value::as_array_mut)
    } else {
        None
    }?;

    let mut stats = RtkStats::default();
    for msg in items.iter_mut() {
        let Some(obj) = msg.as_object_mut() else {
            continue;
        };

        if obj.get("type").and_then(Value::as_str) == Some("function_call_output") {
            let tool_name = obj
                .get("call_id")
                .and_then(Value::as_str)
                .and_then(|id| tool_names.get(id))
                .map(String::as_str);
            match obj.get_mut("output") {
                Some(Value::String(s)) => {
                    *s = compress_text(s, &mut stats, "openai-responses-string", tool_name);
                }
                Some(Value::Array(parts)) => {
                    for part in parts.iter_mut() {
                        if part.get("type").and_then(Value::as_str) == Some("input_text")
                            && let Some(Value::String(s)) = part.get_mut("text")
                        {
                            *s = compress_text(s, &mut stats, "openai-responses-array", tool_name);
                        }
                    }
                }
                _ => {}
            }
            continue;
        }

        if obj.get("role").and_then(Value::as_str) == Some("tool") {
            let tool_name = obj
                .get("tool_call_id")
                .and_then(Value::as_str)
                .and_then(|id| tool_names.get(id))
                .map(String::as_str);
            match obj.get_mut("content") {
                Some(Value::String(s)) => {
                    *s = compress_text(s, &mut stats, "openai-tool", tool_name);
                }
                Some(Value::Array(parts)) => {
                    for part in parts.iter_mut() {
                        if part.get("type").and_then(Value::as_str) == Some("text")
                            && let Some(Value::String(s)) = part.get_mut("text")
                        {
                            *s = compress_text(s, &mut stats, "openai-tool-array", tool_name);
                        }
                    }
                }
                _ => {}
            }
            continue;
        }

        if let Some(Value::Array(blocks)) = obj.get_mut("content") {
            for block in blocks.iter_mut() {
                if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                    continue;
                }
                if block.get("is_error").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                let tool_name = block
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    .and_then(|id| tool_names.get(id))
                    .map(String::as_str);
                match block.get_mut("content") {
                    Some(Value::String(s)) => {
                        *s = compress_text(s, &mut stats, "claude-string", tool_name);
                    }
                    Some(Value::Array(parts)) => {
                        for part in parts.iter_mut() {
                            if part.get("type").and_then(Value::as_str) == Some("text")
                                && let Some(Value::String(s)) = part.get_mut("text")
                            {
                                *s = compress_text(s, &mut stats, "claude-array", tool_name);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    Some(stats)
}

fn compress_gemini_format(body: &mut Value) -> RtkStats {
    let mut stats = RtkStats::default();
    let contents = if body.pointer("/request/contents").is_some_and(Value::is_array) {
        body.pointer_mut("/request/contents")
    } else {
        body.get_mut("contents")
    };
    let Some(contents) = contents.and_then(Value::as_array_mut) else {
        return stats;
    };
    for message in contents.iter_mut() {
        let Some(parts) = message.get_mut("parts").and_then(Value::as_array_mut) else {
            continue;
        };
        for part in parts.iter_mut() {
            let tool_name = part
                .pointer("/functionResponse/name")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if let Some(response) = part.pointer_mut("/functionResponse/response") {
                compress_gemini_response(response, &mut stats, 0, tool_name.as_deref());
            }
        }
    }
    stats
}

fn compress_gemini_response(value: &mut Value, stats: &mut RtkStats, depth: usize, tool_name: Option<&str>) {
    if depth > TOOL_OUTPUT_MAX_DEPTH { return; }
    match value {
        // Valid serialized JSON is a structured payload, not plain tool text: leave it intact.
        Value::String(s) => {
            if serde_json::from_str::<Value>(s).is_err() {
                *s = compress_text(s, stats, "gemini-tool-result", tool_name);
            }
        }
        Value::Object(obj) => {
            // Preserve error traces regardless of where they appear in the response.
            if obj.contains_key("error") || obj.get("status").and_then(Value::as_str) == Some("error") || obj.get("is_error").and_then(Value::as_bool) == Some(true) {
                return;
            }
            for key in ["result", "output", "content", "text"] {
                if let Some(child) = obj.get_mut(key) { compress_gemini_response(child, stats, depth + 1, tool_name); }
            }
        }
        Value::Array(items) => for item in items.iter_mut() { compress_gemini_response(item, stats, depth + 1, tool_name); },
        _ => {}
    }
}

fn compress_kiro_format(body: &mut Value) -> RtkStats {
    let mut stats = RtkStats::default();
    let Some(state) = body.get_mut("conversationState").and_then(Value::as_object_mut) else {
        return stats;
    };
    let tool_names = build_kiro_tool_name_map(state);

    if let Some(Value::Array(hist)) = state.get_mut("history") {
        for msg in hist.iter_mut() {
            compress_kiro_msg(msg, &mut stats, &tool_names);
        }
    }
    if let Some(curr) = state.get_mut("currentMessage") {
        compress_kiro_msg(curr, &mut stats, &tool_names);
    }
    stats
}

fn compress_kiro_msg(msg: &mut Value, stats: &mut RtkStats, tool_names: &HashMap<String, String>) {
    let Some(tool_results) = msg
        .get_mut("userInputMessage")
        .and_then(|u| u.get_mut("userInputMessageContext"))
        .and_then(|c| c.get_mut("toolResults"))
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    for tr in tool_results.iter_mut() {
        if tr.get("status").and_then(Value::as_str) == Some("error") {
            continue;
        }
        let tool_name = tr
            .get("toolUseId")
            .and_then(Value::as_str)
            .and_then(|id| tool_names.get(id))
            .map(String::as_str);
        if let Some(Value::Array(content)) = tr.get_mut("content") {
            for part in content.iter_mut() {
                if let Some(Value::String(s)) = part.get_mut("text") {
                    *s = compress_text(s, stats, "kiro-tool-result", tool_name);
                }
            }
        }
    }
}

fn compress_text(text: &str, stats: &mut RtkStats, _shape: &'static str, tool_name: Option<&str>) -> String {
    let bytes_in = text.len();
    stats.bytes_before += bytes_in;

    if !(MIN_COMPRESS_SIZE..=RAW_CAP).contains(&bytes_in) {
        stats.bytes_after += bytes_in;
        return text.to_owned();
    }

    if is_read_tool(tool_name) {
        stats.bytes_after += bytes_in;
        return text.to_owned();
    }

    let base = if tool_name.is_some_and(|n| !n.is_empty()) {
        normalize_tool_result(text)
    } else {
        text.to_owned()
    };

    let kind = auto_detect_filter(&base);
    let mut out = match kind {
        Some(k) => safe_apply(Some(k.filter_fn()), k.name(), &base),
        None => base.clone(),
    };

    // A filter that saves nothing must not discard the normalisation.
    if out.is_empty() || out.len() >= bytes_in {
        out = base.clone();
    }
    if out.is_empty() || out.len() >= bytes_in {
        stats.bytes_after += bytes_in;
        return text.to_owned();
    }

    let filter = match kind {
        Some(k) if out != base => k.name(),
        _ => "normalize",
    };

    stats.bytes_after += out.len();
    stats.hits.push(RtkHit { filter });
    out
}

pub fn format_rtk_log(stats: &RtkStats) -> Option<String> {
    if stats.hits.is_empty() {
        return None;
    }
    let saved = stats.bytes_before.saturating_sub(stats.bytes_after);
    let pct = if stats.bytes_before > 0 {
        format!("{:.1}", (saved as f64 / stats.bytes_before as f64) * 100.0)
    } else {
        "0".to_owned()
    };
    let mut filters: Vec<&str> = Vec::new();
    for h in &stats.hits {
        if !filters.contains(&h.filter) {
            filters.push(h.filter);
        }
    }
    Some(format!(
        "[RTK] saved {saved}B / {}B ({pct}%) via [{}] hits={}",
        stats.bytes_before,
        filters.join(","),
        stats.hits.len()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn compresses_gemini_tool_results_without_touching_errors_or_json() {
        let log = "INFO repeated line\n".repeat(40);
        for wrapped in [false, true] {
            let contents = json!([{"parts":[
                {"functionResponse":{"response":{"result":log}}},
                {"functionResponse":{"response":{"status":"error","result":log}}},
                {"functionResponse":{"response":{"result":"{\"ok\":true}"}}}
            ]}]);
            let mut body = if wrapped { json!({"request":{"contents":contents}}) } else { json!({"contents":contents}) };
            let stats = compress_messages(&mut body, true).unwrap();
            assert_eq!(stats.hits.len(), 1);
            let contents = if wrapped { &body["request"]["contents"] } else { &body["contents"] };
            assert_eq!(contents[0]["parts"][1]["functionResponse"]["response"]["result"], log);
            assert_eq!(contents[0]["parts"][2]["functionResponse"]["response"]["result"], "{\"ok\":true}");
        }
    }

    fn build_noise_fixture() -> String {
        let mut out = String::new();
        for i in 0..80 {
            out.push_str(&format!("   Compiling crate_{i} v0.1.{i}\n"));
        }
        out.push_str("    Finished `release` profile in 4.20s");
        out
    }

    fn gemini_contents(diff: &str) -> Value {
        json!([{"role":"user","parts":[
            {"functionResponse":{"name":"shell","response":{"result":diff}}},
            {"functionResponse":{"name":"shell","response":{"output":diff}}},
            {"functionResponse":{"name":"shell","response":diff}},
            {"functionResponse":{"name":"shell","response":{"error":"boom","result":diff}}},
            {"functionResponse":{"name":"shell","response":{"status":"error","result":diff}}},
            {"functionResponse":{"name":"shell","response":{"is_error":true,"result":diff}}},
            {"functionResponse":{"name":"shell","response":{"result":"{\"ok\":true}"}}},
            {"functionResponse":{"name":"shell","response":{"metadata":{"text":diff}}}},
            {"text":"preserve user request"},
            {"inlineData":{"mimeType":"image/png","data":"base64 data"}}
        ]}])
    }

    #[test]
    fn compresses_native_and_enveloped_gemini_build_tool_outputs() {
        let diff = build_noise_fixture();
        for wrapped in [false, true] {
            let contents = gemini_contents(&diff);
            let mut body = if wrapped {
                json!({"project":"p","model":"m","request":{"systemInstruction":{"parts":[{"text":"keep"}]},"tools":[{"functionDeclarations":[{"name":"shell"}]}],"contents":contents}})
            } else {
                json!({"systemInstruction":{"parts":[{"text":"keep"}]},"tools":[{"functionDeclarations":[{"name":"shell"}]}],"contents":contents})
            };
            let stats = compress_messages(&mut body, true).unwrap();
            // result + output + plain string response; errors and valid JSON are preserved.
            assert_eq!(stats.hits.len(), 3, "wrapped={wrapped}");
            assert!(stats.bytes_after < stats.bytes_before);
            let contents = if wrapped { &body["request"]["contents"] } else { &body["contents"] };
            let parts = contents[0]["parts"].as_array().unwrap();
            assert!(parts[0]["functionResponse"]["response"]["result"].as_str().unwrap().len() < diff.len());
            assert!(parts[1]["functionResponse"]["response"]["output"].as_str().unwrap().len() < diff.len());
            assert!(parts[2]["functionResponse"]["response"].as_str().unwrap().len() < diff.len());
            for part in &parts[3..=5] {
                assert_eq!(part["functionResponse"]["response"]["result"], diff);
            }
            assert_eq!(parts[6]["functionResponse"]["response"]["result"], "{\"ok\":true}");
            assert_eq!(parts[7]["functionResponse"]["response"]["metadata"]["text"], diff);
            assert_eq!(parts[8]["text"], "preserve user request");
            assert_eq!(parts[9]["inlineData"]["data"], "base64 data");
            let outer = if wrapped { &body["request"] } else { &body };
            assert_eq!(outer["systemInstruction"]["parts"][0]["text"], "keep");
            assert_eq!(outer["tools"][0]["functionDeclarations"][0]["name"], "shell");
        }
    }

    #[test]
    fn gemini_traversal_is_bounded_like_headroom() {
        fn nested(value: &Value, depth: usize) -> &Value {
            let mut value = value;
            for _ in 0..depth { value = &value["result"]; }
            value
        }
        let log = "INFO repeated line\n".repeat(40);
        let nest = |depth: usize| {
            let mut value = json!(log);
            for _ in 0..depth { value = json!({"result": value}); }
            value
        };
        let mut body = json!({"contents":[{"parts":[
            {"functionResponse":{"response":nest(8)}},
            {"functionResponse":{"response":nest(9)}}
        ]}]});
        let stats = compress_messages(&mut body, true).unwrap();
        assert_eq!(stats.hits.len(), 1);
        let parts = body["contents"][0]["parts"].as_array().unwrap();
        assert!(nested(&parts[0]["functionResponse"]["response"], 8).as_str().unwrap().len() < log.len());
        assert_eq!(nested(&parts[1]["functionResponse"]["response"], 9).as_str(), Some(log.as_str()));
    }

    #[test]
    fn gemini_envelope_contents_win_over_native_contents() {
        let log = "INFO repeated line\n".repeat(40);
        let part = |text: &str| json!([{"parts":[{"functionResponse":{"response":{"result":text}}}]}]);
        let mut body = json!({"request":{"contents":part(&log)},"contents":part("native stays untouched")});
        let stats = compress_messages(&mut body, true).unwrap();
        assert_eq!(stats.hits.len(), 1);
        assert!(body["request"]["contents"][0]["parts"][0]["functionResponse"]["response"]["result"].as_str().unwrap().len() < log.len());
        assert_eq!(body["contents"][0]["parts"][0]["functionResponse"]["response"]["result"], "native stays untouched");
    }

    #[test]
    fn gemini_malformed_shapes_fail_open() {
        for mut body in [
            json!({"contents":"not-an-array"}),
            json!({"contents":[null, 1, "x", []]}),
            json!({"contents":[{"parts":"nope"}]}),
            json!({"contents":[{"parts":[null, 1, {"functionResponse":"nope"}, {"functionResponse":{"response":null}}]}]}),
            json!({"request":{"contents":[{"parts":[{"functionResponse":{"response":[{"text":5}]}}]}]}}),
            json!({"request":"not-an-object","contents":[{"parts":[]}]}),
        ] {
            let before = body.clone();
            let _ = compress_messages(&mut body, true);
            assert_eq!(body, before);
        }
        let mut body = json!({"contents":[{"parts":[{"functionResponse":{"response":{"result":"long"}}}]}]});
        let before = body.clone();
        assert!(compress_messages(&mut body, false).is_none());
        assert_eq!(body, before);
    }

    #[test]
    fn compresses_openai_and_claude_tool_results() {
        let big_log = "INFO repeated line\n".repeat(40);
        let mut body = json!({
            "messages": [
                { "role": "tool", "content": big_log.clone() },
                { "role": "user", "content": [{ "type": "tool_result", "is_error": false, "content": big_log.clone() }] },
                { "role": "user", "content": [{ "type": "tool_result", "is_error": true, "content": big_log }] }
            ]
        });
        let stats = compress_messages(&mut body, true).unwrap();
        assert_eq!(stats.hits.len(), 2);
        assert!(stats.bytes_after < stats.bytes_before);
        assert!(format_rtk_log(&stats).unwrap().contains("[RTK] saved"));
    }

    #[test]
    fn lossy_filters_stay_disabled_in_compress_messages() {
        let diff = "diff --git a/src/a.rs b/src/a.rs\n@@ -1,5 +1,5 @@\n".to_owned() + &"-old line padding content\n+new line padding content\n".repeat(40);
        let grep_out: String = (1..40).map(|i| format!("src/f.rs:{i}: let val_{i} = \"padding line for grep\";\n")).collect();
        let stack = "TypeError: cannot read property 'id'\n".to_owned() + &"    at getUser (/app/src/user.js:42:17)\n".repeat(20);
        let numbered: String = (1..=400).map(|i| format!("{i:>4}|fn line_{i}() {{ let value = {i}; }}")).collect::<Vec<_>>().join("\n");
        let unique: String = (0..400).map(|i| format!("unique diagnostic entry #{i} value")).collect::<Vec<_>>().join("\n");
        let log_with_err: String = (0..30)
            .map(|i| format!("2026-01-01 12:00:{i:02} INFO boot step #{i} complete\n"))
            .collect::<String>()
            + "ERROR fatal exit";

        let mut body = json!({
            "messages": [
                {"role": "tool", "content": diff.clone()},
                {"role": "tool", "content": grep_out.clone()},
                {"role": "tool", "content": stack.clone()},
                {"role": "tool", "content": numbered.clone()},
                {"role": "tool", "content": unique.clone()},
                {"role": "tool", "content": log_with_err.clone()}
            ]
        });
        let stats = compress_messages(&mut body, true).unwrap();
        assert!(stats.hits.iter().all(|h| h.filter != "git-diff" && h.filter != "grep" && h.filter != "read-numbered" && h.filter != "smart-truncate"));
        assert_eq!(body["messages"][0]["content"], diff);
        assert_eq!(body["messages"][1]["content"], grep_out);
        assert_eq!(body["messages"][2]["content"], stack);
        assert_eq!(body["messages"][3]["content"], numbered);
        assert_eq!(body["messages"][4]["content"], unique);
        assert_eq!(body["messages"][5]["content"], log_with_err);
    }

    #[test]
    fn normalize_tool_result_and_read_exemption_work_across_shapes() {
        let raw = "\x1b]0;build\x07\x1b[32mprogress 10%\rprogress 50%\rprogress 100%\x1b[0m   \r\n".to_owned() + &"ok line   \r\n".repeat(30);
        let norm = normalize_tool_result(&raw);
        assert!(!norm.contains('\x1b'));
        assert!(!norm.contains("progress 10%"));
        assert!(norm.contains("progress 100%\nok line\n"));
        assert_eq!(normalize_tool_result("\x1b[31mshort\x1b[0m   "), "\x1b[31mshort\x1b[0m   ");

        let dirty_log: String = (0..25)
            .map(|i| format!("\x1b[32munique log entry #{i} with trailing spaces    \r\n"))
            .collect();
        // OpenAI Read is exempt; Bash is normalized
        let mut oai = json!({
            "messages": [
                {"role": "assistant", "tool_calls": [
                    {"id": "c_read", "function": {"name": "Read"}},
                    {"id": "c_bash", "function": {"name": "Bash"}}
                ]},
                {"role": "tool", "tool_call_id": "c_read", "content": dirty_log.clone()},
                {"role": "tool", "tool_call_id": "c_bash", "content": dirty_log.clone()},
                {"role": "tool", "content": dirty_log.clone()}
            ]
        });
        let stats = compress_messages(&mut oai, true).unwrap();
        assert_eq!(oai["messages"][1]["content"], dirty_log);
        assert_eq!(oai["messages"][2]["content"], normalize_tool_result(&dirty_log));
        assert_eq!(oai["messages"][3]["content"], dirty_log);
        assert!(stats.hits.iter().any(|h| h.filter == "normalize"));

        // Claude read_file / view exempt
        let mut claude = json!({
            "messages": [
                {"role": "assistant", "content": [
                    {"type": "tool_use", "id": "u1", "name": "read_file"},
                    {"type": "tool_use", "id": "u2", "name": "Bash"}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "u1", "content": dirty_log.clone()},
                    {"type": "tool_result", "tool_use_id": "u2", "content": dirty_log.clone()}
                ]}
            ]
        });
        let _ = compress_messages(&mut claude, true).unwrap();
        assert_eq!(claude["messages"][1]["content"][0]["content"], dirty_log);
        assert_ne!(claude["messages"][1]["content"][1]["content"], dirty_log);

        // Gemini read exempt
        let mut gemini = json!({
            "contents": [{"parts": [
                {"functionResponse": {"name": "view", "response": {"result": dirty_log.clone()}}},
                {"functionResponse": {"name": "shell", "response": {"result": dirty_log.clone()}}}
            ]}]
        });
        let _ = compress_messages(&mut gemini, true).unwrap();
        assert_eq!(gemini["contents"][0]["parts"][0]["functionResponse"]["response"]["result"], dirty_log);
        assert_ne!(gemini["contents"][0]["parts"][1]["functionResponse"]["response"]["result"], dirty_log);
    }

    #[test]
    fn compress_messages_runs_pytest_and_go_test_end_to_end() {
        let pytest_out = format!(
            "============================= test session starts ==============================\n{}\n=================================== FAILURES ===================================\n_________________________________ test_x _______________________________________\nAssertionError: expected 1 got 2{}",
            "tests/test_a.py .".repeat(30),
            "\n    assert line".repeat(20)
        );
        let mut body = json!({"messages": [{"role": "tool", "content": pytest_out}]});
        let stats = compress_messages(&mut body, true).unwrap();
        assert_eq!(stats.hits.len(), 1);
        assert_eq!(stats.hits[0].filter, "pytest");
        assert!(body["messages"][0]["content"].as_str().unwrap().contains("AssertionError: expected 1 got 2"));

        let go_stream: String = (0..15)
            .map(|i| format!("{{\"Action\":\"pass\",\"Package\":\"example.com/p\",\"Test\":\"TestPass{i}\"}}\n"))
            .collect::<String>()
            + "{\"Action\":\"output\",\"Package\":\"example.com/p\",\"Test\":\"TestBroken\",\"Output\":\"expected true, got false\\n\"}\n{\"Action\":\"fail\",\"Package\":\"example.com/p\",\"Test\":\"TestBroken\"}\n";
        let mut go_body = json!({"messages": [{"role": "tool", "content": go_stream}]});
        let gstats = compress_messages(&mut go_body, true).unwrap();
        assert_eq!(gstats.hits.len(), 1);
        assert_eq!(gstats.hits[0].filter, "go-test");
        assert!(go_body["messages"][0]["content"].as_str().unwrap().contains("expected true, got false"));
    }
}
