//! SMART data from UDisks2. Reading the cached values never touches a disk.
use crate::model::{Drive, DriveKind, Finding};
use crate::rules::{self, Ata, Attribute, Nvme, State};
use std::collections::HashMap;
use zbus::Connection;
use zbus::{OwnedVariant as OwnedValue, Variant as Value};

const SERVICE: &str = "org.freedesktop.UDisks2";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const ATA: &str = "org.freedesktop.UDisks2.Drive.Ata";
const NVME: &str = "org.freedesktop.UDisks2.NVMe.Controller";
/// Older ATA data than this is worth a refresh.
const STALE_SECS: u64 = 3600;

type Props = HashMap<String, OwnedValue>;
type Objects = HashMap<zbus::OwnedObjectPath, HashMap<zbus::names::OwnedInterfaceName, Props>>;
type RawAttribute = (u8, String, u16, i32, i32, i32, i64, i32, Props);

fn number(props: &Props, key: &str) -> Option<u64> {
    let v: &Value = props.get(key)?;
    match v {
        Value::U8(n) => Some((*n).into()),
        Value::U16(n) => Some((*n).into()),
        Value::U32(n) => Some((*n).into()),
        Value::U64(n) => Some(*n),
        Value::I32(n) => u64::try_from(*n).ok(),
        Value::I64(n) => u64::try_from(*n).ok(),
        Value::F64(n) => Some(*n as u64),
        _ => None,
    }
}

fn text(props: &Props, key: &str) -> String {
    match props.get(key).map(|v| &**v) {
        Some(Value::Str(s)) => s.to_string(),
        _ => String::new(),
    }
}

fn flag(props: &Props, key: &str) -> bool {
    matches!(props.get(key).map(|v| &**v), Some(Value::Bool(true)))
}

fn strings(props: &Props, key: &str) -> Vec<String> {
    match props.get(key).map(|v| &**v) {
        Some(Value::Array(a)) => a.iter().filter_map(|v| match v { Value::Str(s) => Some(s.to_string()), _ => None }).collect(),
        _ => Vec::new(),
    }
}

/// Kelvin to Celsius; 0 means the drive did not say.
fn celsius(kelvin: Option<u64>) -> Option<i64> {
    kelvin.filter(|&k| k > 0).map(|k| k as i64 - 273)
}

async fn objects(bus: &Connection) -> zbus::Result<Objects> {
    let reply = bus.call_method(Some(SERVICE), "/org/freedesktop/UDisks2", Some("org.freedesktop.DBus.ObjectManager"), "GetManagedObjects", &()).await?;
    reply.body().deserialize()
}

fn options<'a>(pairs: &[(&'a str, bool)]) -> HashMap<&'a str, Value<'a>> {
    pairs.iter().map(|&(k, v)| (k, Value::from(v))).collect()
}

