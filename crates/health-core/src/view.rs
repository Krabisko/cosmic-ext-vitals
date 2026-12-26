//! Text and state shared by the app and the applet, so the two never disagree.
use crate::model::{Level, Snapshot};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ok,
    Attention,
    Critical,
    NoData,
    NoService,
}

/// The daemon checks every minute; older data than this means it is stuck.
const STALE_SECS: u64 = 300;

fn stale(s: &Snapshot) -> bool {
    s.taken_at > 0 && crate::now().saturating_sub(s.taken_at) > STALE_SECS
}

/// Drives that have SMART data but whose report could not be read this time.
/// A device that never had any, such as an optical drive, is not one.
fn unread_drives(s: &Snapshot) -> usize {
    s.drives.iter().filter(|d| d.updated > 0 && d.attributes.is_empty()).count()
}

pub fn status(snapshot: Option<&Snapshot>) -> Status {
    let Some(s) = snapshot else { return Status::NoService };
    match s.overall {
        _ if stale(s) => Status::NoData,
        Level::Unknown => Status::NoData,
        // A dying disk that stops answering must not turn the icon healthy.
        Level::Ok if unread_drives(s) > 0 => Status::NoData,
        Level::Ok => Status::Ok,
        Level::Attention => Status::Attention,
        Level::Critical => Status::Critical,
    }
}

pub fn headline(snapshot: Option<&Snapshot>) -> String {
    let Some(s) = snapshot else { return "Health service is not running".into() };
    if stale(s) {
        return format!("No fresh data, last check {}", age(crate::now(), s.taken_at));
    }
    let active: Vec<_> = s.findings.iter().filter(|f| !f.acked).collect();
    let unchecked = unread_drives(s);
    match active.as_slice() {
        [] if s.overall == Level::Unknown => "No health data yet".into(),
        [] if unchecked > 0 => format!("Drives not checked: {unchecked}"),
        [] => "All healthy".into(),
        [one] => one.title.clone(),
        many => format!("{} problems, {} critical", many.len(), many.iter().filter(|f| f.level == Level::Critical).count()),
    }
}

pub fn age(now: u64, then: u64) -> String {
    match now.saturating_sub(then) {
        _ if then == 0 => "no data".into(),
        s if s < 90 => "just now".into(),
        s if s < 5400 => format!("{} min ago", s / 60),
        s if s < 172_800 => format!("{} h ago", s / 3600),
        s => format!("{} days ago", s / 86400),
    }
}

/// Level as a word, so colour is never the only signal.
pub fn word(level: Level) -> &'static str {
    match level {
        Level::Unknown => "Unknown",
        Level::Ok => "OK",
        Level::Attention => "Attention",
        Level::Critical => "Critical",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Drive;

    #[test]
    fn old_or_unread_data_is_not_reported_as_healthy() {
        let mut s = Snapshot { overall: Level::Ok, taken_at: crate::now(), drives: vec![Drive { updated: 1, ..Default::default() }], ..Default::default() };
        assert_eq!(status(Some(&s)), Status::NoData);
        assert_eq!(headline(Some(&s)), "Drives not checked: 1");
        s.taken_at -= 600;
        assert_eq!(status(Some(&s)), Status::NoData);
        assert!(headline(Some(&s)).starts_with("No fresh data"));
        s.taken_at = crate::now();
        s.drives[0].updated = 0;
        assert_eq!((status(Some(&s)), headline(Some(&s))), (Status::Ok, "All healthy".to_string()));
    }
}
