//! Everything that is not a drive: filesystems, memory, CPU, sensors, services, battery.
use super::Memory;
use crate::model::{Item, Level, Sensor, Snapshot};
use crate::rules::{self, finding};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

fn read(path: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn read_number(path: impl AsRef<Path>) -> Option<i64> {
    read(path)?.parse().ok()
}

fn entries(path: &str) -> Vec<std::path::PathBuf> {
    let mut v: Vec<_> = fs::read_dir(path).into_iter().flatten().flatten().map(|e| e.path()).collect();
    v.sort();
    v
}

fn item(snap: &mut Snapshot, label: impl Into<String>, value: impl Into<String>, level: Level) {
    snap.system.push(Item { label: label.into(), value: value.into(), level });
}

pub fn collect(snap: &mut Snapshot, memory: &mut Memory) {
    filesystems(snap, memory);
    ext4(snap);
    ram(snap, memory);
    sensors(snap, memory);
    throttling(memory);
    battery(snap);
}

/// (device, mount point, type, read-only) for local filesystems, one per device.
/// Network and FUSE mounts are skipped: statvfs on a dead one hangs.
pub fn local_mounts(mountinfo: &str) -> Vec<(String, String, String, bool)> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for line in mountinfo.lines() {
        let Some((left, right)) = line.split_once(" - ") else { continue };
        let left: Vec<_> = left.split(' ').collect();
        let right: Vec<_> = right.split(' ').collect();
        let (Some(mount), Some(options), Some(kind), Some(device)) = (left.get(4), left.get(5), right.first(), right.get(1)) else { continue };
        if !matches!(*kind, "ext4" | "ext3" | "ext2" | "btrfs" | "xfs" | "vfat" | "f2fs" | "zfs") || !seen.insert(device.to_string()) {
            continue;
        }
        // After an error the kernel changes the superblock options (after " - "), not the mount's own.
        let superblock = right.get(2).copied().unwrap_or_default();
        let read_only = options.split(',').chain(superblock.split(',')).any(|o| o == "ro" || o == "emergency_ro");
        out.push((device.to_string(), mount.replace("\\040", " "), kind.to_string(), read_only));
    }
    out
}

fn size(bytes: u64) -> String {
    if bytes < 1 << 30 { format!("{} MiB", bytes >> 20) } else { format!("{} GiB", bytes >> 30) }
}

fn filesystems(snap: &mut Snapshot, memory: &mut Memory) {
    let text = read("/proc/self/mountinfo").unwrap_or_default();
    for (device, mount, _, read_only) in local_mounts(&text) {
        // Keyed by device too: another disk at the same path is not the same filesystem.
        let key = format!("{device} {mount}");
        // Mounted read-write earlier and read-only now means the kernel gave up on it.
        if !read_only {
            memory.read_only_seen.insert(key);
        } else if memory.read_only_seen.contains(&key) {
            snap.findings.push(finding(&format!("fs:{mount}"), "read-only", Level::Critical, format!("{mount} became read-only"), "Check the kernel log and your backups.", 0));
        }
        let Ok(s) = rustix::fs::statvfs(mount.as_str()) else { continue };
        let (total, free) = (s.f_blocks * s.f_frsize, s.f_bavail * s.f_frsize);
        let (used, full) = rules::filesystem(&mount, total, free);
        let level = full.as_ref().map_or(Level::Ok, |f| f.level);
        item(snap, mount, format!("{used} % used, {} free", size(free)), level);
        snap.findings.extend(full);
    }
}

fn ext4(snap: &mut Snapshot) {
    for dir in entries("/sys/fs/ext4") {
        let Some(errors) = read_number(dir.join("errors_count")).filter(|&n| n > 0) else { continue };
        let device = dir.file_name().unwrap_or_default().to_string_lossy().to_string();
        snap.findings.push(finding(&format!("ext4:{device}"), "errors", Level::Critical, format!("ext4 on {device} recorded {errors} errors"), "Run fsck and check your backups.", errors as u64));
    }
}

