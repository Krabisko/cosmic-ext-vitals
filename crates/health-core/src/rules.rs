//! Verdict rules. Thresholds are our defaults, not vendor limits.
use crate::model::{DriveKind, Finding, Level};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const HDD_TEMP: (i64, i64) = (50, 60);
pub const SSD_TEMP: (i64, i64) = (70, 80);
pub const NVME_WEAR_ATTENTION: u64 = 90;
pub const FS_PERCENT: (u64, u64) = (90, 95);
/// A large filesystem with this much free is fine whatever the percentage says.
pub const FS_ROOMY_BYTES: u64 = 100 << 30;

/// What survives a restart of the daemon.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct State {
    /// Counter values seen first, or at the last acknowledgement.
    pub baselines: BTreeMap<String, u64>,
    /// Finding id to the level and value the user acknowledged.
    pub acks: BTreeMap<String, (Level, u64)>,
    /// Finding id to the level and value last notified.
    pub notified: BTreeMap<String, (Level, u64)>,
    /// Temperature findings that are still latched, for hysteresis.
    pub hot: BTreeMap<String, Level>,
}

impl State {
    /// True when a cumulative counter is above its baseline.
    pub fn grew(&mut self, key: &str, value: u64) -> bool {
        let base = self.baselines.entry(key.to_string()).or_insert(value);
        // A counter that went down was reset or the part replaced.
        *base = (*base).min(value);
        value > *base
    }

    pub fn acknowledge(&mut self, finding: &Finding) {
        self.acks.insert(finding.id.clone(), (finding.level, finding.value));
    }

    /// Forget cleared findings, so that they alert again when they return.
    /// Ids starting with an `unread` prefix are kept: their source could not be checked.
    pub fn prune(&mut self, findings: &[Finding], unread: &[String]) {
        let keep = |id: &String| findings.iter().any(|f| &f.id == id) || unread.iter().any(|p| id.starts_with(p.as_str()));
        self.acks.retain(|id, _| keep(id));
        // A counter that fell takes its acknowledgement down with it.
        for f in findings {
            if let Some(ack) = self.acks.get_mut(&f.id) {
                ack.1 = ack.1.min(f.value);
            }
        }
        self.notified.retain(|id, _| keep(id));
    }

    pub fn is_acked(&self, f: &Finding) -> bool {
        self.acks.get(&f.id).is_some_and(|&(level, value)| f.level <= level && f.value <= value)
    }
}

pub fn finding(component: &str, key: &str, level: Level, title: String, advice: &str, value: u64) -> Finding {
    Finding { id: format!("{component}:{key}"), component: component.into(), level, title, advice: advice.into(), value, acked: false }
}

/// A temperature finding clears only after the part cools this far below the limit.
const HYSTERESIS: i64 = 5;

pub fn temperature(component: &str, temp: i64, (attention, critical): (i64, i64), state: &mut State, out: &mut Vec<Finding>) {
    let latched = state.hot.get(component).copied();
    let level = if temp >= critical || (latched == Some(Level::Critical) && temp > critical - HYSTERESIS) {
        Level::Critical
    } else if temp >= attention || (latched.is_some() && temp > attention - HYSTERESIS) {
        Level::Attention
    } else {
        state.hot.remove(component);
        return;
    };
    state.hot.insert(component.to_string(), level);
    // The value stays 0 so that one acknowledgement is not undone by a single degree.
    out.push(finding(component, "temperature", level, format!("Temperature {temp} °C"), "Improve airflow around the part.", 0));
}

#[derive(Debug, Default)]
pub struct Nvme {
    pub critical_warnings: Vec<String>,
    pub avail_spare: Option<u64>,
    pub spare_threshold: Option<u64>,
    pub percent_used: Option<u64>,
    pub media_errors: Option<u64>,
    pub temp_c: Option<i64>,
    /// Warning and critical temperatures reported by the drive itself.
    pub limits_c: Option<(i64, i64)>,
}

