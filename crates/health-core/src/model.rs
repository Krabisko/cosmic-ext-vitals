use serde::{Deserialize, Serialize};

/// Order matters: the worst level of a set is its maximum.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Level {
    #[default]
    Unknown,
    Ok,
    Attention,
    Critical,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Finding {
    /// Stable across restarts; acknowledgements and notifications are keyed by it.
    pub id: String,
    pub component: String,
    pub level: Level,
    pub title: String,
    pub advice: String,
    /// The counter or reading behind it, so an acknowledged finding can come back when it grows.
    pub value: u64,
    #[serde(default)]
    pub acked: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DriveKind {
    #[default]
    Hdd,
    Ssd,
    Nvme,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Drive {
    pub id: String,
    pub name: String,
    pub kind: DriveKind,
    pub level: Level,
    pub temp_c: Option<i64>,
    pub power_on_hours: Option<u64>,
    pub wear_percent: Option<u64>,
    /// Unix time of the SMART data, 0 when there is none.
    pub updated: u64,
    /// Name and value pairs for the detail table.
    pub attributes: Vec<(String, String)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Sensor {
    pub chip: String,
    pub label: String,
    pub value: String,
    pub trusted: bool,
}

/// One line about the rest of the system: a filesystem, memory, CPU, services.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Item {
    pub label: String,
    pub value: String,
    pub level: Level,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub schema: u32,
    pub taken_at: u64,
    pub overall: Level,
    pub drives: Vec<Drive>,
    pub system: Vec<Item>,
    pub sensors: Vec<Sensor>,
    pub findings: Vec<Finding>,
    /// Id prefixes of sources that could not be read this time.
    #[serde(default)]
    pub unread: Vec<String>,
}