fn field(text: &str, key: &str) -> Option<u64> {
    text.lines().find_map(|l| l.strip_prefix(key)?.split_whitespace().next()?.parse().ok())
}

fn ram(snap: &mut Snapshot, memory: &mut Memory) {
    let info = read("/proc/meminfo").unwrap_or_default();
    let (Some(total), Some(available)) = (field(&info, "MemTotal:"), field(&info, "MemAvailable:")) else { return };
    let mut level = Level::Ok;
    // "full avg300=N": share of time in which everything stalled on memory
    let pressure = read("/proc/pressure/memory").and_then(|p| p.lines().find(|l| l.starts_with("full"))?.split("avg300=").nth(1)?.split(' ').next()?.parse::<f64>().ok());
    if pressure.is_some_and(|p| p > 10.0) {
        level = Level::Attention;
        snap.findings.push(finding("memory", "pressure", level, "Memory is under heavy pressure".into(), "Close something large or add memory.", 0));
    }
    if let Some(kills) = field(&read("/proc/vmstat").unwrap_or_default(), "oom_kill ") {
        let before = memory.oom_kills.replace(kills).unwrap_or(kills);
        if kills > before {
            memory.record(finding("memory", "oom", Level::Attention, "A process was killed for lack of memory".into(), "Check which application grew.", kills));
        }
    }
    if memory.events.contains_key("memory:oom") {
        level = Level::Attention;
    }
    item(snap, "Memory", format!("{} of {} GiB available", available >> 20, total >> 20), level);
}

/// Chips whose readings are reliable enough to raise a verdict.
fn trusted(chip: &str) -> bool {
    matches!(chip, "coretemp" | "k10temp")
}

fn sensors(snap: &mut Snapshot, memory: &mut Memory) {
    let mut hottest: Option<(i64, i64)> = None;
    for dir in entries("/sys/class/hwmon") {
        let chip = read(dir.join("name")).unwrap_or_default();
        for file in entries(&dir.to_string_lossy()) {
            let name = file.file_name().unwrap_or_default().to_string_lossy().to_string();
            let Some(stem) = name.strip_suffix("_input") else { continue };
            let Some(raw) = read_number(&file) else { continue };
            let label = read(dir.join(format!("{stem}_label"))).unwrap_or_else(|| stem.to_string());
            let value = if stem.starts_with("temp") {
                format!("{} °C", raw / 1000)
            } else if stem.starts_with("fan") {
                format!("{raw} RPM")
            } else if stem.starts_with("in") {
                format!("{:.2} V", raw as f64 / 1000.0)
            } else {
                continue;
            };
            if trusted(&chip) && stem.starts_with("temp") {
                let critical = read_number(dir.join(format!("{stem}_crit"))).filter(|&c| c > 0).unwrap_or(100_000);
                // the sensor closest to its own limit
                if hottest.is_none_or(|(t, c)| critical - raw < c - t) {
                    hottest = Some((raw, critical));
                }
            }
            snap.sensors.push(Sensor { chip: chip.clone(), label, value, trusted: trusted(&chip) || chip == "nvme" });
        }
    }
    let Some((temp, critical)) = hottest else { return };
    if temp < critical - 5000 {
        memory.cpu_hot_samples = 0;
    } else if crate::now().saturating_sub(memory.cpu_sampled) >= 55 {
        // Refresh and Ignore also run a cycle; only one sample a minute counts.
        memory.cpu_hot_samples += 1;
        memory.cpu_sampled = crate::now();
    }
    let mut level = Level::Ok;
    if memory.cpu_hot_samples >= 3 {
        level = Level::Attention;
        snap.findings.push(finding("cpu", "temperature", level, format!("CPU is at {} °C", temp / 1000), "Check the cooler and airflow.", 0));
    }
    item(snap, "CPU temperature", format!("{} °C", temp / 1000), level);
}