/// Turns what UDisks2 says about one drive into a row and its findings.
/// `smart` is the ATA or NVMe interface; the unused attribute argument stays empty.
fn read_drive(id: String, drive: &Props, smart: &Props, ata: Option<Vec<Attribute>>, nvme: &Props, state: &mut State) -> (Drive, Vec<Finding>) {
    let mut out = Drive { id: id.clone(), name: text(drive, "Model"), updated: number(smart, "SmartUpdated").unwrap_or(0), temp_c: celsius(number(smart, "SmartTemperature")), ..Default::default() };
    let mut findings = Vec::new();
    if let Some(attributes) = ata {
        out.kind = if number(drive, "RotationRate") == Some(0) { DriveKind::Ssd } else { DriveKind::Hdd };
        out.power_on_hours = number(smart, "SmartPowerOnSeconds").map(|s| s / 3600);
        for a in &attributes {
            let shown = match a.id {
                1 | 7 | 190 | 194 | 231 | 241 | 242 => format!("{} (normalised)", a.value),
                _ if a.unit == 0 => "not reported".into(),
                _ if a.unit == 2 => format!("{} h", a.pretty / 3_600_000),
                _ => rules::counter(a).to_string(),
            };
            out.attributes.push((format!("{} {}", a.id, a.name), shown));
        }
        if flag(smart, "SmartSupported") && out.updated > 0 {
            let data = Ata { failing: flag(smart, "SmartFailing"), temp_c: out.temp_c, attributes };
            findings = rules::ata(&id, out.kind, &data, state);
        }
    } else {
        out.kind = DriveKind::Nvme;
        out.power_on_hours = number(smart, "SmartPowerOnHours");
        let n = Nvme {
            critical_warnings: strings(smart, "SmartCriticalWarning"),
            avail_spare: number(nvme, "avail_spare"),
            spare_threshold: number(nvme, "spare_thresh"),
            percent_used: number(nvme, "percent_used"),
            media_errors: number(nvme, "media_errors"),
            temp_c: out.temp_c,
            limits_c: celsius(number(nvme, "wctemp")).zip(celsius(number(nvme, "cctemp"))),
        };
        out.wear_percent = n.percent_used;
        for (key, label) in [("percent_used", "Endurance used (%)"), ("avail_spare", "Spare capacity (%)"), ("media_errors", "Media errors"), ("unsafe_shutdowns", "Unsafe shutdowns"), ("power_cycles", "Power cycles")] {
            if let Some(v) = number(nvme, key) {
                out.attributes.push((label.into(), v.to_string()));
            }
        }
        for (key, label) in [("total_data_written", "Data written (TB)"), ("total_data_read", "Data read (TB)")] {
            if let Some(v) = number(nvme, key) {
                out.attributes.push((label.into(), format!("{:.1}", v as f64 / 1e12)));
            }
        }
        if out.updated > 0 {
            findings = rules::nvme(&id, &n, state);
        }
    }
    if out.updated > 0 {
        findings.extend(rules::self_test(&id, &text(smart, "SmartSelftestStatus")));
    }
    // Titles name the drive, because the popup lists findings from all of them.
    for f in &mut findings {
        f.title = format!("{}: {}", out.name, f.title);
    }
    (out, findings)
}

/// Two drives of one model would otherwise be indistinguishable.
fn name_twins(drives: &mut [Drive], findings: &mut [Finding]) {
    let names: Vec<String> = drives.iter().map(|d| d.name.clone()).collect();
    for d in drives.iter_mut() {
        if names.iter().filter(|n| **n == d.name).count() < 2 {
            continue;
        }
        let tail: String = d.id.chars().skip(d.id.chars().count().saturating_sub(4)).collect();
        let long = format!("{} (…{tail})", d.name);
        for f in findings.iter_mut().filter(|f| f.component == d.id) {
            f.title = f.title.replacen(&d.name, &long, 1);
        }
        d.name = long;
    }
}

pub async fn collect(bus: &Connection, state: &mut State) -> zbus::Result<(Vec<Drive>, Vec<Finding>)> {
    let (mut drives, mut findings) = (Vec::new(), Vec::new());
    for (path, interfaces) in objects(bus).await? {
        let get = |name: &str| interfaces.iter().find(|(k, _)| k.as_str() == name).map(|(_, v)| v);
        let (Some(drive), ata, nvme) = (get(DRIVE), get(ATA), get(NVME)) else { continue };
        let serial = text(drive, "Serial");
        let id = format!("drive:{}", if serial.is_empty() { path.as_str() } else { &serial });
        let (row, found) = if let Some(smart) = nvme {
            let reply = bus.call_method(Some(SERVICE), &path, Some(NVME), "SmartGetAttributes", &(options(&[]),)).await;
            let attributes: Props = reply.and_then(|r| r.body().deserialize()).unwrap_or_default();
            read_drive(id, drive, smart, None, &attributes, state)
        } else if let Some(smart) = ata {
            let reply = bus.call_method(Some(SERVICE), &path, Some(ATA), "SmartGetAttributes", &(options(&[]),)).await;
            let raw: Vec<RawAttribute> = reply.and_then(|r| r.body().deserialize()).unwrap_or_default();
            let attributes = raw.into_iter().map(|(id, name, flags, value, worst, threshold, pretty, unit, _)| Attribute { id, name, flags, value, worst, threshold, pretty, unit }).collect();
            read_drive(id, drive, smart, Some(attributes), &Props::new(), state)
        } else {
            continue;
        };
        drives.push(row);
        findings.extend(found);
    }
    name_twins(&mut drives, &mut findings);
    drives.sort_by(|a, b| (a.kind == DriveKind::Hdd, &a.name).cmp(&(b.kind == DriveKind::Hdd, &b.name)));
    Ok((drives, findings))
}

