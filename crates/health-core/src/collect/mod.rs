pub mod system;
pub mod udisks;

use crate::model::{Finding, Level, Snapshot};
use crate::rules::{self, State};

/// Readings that must persist across cycles before they count.
#[derive(Default)]
pub struct Memory {
    pub cpu_hot_samples: u32,
    pub cpu_sampled: u64,
    pub throttle_count: Option<u64>,
    pub oom_kills: Option<u64>,
    pub read_only_seen: std::collections::BTreeSet<String>,
    /// One-off events (OOM kill, throttling) with the time until which they stay visible.
    pub events: std::collections::BTreeMap<String, (Finding, u64)>,
}

/// How long an event stays on screen after it last happened.
const EVENT_SECS: u64 = 24 * 3600;

impl Memory {
    pub fn record(&mut self, event: Finding) {
        self.events.insert(event.id.clone(), (event, crate::now() + EVENT_SECS));
    }
}

pub async fn snapshot(system_bus: &zbus::Connection, session_bus: &zbus::Connection, state: &mut State, memory: &mut Memory) -> Snapshot {
    let mut snap = Snapshot { schema: crate::SCHEMA, taken_at: crate::now(), ..Default::default() };
    match udisks::collect(system_bus, state).await {
        Ok((drives, findings)) => (snap.drives, snap.findings) = (drives, findings),
        Err(e) => {
            snap.unread.push("drive:".into());
            snap.system.push(crate::model::Item { label: "Drives".into(), value: format!("UDisks2 unavailable: {e}"), level: Level::Unknown });
        }
    }
    // A drive without data this time has not been checked.
    snap.unread.extend(snap.drives.iter().filter(|d| d.updated == 0 || d.attributes.is_empty()).map(|d| format!("{}:", d.id)));
    system::collect(&mut snap, memory);
    system::failed_units(&mut snap, system_bus, "system").await;
    system::failed_units(&mut snap, session_bus, "user").await;
    let now = crate::now();
    memory.events.retain(|_, (_, until)| *until > now);
    snap.findings.extend(memory.events.values().map(|(f, _)| f.clone()));
    state.prune(&snap.findings, &snap.unread);
    for f in &mut snap.findings {
        f.acked = state.is_acked(f);
    }
    snap.findings.sort_by(|a, b| (a.acked, b.level, &a.id).cmp(&(b.acked, a.level, &b.id)));
    for d in &mut snap.drives {
        let own = snap.findings.iter().filter(|f| f.component == d.id);
        d.level = rules::overall(own, d.updated > 0 && !d.attributes.is_empty());
    }
    let known = snap.drives.iter().any(|d| d.level != Level::Unknown);
    snap.overall = rules::overall(&snap.findings, known);
    snap
}
