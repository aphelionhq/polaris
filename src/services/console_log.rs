//! Recent log lines for the dashboard Console Log page.
//! Our dashboard is built from 9router-pro, which wants plain strings and reads the level from the icon
//! (`src/lib/logLineParse.js`). 9router v0.6.5 sends `{line, level}` instead, and that page would crash here.
//! Kept in memory only. A restart clears it.

use std::collections::VecDeque;
use std::fmt::Write;
use std::sync::{LazyLock, Mutex};

use serde_json::{Value, json};
use tokio::sync::broadcast;
use tracing::field::{Field, Visit};

const MAX_LINES: usize = 200;

struct Buffer {
    lines: VecDeque<Value>,
    events: broadcast::Sender<Value>,
}

static BUFFER: LazyLock<Mutex<Buffer>> =
    LazyLock::new(|| Mutex::new(Buffer { lines: VecDeque::new(), events: broadcast::channel(256).0 }));

fn buffer() -> std::sync::MutexGuard<'static, Buffer> {
    BUFFER.lock().unwrap_or_else(|e| e.into_inner())
}

fn push(line: String) {
    let entry = Value::String(line);
    let mut buffer = buffer();
    if buffer.lines.len() == MAX_LINES {
        buffer.lines.pop_front();
    }
    buffer.lines.push_back(entry.clone());
    let _ = buffer.events.send(json!({ "type": "line", "line": entry }));
}

pub fn lines() -> Vec<Value> {
    buffer().lines.iter().cloned().collect()
}

pub fn clear() {
    let mut buffer = buffer();
    buffer.lines.clear();
    let _ = buffer.events.send(json!({ "type": "clear" }));
}

/// Current lines and every later event, taken under one lock so none is lost or repeated.
pub fn subscribe() -> (Vec<Value>, broadcast::Receiver<Value>) {
    let buffer = buffer();
    (buffer.lines.iter().cloned().collect(), buffer.events.subscribe())
}

#[derive(Default)]
struct Message {
    text: String,
    fields: String,
}

impl Visit for Message {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.record_debug(field, &format_args!("{value}"));
    }
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let _ = if field.name() == "message" { write!(self.text, "{value:?}") } else { write!(self.fields, " {}={value:?}", field.name()) };
    }
}

/// Copies events that pass the log filter into the buffer.
pub struct ConsoleLayer;

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for ConsoleLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        let mut message = Message::default();
        event.record(&mut message);
        let meta = event.metadata();
        let icon = match *meta.level() {
            tracing::Level::ERROR => "❌",
            tracing::Level::WARN => "⚠️",
            tracing::Level::INFO => "ℹ️",
            _ => "🔍",
        };
        let target = meta.target().rsplit("::").next().unwrap_or("polaris").to_uppercase();
        push(format!("[{}] {icon} [{target}] {}{}", chrono::Utc::now().format("%H:%M:%S"), message.text, message.fields));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::layer::SubscriberExt;

    #[test]
    fn events_keep_their_level_and_reach_subscribers() {
        let (_, mut events) = subscribe();
        tracing::subscriber::with_default(tracing_subscriber::registry().with(ConsoleLayer), || {
            tracing::warn!(target: "polaris::codex", attempt = 2, "retrying {}", "console-log-test");
        });
        let entry = lines().into_iter().find(|e| e.as_str().unwrap().contains("console-log-test")).unwrap();
        assert!(entry.as_str().unwrap().ends_with("] ⚠️ [CODEX] retrying console-log-test attempt=2"));
        assert!(std::iter::from_fn(|| events.try_recv().ok()).any(|e| e["type"] == "line" && e["line"] == entry));
        for i in 0..MAX_LINES + 5 { push(i.to_string()); }
        assert_eq!(lines().len(), MAX_LINES);
        clear();
        assert!(!lines().iter().any(|e| e.as_str().unwrap().contains("console-log-test")));
    }
}
