//! User service: polls, keeps baselines and acknowledgements, notifies, serves the clients.
use health_core::collect::{self, Memory, udisks};
use health_core::model::{Finding, Level, Snapshot};
use health_core::rules::State;
use health_core::{BUS_NAME, BUS_PATH};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Notify, RwLock};
use zbus::object_server::SignalEmitter;
use zbus::Variant as Value;

const POLL: Duration = Duration::from_secs(60);
/// A disk that never answers must not stop the monitoring of everything else.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Default)]
struct Shared {
    snapshot: Snapshot,
    state: State,
}

struct Service {
    shared: Arc<RwLock<Shared>>,
    wake: Arc<Notify>,
    force: Arc<std::sync::atomic::AtomicBool>,
}

#[zbus::interface(name = "com.krabisko.CosmicExtHealthchecker.Daemon")]
impl Service {
    async fn snapshot(&self) -> String {
        serde_json::to_string(&self.shared.read().await.snapshot).unwrap_or_default()
    }

    async fn refresh(&self) {
        self.force.store(true, std::sync::atomic::Ordering::Relaxed);
        self.wake.notify_one();
    }

    async fn acknowledge(&self, id: &str) {
        let mut shared = self.shared.write().await;
        let Some(f) = shared.snapshot.findings.iter().find(|f| f.id == id).cloned() else { return };
        shared.state.acknowledge(&f);
        save(&shared.state);
        drop(shared);
        self.wake.notify_one();
    }

    #[zbus(signal)]
    async fn snapshot_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

fn state_path() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state"));
    base.join("cosmic-ext-healthchecker/state.json")
}

fn load() -> State {
    std::fs::read(state_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Written aside and renamed, so a crash cannot leave half a file.
fn save(state: &State) {
    let path = state_path();
    let tmp = path.with_extension("tmp");
    let result = std::fs::create_dir_all(path.parent().expect("state path has a parent"))
        .and_then(|()| std::fs::write(&tmp, serde_json::to_vec(state)?))
        .and_then(|()| std::fs::rename(&tmp, &path));
    if let Err(e) = result {
        eprintln!("cannot save state: {e}");
    }
}

/// Findings not yet notified, or worse than when they were.
fn unnotified(state: &State, findings: &[Finding]) -> Vec<Finding> {
    findings.iter().filter(|f| !f.acked && state.notified.get(&f.id).is_none_or(|&(level, value)| f.level > level || f.value > value)).cloned().collect()
}

fn mark_notified(state: &mut State, sent: &[Finding]) {
    for f in sent {
        state.notified.insert(f.id.clone(), (f.level, f.value));
    }
}

/// True when the notification service took it.
async fn notify(bus: &zbus::Connection, fresh: &[Finding]) -> bool {
    let Some(first) = fresh.first() else { return false };
    let summary = if fresh.len() == 1 { first.title.clone() } else { format!("{} health problems", fresh.len()) };
    let body = if fresh.len() == 1 { first.advice.clone() } else { fresh.iter().map(|f| f.title.as_str()).collect::<Vec<_>>().join("\n") };
    let urgency: u8 = if fresh.iter().any(|f| f.level == Level::Critical) { 2 } else { 1 };
    let hints = HashMap::from([("urgency", Value::from(urgency)), ("desktop-entry", Value::from(health_core::APP_ID))]);
    let args = ("Health Checker", 0u32, "drive-harddisk-symbolic", summary.as_str(), body.as_str(), Vec::<&str>::new(), hints, -1i32);
    let sent = bus.call_method(Some("org.freedesktop.Notifications"), "/org/freedesktop/Notifications", Some("org.freedesktop.Notifications"), "Notify", &args).await;
    if let Err(e) = &sent {
        eprintln!("notification failed, will retry: {e}");
    }
    sent.is_ok()
}

#[tokio::main]
async fn main() -> zbus::Result<()> {
    let shared = Arc::new(RwLock::new(Shared { state: load(), snapshot: Snapshot { schema: health_core::SCHEMA, ..Default::default() } }));
    let wake = Arc::new(Notify::new());
    let force = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let system = zbus::connection::Builder::system().method_timeout(CALL_TIMEOUT).build().await?;
    let session = zbus::connection::Builder::session()
        .serve_at(BUS_PATH, Service { shared: shared.clone(), wake: wake.clone(), force: force.clone() })
        .name(BUS_NAME)
        .method_timeout(CALL_TIMEOUT)
        .build()
        .await?;
    let mut memory = Memory::default();
    loop {
        udisks::refresh(&system, force.swap(false, std::sync::atomic::Ordering::Relaxed)).await;
        {
            let mut guard = shared.write().await;
            let Shared { snapshot, state } = &mut *guard;
            *snapshot = collect::snapshot(&system, &session, state, &mut memory).await;
            let fresh = unnotified(state, &snapshot.findings);
            drop(guard);
            // Marked only once delivered; the notification service may start after us.
            let delivered = notify(&session, &fresh).await;
            let mut guard = shared.write().await;
            if delivered {
                mark_notified(&mut guard.state, &fresh);
            }
            save(&guard.state);
        }
        let emitter = SignalEmitter::new(&session, BUS_PATH)?;
        Service::snapshot_changed(&emitter).await?;
        tokio::select! {
            () = wake.notified() => {}
            () = tokio::time::sleep(POLL) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use health_core::rules::finding;

    #[test]
    fn a_finding_notifies_again_when_it_worsens_or_its_counter_grows() {
        let mut state = State::default();
        let mut f = vec![finding("a", "b", Level::Attention, "t".into(), "", 738)];
        // not marked: a failed delivery stays pending
        assert_eq!(unnotified(&state, &f).len(), 1);
        assert_eq!(unnotified(&state, &f).len(), 1);
        mark_notified(&mut state, &f);
        assert!(unnotified(&state, &f).is_empty());
        f[0].value = 900;
        assert_eq!(unnotified(&state, &f).len(), 1);
        mark_notified(&mut state, &f);
        f[0].level = Level::Critical;
        assert_eq!(unnotified(&state, &f).len(), 1);
    }
}