fn throttling(memory: &mut Memory) {
    let count: i64 = entries("/sys/devices/system/cpu").iter().filter_map(|d| read_number(d.join("thermal_throttle/core_throttle_count"))).sum();
    let before = memory.throttle_count.replace(count as u64).unwrap_or(count as u64);
    if count as u64 > before {
        memory.record(finding("cpu", "throttle", Level::Attention, "CPU has been throttling because of heat".into(), "Check the cooler and airflow.", 0));
    }
}

/// Only real system batteries; mice and headsets have scope "Device".
fn battery(snap: &mut Snapshot) {
    for dir in entries("/sys/class/power_supply") {
        if read(dir.join("type")).as_deref() != Some("Battery") || read(dir.join("scope")).as_deref() == Some("Device") {
            continue;
        }
        let ratio = |kind: &str| Some(read_number(dir.join(format!("{kind}_full")))? * 100 / read_number(dir.join(format!("{kind}_full_design")))?.max(1));
        let Some(health) = ratio("energy").or_else(|| ratio("charge")) else { continue };
        let level = if health < 70 { Level::Attention } else { Level::Ok };
        if level == Level::Attention {
            snap.findings.push(finding("battery", "capacity", level, format!("Battery holds {health} % of its design capacity"), "Plan a battery replacement.", 0));
        }
        item(snap, "Battery health", format!("{health} %"), level);
    }
}

/// systemd writes "-" as "\\x2d" in generated names, and ".service" says nothing here.
fn unit_name(unit: &str) -> String {
    unit.replace("\\x2d", "-").trim_end_matches(".service").to_string()
}

pub async fn failed_units(snap: &mut Snapshot, bus: &zbus::Connection, scope: &str) {
    type Unit = (String, String, String, String, String, String, zbus::OwnedObjectPath, u32, String, zbus::OwnedObjectPath);
    let reply = bus.call_method(Some("org.freedesktop.systemd1"), "/org/freedesktop/systemd1", Some("org.freedesktop.systemd1.Manager"), "ListUnitsFiltered", &(vec!["failed"],)).await;
    let Ok(units) = reply.and_then(|r| r.body().deserialize::<Vec<Unit>>()) else {
        snap.unread.push(format!("unit:{scope}:"));
        item(snap, format!("{scope} services"), "could not be checked", Level::Unknown);
        return;
    };
    for u in &units {
        snap.findings.push(finding(&format!("unit:{scope}:{}", u.0), "failed", Level::Attention, format!("Failed {scope} service: {}", unit_name(&u.0)), "Look at its journal.", 0));
    }
    let level = if units.is_empty() { Level::Ok } else { Level::Attention };
    item(snap, format!("{scope} services"), format!("{} failed", units.len()), level);
}

#[cfg(test)]
mod tests {
    #[test]
    fn small_free_space_is_shown_in_mib() {
        assert_eq!(super::size(600 << 20), "600 MiB");
        assert_eq!(super::size(7 << 30), "7 GiB");
    }

    #[test]
    fn unit_names_are_readable() {
        assert_eq!(super::unit_name("app-lock\\x2dafter@autostart.service"), "app-lock-after@autostart");
    }

    #[test]
    fn network_fuse_and_bind_mounts_are_skipped() {
        let text = "1 0 8:1 / / rw,relatime - ext4 /dev/a rw\n\
                    2 1 0:50 / /nas rw - nfs4 host:/x rw\n\
                    3 1 0:51 / /gone rw - fuse.sshfs x rw\n\
                    4 1 8:1 /opt /opt rw - ext4 /dev/a rw\n\
                    5 1 8:2 / /my\\040disk ro - ext4 /dev/b rw\n\
                    6 1 8:3 / /broke rw,relatime - ext4 /dev/c rw,emergency_ro";
        let m = super::local_mounts(text);
        assert_eq!(m.len(), 3);
        assert!(m[2].3 && !m[0].3);
        assert_eq!((m[1].1.as_str(), m[1].3), ("/my disk", true));
    }
}
