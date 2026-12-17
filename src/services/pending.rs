//! In-flight request tracker for the Usage page live view.
//! Upstream: src/lib/db/repos/usageRepo.js trackPendingRequest / getActiveRequests.
//! A `PendingGuard` counts one request from creation until drop; wrapping it into the response
//! body keeps streaming requests "active" until the last chunk is sent.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Upstream PENDING_IDLE_TIMEOUT_MS: a stuck request stops showing after this long.
const PENDING_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Upstream errorProvider window.
const ERROR_WINDOW: Duration = Duration::from_secs(10);

fn activity_tx() -> &'static tokio::sync::broadcast::Sender<()> {
    static TX: std::sync::OnceLock<tokio::sync::broadcast::Sender<()>> =
        std::sync::OnceLock::new();
    TX.get_or_init(|| tokio::sync::broadcast::channel(32).0)
}

pub fn subscribe_activity() -> tokio::sync::broadcast::Receiver<()> {
    activity_tx().subscribe()
}

pub fn active_providers() -> Vec<String> {
    let s = state().lock().unwrap_or_else(|e| e.into_inner());
    let mut providers: Vec<String> = s
        .live
        .values()
        .filter(|e| e.started.elapsed() < PENDING_TIMEOUT && !e.provider.is_empty())
        .map(|e| e.provider.clone())
        .collect();
    providers.sort();
    providers.dedup();
    providers
}

struct Entry {
    connection_id: String,
    model: String,
    provider: String,
    started: Instant,
}

#[derive(Default)]
struct State {
    next: u64,
    live: HashMap<u64, Entry>,
    last_error: Option<(String, Instant)>,
}

fn state() -> &'static Mutex<State> {
    static S: std::sync::OnceLock<Mutex<State>> = std::sync::OnceLock::new();
    S.get_or_init(Default::default)
}

pub struct PendingGuard {
    id: u64,
    provider: String,
    error: bool,
}

impl PendingGuard {
    /// Mark the request as failed so the topology flashes the provider (upstream lastErrorProvider).
    pub fn fail(&mut self) {
        self.error = true;
    }
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        let notify_activity = if let Ok(mut s) = state().lock() {
            s.live.remove(&self.id);
            if self.error && !self.provider.is_empty() {
                s.last_error = Some((self.provider.to_lowercase(), Instant::now()));
            }
            !self.provider.is_empty()
                && !s
                    .live
                    .values()
                    .any(|e| e.started.elapsed() < PENDING_TIMEOUT && e.provider == self.provider)
        } else {
            false
        };
        if notify_activity {
            let _ = activity_tx().send(());
        }
    }
}

pub fn start(connection_id: &str, model: &str, provider: &str) -> PendingGuard {
    let (id, notify_activity) = {
        let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
        let first_for_provider = !provider.is_empty()
            && !s
                .live
                .values()
                .any(|e| e.started.elapsed() < PENDING_TIMEOUT && e.provider == provider);
        s.next += 1;
        let id = s.next;
        s.live.insert(
            id,
            Entry {
                connection_id: connection_id.into(),
                model: model.into(),
                provider: provider.into(),
                started: Instant::now(),
            },
        );
        (id, first_for_provider)
    };
    if notify_activity {
        let _ = activity_tx().send(());
    }
    PendingGuard {
        id,
        provider: provider.into(),
        error: false,
    }
}

/// `(activeRequests, pending, errorProvider)` in upstream's shapes. `names` maps connectionId -> account.
pub fn snapshot(names: &HashMap<String, String>) -> (Value, Value, Value) {
    let s = state().lock().unwrap_or_else(|e| e.into_inner());
    let mut by_account: HashMap<(String, String, String), u64> = HashMap::new();
    let mut by_model: serde_json::Map<String, Value> = serde_json::Map::new();
    let mut pending_acc: serde_json::Map<String, Value> = serde_json::Map::new();
    for e in s.live.values().filter(|e| e.started.elapsed() < PENDING_TIMEOUT) {
        let key = format!("{} ({})", e.model, e.provider);
        *by_account.entry((e.connection_id.clone(), e.model.clone(), e.provider.clone())).or_default() += 1;
        let n = by_model.get(&key).and_then(Value::as_u64).unwrap_or(0) + 1;
        by_model.insert(key.clone(), json!(n));
        if !e.connection_id.is_empty() {
            let acc = pending_acc.entry(e.connection_id.clone()).or_insert_with(|| json!({}));
            let n = acc[&key].as_u64().unwrap_or(0) + 1;
            acc[&key] = json!(n);
        }
    }
    let mut active: Vec<Value> = by_account
        .into_iter()
        .map(|((cid, model, provider), count)| {
            let account = names.get(&cid).cloned().unwrap_or_else(|| format!("Account {cid}..."));
            json!({"model": model, "provider": provider, "account": account, "count": count})
        })
        .collect();
    active.sort_by(|a, b| a["model"].as_str().cmp(&b["model"].as_str()));
    let err = s
        .last_error
        .as_ref()
        .filter(|(_, at)| at.elapsed() < ERROR_WINDOW)
        .map(|(p, _)| json!(p))
        .unwrap_or(json!(""));
    (json!(active), json!({"byModel": by_model, "byAccount": pending_acc}), err)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guard_tracks_lifetime_and_errors() {
        let names = HashMap::from([("zz-pending-conn".to_string(), "a@b.c".to_string())]);
        let mut g = start("zz-pending-conn", "claude-opus-5-5", "zz-test-prov");
        let (active, pending, _) = snapshot(&names);
        assert!(active.as_array().unwrap().iter().any(|a| a["account"] == "a@b.c" && a["count"] == 1 && a["provider"] == "zz-test-prov"));
        assert_eq!(pending["byAccount"]["zz-pending-conn"]["claude-opus-5-5 (zz-test-prov)"], 1);
        g.fail();
        drop(g);
        let (active, _, err) = snapshot(&names);
        assert!(!active.as_array().unwrap().iter().any(|a| a["account"] == "a@b.c"));
        assert_eq!(err, "zz-test-prov");
    }

    #[test]
    fn active_providers_and_activity_events_track_transitions() {
        let mut rx = subscribe_activity();
        while rx.try_recv().is_ok() {}
        let g1 = start("conn-a", "m1", "zz-act-prov");
        assert!(rx.try_recv().is_ok());
        assert!(active_providers().contains(&"zz-act-prov".to_string()));
        while rx.try_recv().is_ok() {}
        let g2 = start("conn-b", "m1", "zz-act-prov");
        assert!(active_providers().contains(&"zz-act-prov".to_string()));
        drop(g1);
        assert!(active_providers().contains(&"zz-act-prov".to_string()));
        while rx.try_recv().is_ok() {}
        drop(g2);
        assert!(rx.try_recv().is_ok());
        assert!(!active_providers().contains(&"zz-act-prov".to_string()));
    }
}