pub fn nvme(id: &str, n: &Nvme, state: &mut State) -> Vec<Finding> {
    let mut out = Vec::new();
    for w in &n.critical_warnings {
        if w != "temperature" {
            out.push(finding(id, &format!("warning-{w}"), Level::Critical, format!("Drive reports a critical warning: {w}"), "Back up now and plan to replace the drive.", 0));
        }
    }
    if let (Some(spare), Some(threshold)) = (n.avail_spare, n.spare_threshold)
        && spare < threshold
    {
        out.push(finding(id, "spare", Level::Critical, format!("Spare capacity {spare} % is below {threshold} %"), "Back up and replace the drive.", 100 - spare.min(100)));
    }
    if let Some(used) = n.percent_used
        && used >= NVME_WEAR_ATTENTION
    {
        out.push(finding(id, "wear", Level::Attention, format!("{used} % of rated endurance used"), "Plan a replacement.", used));
    }
    if let Some(errors) = n.media_errors {
        let grew = state.grew(&format!("{id}:media"), errors);
        if errors > 0 {
            let level = if grew { Level::Critical } else { Level::Attention };
            out.push(finding(id, "media", level, format!("Media errors: {errors}"), "Check your backups.", errors));
        }
    }
    if let Some(t) = n.temp_c {
        // The drive's own limits; the fallback matches common consumer drives.
        temperature(id, t, n.limits_c.unwrap_or((80, 85)), state, &mut out);
    }
    // The drive may warn below our limits, or with no temperature at all.
    if n.critical_warnings.iter().any(|w| w == "temperature") && !out.iter().any(|f| f.id.ends_with(":temperature")) {
        out.push(finding(id, "temperature", Level::Attention, "Drive reports a temperature warning".into(), "Improve airflow around the part.", 0));
    }
    out
}

#[derive(Debug, Clone, Default)]
pub struct Attribute {
    pub id: u8,
    pub name: String,
    pub flags: u16,
    pub value: i32,
    pub worst: i32,
    pub threshold: i32,
    pub pretty: i64,
    pub unit: i32,
}

#[derive(Debug, Default)]
pub struct Ata {
    pub failing: bool,
    pub temp_c: Option<i64>,
    pub attributes: Vec<Attribute>,
}

/// Seagate packs three 16-bit counts into command-timeout; the lowest is the count.
pub fn counter(a: &Attribute) -> u64 {
    let raw = a.pretty.max(0) as u64;
    if a.id == 188 { raw & 0xffff } else { raw }
}

pub fn ata(id: &str, kind: DriveKind, d: &Ata, state: &mut State) -> Vec<Finding> {
    let mut out = Vec::new();
    if d.failing {
        out.push(finding(id, "smart-failing", Level::Critical, "Drive says it is failing".into(), "Back up now and replace the drive.", 0));
    }
    for a in &d.attributes {
        if a.threshold > 0 && a.value > 0 && a.value <= a.threshold {
            let level = if a.flags & 1 != 0 { Level::Critical } else { Level::Attention };
            out.push(finding(id, &format!("threshold-{}", a.id), level, format!("{} is at its threshold", a.name), "Back up and plan a replacement.", 0));
        }
        // unit 0 means libatasmart could not decode the value
        if a.unit == 0 {
            continue;
        }
        let (label, advice, on_growth) = match a.id {
            5 => ("Reallocated sectors", "Back up; replace the drive if the count keeps rising.", Level::Critical),
            184 => ("End-to-end errors", "Back up and plan a replacement.", Level::Critical),
            187 => ("Uncorrectable errors", "Check your backups.", Level::Critical),
            197 => ("Pending sectors", "Back up; run a long self-test.", Level::Critical),
            198 => ("Offline uncorrectable sectors", "Back up and plan a replacement.", Level::Critical),
            188 => ("Command timeouts", "Check the SATA cable and power.", Level::Attention),
            199 => ("Cable (CRC) errors", "Check or replace the SATA cable.", Level::Attention),
            _ => continue,
        };
        let n = counter(a);
        let grew = state.grew(&format!("{id}:{}", a.id), n);
        // Timeouts and a few CRC errors are normal history; only growth or a large total matters.
        let old_counts = match a.id {
            188 => false,
            199 => n >= 100,
            _ => n > 0,
        };
        if grew || old_counts {
            let level = if grew { on_growth } else { Level::Attention };
            out.push(finding(id, &a.id.to_string(), level, format!("{label}: {n}"), advice, n));
        }
    }
    if let Some(t) = d.temp_c {
        temperature(id, t, if kind == DriveKind::Hdd { HDD_TEMP } else { SSD_TEMP }, state, &mut out);
    }
    out
}

/// The result of the drive's last self-test, as UDisks words it for ATA and NVMe.
pub fn self_test(id: &str, status: &str) -> Option<Finding> {
    let failed = status.starts_with("error") || status.starts_with("fatal") || status.ends_with("seg_fail");
    failed.then(|| finding(id, "self-test", Level::Critical, format!("Last self-test failed: {status}"), "Back up now and plan to replace the drive.", 0))
}

