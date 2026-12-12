use serde_json::{Map, Value, json};

pub const DEFAULT_CALL_SOURCE: &str = "vibe_code";

pub fn prepare(body: &mut Value) {
    let Some(obj) = body.as_object_mut() else {
        return;
    };
    let existing = obj
        .get("metadata")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let has_call_source = existing
        .get("call_source")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());
    let mut merged: Map<String, Value> = existing;
    if !has_call_source {
        merged.insert("call_source".into(), json!(DEFAULT_CALL_SOURCE));
    }
    obj.insert("metadata".into(), Value::Object(merged));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injects_default_call_source_without_clobbering_explicit_or_sibling_keys() {
        let mut bare = json!({ "model": "mistral-large-latest" });
        prepare(&mut bare);
        assert_eq!(bare["metadata"]["call_source"], "vibe_code");

        let mut merged = json!({ "metadata": { "trace_id": "abc", "call_source": "" } });
        prepare(&mut merged);
        assert_eq!(merged["metadata"]["trace_id"], "abc");
        assert_eq!(merged["metadata"]["call_source"], "vibe_code");

        let mut explicit = json!({ "metadata": { "call_source": "custom" } });
        prepare(&mut explicit);
        assert_eq!(explicit["metadata"]["call_source"], "custom");
    }
}
