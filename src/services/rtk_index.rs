// RTK port: compress tool_result content in LLM request bodies.
// Applied in chatCore on the source-format body (cursor) or translated body (all others).

use serde_json::Value;

use crate::services::rtk_apply_filter::safe_apply;
use crate::services::rtk_autodetect::auto_detect_filter;

use crate::services::rtk_constants::{RAW_CAP, MIN_COMPRESS_SIZE};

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
            match obj.get_mut("output") {
                Some(Value::String(s)) => {
                    *s = compress_text(s, &mut stats, "openai-responses-string");
                }
                Some(Value::Array(parts)) => {
                    for part in parts.iter_mut() {
                        if part.get("type").and_then(Value::as_str) == Some("input_text")
                            && let Some(Value::String(s)) = part.get_mut("text")
                        {
                            *s = compress_text(s, &mut stats, "openai-responses-array");
                        }
                    }
                }
                _ => {}
            }
            continue;
        }

        if obj.get("role").and_then(Value::as_str) == Some("tool") {
            match obj.get_mut("content") {
                Some(Value::String(s)) => {
                    *s = compress_text(s, &mut stats, "openai-tool");
                }
                Some(Value::Array(parts)) => {
                    for part in parts.iter_mut() {
                        if part.get("type").and_then(Value::as_str) == Some("text")
                            && let Some(Value::String(s)) = part.get_mut("text")
                        {
                            *s = compress_text(s, &mut stats, "openai-tool-array");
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
                match block.get_mut("content") {
                    Some(Value::String(s)) => {
                        *s = compress_text(s, &mut stats, "claude-string");
                    }
                    Some(Value::Array(parts)) => {
                        for part in parts.iter_mut() {
                            if part.get("type").and_then(Value::as_str) == Some("text")
                                && let Some(Value::String(s)) = part.get_mut("text")
                            {
                                *s = compress_text(s, &mut stats, "claude-array");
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
            if let Some(response) = part.pointer_mut("/functionResponse/response") {
                compress_gemini_response(response, &mut stats, 0);
            }
        }
    }
    stats
}

fn compress_gemini_response(value: &mut Value, stats: &mut RtkStats, depth: usize) {
    if depth > TOOL_OUTPUT_MAX_DEPTH { return; }
    match value {
        // Valid serialized JSON is a structured payload, not plain tool text: leave it intact.
        Value::String(s) => {
            if serde_json::from_str::<Value>(s).is_err() {
                *s = compress_text(s, stats, "gemini-tool-result");
            }
        }
        Value::Object(obj) => {
            // Preserve error traces regardless of where they appear in the response.
            if obj.contains_key("error") || obj.get("status").and_then(Value::as_str) == Some("error") || obj.get("is_error").and_then(Value::as_bool) == Some(true) {
                return;
            }
            for key in ["result", "output", "content", "text"] {
                if let Some(child) = obj.get_mut(key) { compress_gemini_response(child, stats, depth + 1); }
            }
        }
        Value::Array(items) => for item in items.iter_mut() { compress_gemini_response(item, stats, depth + 1); },
        _ => {}
    }
}

fn compress_kiro_format(body: &mut Value) -> RtkStats {
    let mut stats = RtkStats::default();
    let Some(state) = body.get_mut("conversationState").and_then(Value::as_object_mut) else {
        return stats;
    };

    if let Some(Value::Array(hist)) = state.get_mut("history") {
        for msg in hist.iter_mut() {
            compress_kiro_msg(msg, &mut stats);
        }
    }
    if let Some(curr) = state.get_mut("currentMessage") {
        compress_kiro_msg(curr, &mut stats);
    }
    stats
}

fn compress_kiro_msg(msg: &mut Value, stats: &mut RtkStats) {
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
        if let Some(Value::Array(content)) = tr.get_mut("content") {
            for part in content.iter_mut() {
                if let Some(Value::String(s)) = part.get_mut("text") {
                    *s = compress_text(s, stats, "kiro-tool-result");
                }
            }
        }
    }
}

fn compress_text(text: &str, stats: &mut RtkStats, _shape: &'static str) -> String {
    let bytes_in = text.len();
    stats.bytes_before += bytes_in;

    if !(MIN_COMPRESS_SIZE..=RAW_CAP).contains(&bytes_in) {
        stats.bytes_after += bytes_in;
        return text.to_owned();
    }

    let Some(kind) = auto_detect_filter(text) else {
        stats.bytes_after += bytes_in;
        return text.to_owned();
    };

    let out = safe_apply(Some(kind.filter_fn()), kind.name(), text);
    if out.is_empty() || out.len() >= bytes_in {
        stats.bytes_after += bytes_in;
        return text.to_owned();
    }

    stats.bytes_after += out.len();
    stats.hits.push(RtkHit {
        filter: kind.name(),
    });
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

    fn git_diff_fixture() -> String {
        let mut out = String::from("diff --git a/src/big.rs b/src/big.rs\nindex 1111111..2222222 100644\n--- a/src/big.rs\n+++ b/src/big.rs\n@@ -1,600 +1,600 @@\n");
        for i in 0..600 {
            out.push_str(&format!("-old line {i} repeated content for compression parity\n"));
            out.push_str(&format!("+new line {i} repeated content for compression parity\n"));
        }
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
    fn compresses_native_and_enveloped_gemini_git_diff_tool_outputs() {
        let diff = git_diff_fixture();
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
}