pub fn filesystem(mount: &str, total: u64, free: u64) -> (u64, Option<Finding>) {
    if total == 0 {
        return (0, None);
    }
    let used = (total - free.min(total)) * 100 / total;
    let level = match used {
        _ if free >= FS_ROOMY_BYTES => None,
        u if u >= FS_PERCENT.1 => Some(Level::Critical),
        u if u >= FS_PERCENT.0 => Some(Level::Attention),
        _ => None,
    };
    let f = level.map(|l| finding(&format!("fs:{mount}"), "space", l, format!("{mount} is {used} % full"), "Free up some space.", 0));
    (used, f)
}

/// Worst level that still counts: acknowledged findings are ignored.
pub fn overall<'a>(findings: impl IntoIterator<Item = &'a Finding>, anything_known: bool) -> Level {
    let worst = findings.into_iter().filter(|f| !f.acked).map(|f| f.level).max();
    worst.unwrap_or(if anything_known { Level::Ok } else { Level::Unknown })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attr(id: u8, pretty: i64) -> Attribute {
        Attribute { id, name: format!("attr-{id}"), value: 100, pretty, unit: 1, ..Default::default() }
    }

    /// Values taken from a real, healthy-flagged Seagate with cable errors.
    #[test]
    fn cable_errors_are_attention_not_critical() {
        let d = Ata { attributes: vec![attr(5, 0), attr(188, 1017922781421), attr(197, 0), attr(199, 738)], temp_c: Some(26), ..Default::default() };
        let mut state = State::default();
        let f = ata("d", DriveKind::Hdd, &d, &mut state);
        assert_eq!(f.len(), 1);
        assert_eq!((f[0].level, f[0].value), (Level::Attention, 738));
        assert_eq!(counter(&d.attributes[1]), 237);
    }

    #[test]
    fn growth_is_critical_and_beats_an_acknowledgement() {
        let mut state = State::default();
        let run = |n, s: &mut State| ata("d", DriveKind::Hdd, &Ata { attributes: vec![attr(197, n)], ..Default::default() }, s);
        let first = run(1, &mut state);
        assert_eq!(first[0].level, Level::Attention);
        state.acknowledge(&first[0]);
        let again = run(1, &mut state);
        assert!(state.is_acked(&again[0]));
        let worse = run(2, &mut state);
        assert_eq!(worse[0].level, Level::Critical);
        assert!(!state.is_acked(&worse[0]));
    }

    #[test]
    fn acknowledged_findings_do_not_count() {
        let mut f = finding("d", "k", Level::Critical, "t".into(), "", 1);
        assert_eq!(overall([&f], true), Level::Critical);
        f.acked = true;
        assert_eq!(overall([&f], true), Level::Ok);
        assert_eq!(overall([], false), Level::Unknown);
    }

    #[test]
    fn nvme_healthy_and_low_spare() {
        let mut n = Nvme { avail_spare: Some(10), spare_threshold: Some(10), percent_used: Some(2), media_errors: Some(0), temp_c: Some(33), limits_c: Some((81, 85)), ..Default::default() };
        assert!(nvme("n", &n, &mut State::default()).is_empty());
        n.avail_spare = Some(9);
        assert_eq!(nvme("n", &n, &mut State::default())[0].level, Level::Critical);
    }

    #[test]
    fn temperature_has_hysteresis() {
        let mut state = State::default();
        let mut at = |t| {
            let mut out = Vec::new();
            temperature("d", t, HDD_TEMP, &mut state, &mut out);
            out.first().map(|f| f.level)
        };
        assert_eq!(at(49), None);
        assert_eq!(at(50), Some(Level::Attention));
        assert_eq!(at(46), Some(Level::Attention));
        assert_eq!(at(45), None);
    }

    #[test]
    fn an_acknowledgement_ends_when_the_finding_clears() {
        let mut state = State::default();
        let f = finding("fs:/", "space", Level::Critical, "t".into(), "", 0);
        state.acknowledge(&f);
        state.prune(&[], &["fs:".into()]);
        assert!(state.is_acked(&f), "an unread source must not drop it");
        state.prune(&[], &[]);
        assert!(!state.is_acked(&f));
    }

    #[test]
    fn roomy_filesystem_is_not_an_alarm() {
        assert!(filesystem("/big", 4000 << 30, 150 << 30).1.is_none());
        assert_eq!(filesystem("/", 100 << 30, 4 << 30).1.unwrap().level, Level::Critical);
    }
}
