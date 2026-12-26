//! Health model, verdict rules, collectors and the daemon client. No UI code.
pub mod client;
pub mod collect;
pub mod model;
pub mod rules;
pub mod view;

pub const APP_ID: &str = "com.krabisko.CosmicExtHealthchecker";
pub const BUS_NAME: &str = "com.krabisko.CosmicExtHealthchecker.Daemon";
pub const BUS_PATH: &str = "/com/krabisko/CosmicExtHealthchecker";
pub const SCHEMA: u32 = 1;

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