/// ATA power states in which reading SMART cannot spin a disk up.
pub fn may_refresh(power_state: u8) -> bool {
    // Only the states UDisks itself calls awake. Forcing any other could race a disk going to sleep.
    matches!(power_state, 0xff | 0x80)
}

/// Ask UDisks for new SMART data. Sleeping rotating disks are left alone.
pub async fn refresh(bus: &Connection, force: bool) {
    let Ok(all) = objects(bus).await else { return };
    for (path, interfaces) in all {
        let get = |name: &str| interfaces.iter().find(|(k, _)| k.as_str() == name).map(|(_, v)| v);
        let stale = |p: &Props| force || crate::now().saturating_sub(number(p, "SmartUpdated").unwrap_or(0)) > STALE_SECS;
        let quiet = ("auth.no_user_interaction", true);
        if let Some(p) = get(NVME) {
            if stale(p) {
                let _ = bus.call_method(Some(SERVICE), &path, Some(NVME), "SmartUpdate", &(options(&[quiet]),)).await;
            }
        } else if let (Some(p), Some(drive)) = (get(ATA), get(DRIVE)) {
            if !stale(p) {
                continue;
            }
            if number(drive, "RotationRate") != Some(0) {
                let reply = bus.call_method(Some(SERVICE), &path, Some(ATA), "PmGetState", &(options(&[quiet]),)).await;
                let Ok(power) = reply.and_then(|r| r.body().deserialize::<u8>()) else { continue };
                if !may_refresh(power) {
                    continue;
                }
            }
            let _ = bus.call_method(Some(SERVICE), &path, Some(ATA), "SmartUpdate", &(options(&[quiet, ("nowakeup", true)]),)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Level;

    fn props<const N: usize>(pairs: [(&str, Value<'static>); N]) -> Props {
        pairs.into_iter().map(|(k, v)| (k.to_string(), OwnedValue::try_from(v).unwrap())).collect()
    }

    #[test]
    fn a_failing_drive_is_read_from_udisks_properties() {
        let drive = props([("Model", Value::from("Disk")), ("RotationRate", Value::from(7200i32))]);
        let smart = props([("SmartUpdated", Value::from(1u64)), ("SmartSupported", Value::from(true)), ("SmartFailing", Value::from(true)), ("SmartTemperature", Value::from(300.0f64)), ("SmartPowerOnSeconds", Value::from(7200u64)), ("SmartSelftestStatus", Value::from("error_read"))]);
        let (row, found) = read_drive("drive:a".into(), &drive, &smart, Some(Vec::new()), &Props::new(), &mut State::default());
        assert_eq!((row.kind, row.temp_c, row.power_on_hours), (DriveKind::Hdd, Some(27), Some(2)));
        assert!(found.iter().any(|f| f.id == "drive:a:smart-failing"));
        assert!(found.iter().any(|f| f.id == "drive:a:self-test" && f.level == Level::Critical));
    }

    #[test]
    fn a_failing_nvme_drive_is_read_too() {
        let smart = props([("SmartUpdated", Value::from(1u64)), ("SmartTemperature", Value::from(306u16)), ("SmartSelftestStatus", Value::from("known_seg_fail"))]);
        let attributes = props([("avail_spare", Value::from(5u8)), ("spare_thresh", Value::from(10u8))]);
        let (row, found) = read_drive("drive:n".into(), &Props::new(), &smart, None, &attributes, &mut State::default());
        assert_eq!((row.kind, row.temp_c), (DriveKind::Nvme, Some(33)));
        assert_eq!(found.len(), 2);
    }

    #[test]
    fn twin_models_get_told_apart() {
        let mut drives: Vec<Drive> = ["drive:AAAA1111", "drive:BBBB2222"].iter().map(|id| Drive { id: (*id).into(), name: "Same".into(), ..Default::default() }).collect();
        let mut findings = vec![rules::finding("drive:BBBB2222", "k", Level::Attention, "Same: hot".into(), "", 0)];
        name_twins(&mut drives, &mut findings);
        assert_eq!(findings[0].title, "Same (…2222): hot");
    }

    #[test]
    fn sleeping_disks_are_never_refreshed() {
        for state in [0x00, 0x01, 0x40, 0x41, 0x81, 0x82, 0x83] {
            assert!(!super::may_refresh(state));
        }
        assert!(super::may_refresh(0xff));
    }
}
