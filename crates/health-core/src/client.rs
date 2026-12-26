use crate::model::Snapshot;
use crate::{BUS_NAME, BUS_PATH, SCHEMA};

#[zbus::proxy(interface = "com.krabisko.CosmicExtHealthchecker.Daemon")]
pub trait Daemon {
    fn snapshot(&self) -> zbus::Result<String>;
    fn refresh(&self) -> zbus::Result<()>;
    fn acknowledge(&self, id: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn snapshot_changed(&self) -> zbus::Result<()>;
}

pub async fn connect() -> zbus::Result<DaemonProxy<'static>> {
    // The daemon answers only between disk requests, so allow longer than one of those.
    let connection = zbus::connection::Builder::session().method_timeout(std::time::Duration::from_secs(60)).build().await?;
    DaemonProxy::builder(&connection).destination(BUS_NAME).path(BUS_PATH).build().await
}

/// None when the daemon is unreachable or speaks another version.
pub async fn fetch(proxy: &DaemonProxy<'_>) -> Option<Snapshot> {
    let json = proxy.snapshot().await.ok()?;
    serde_json::from_str::<Snapshot>(&json).ok().filter(|s| s.schema == SCHEMA)
}

/// Send the snapshot now, on every change, and None while the daemon is away.
/// Returns when `send` says the receiver is gone.
pub async fn watch(mut send: impl FnMut(Option<Snapshot>) -> bool + Send) {
    use futures_util::StreamExt;
    loop {
        if let Ok(proxy) = connect().await
            && let Ok(mut changes) = proxy.receive_snapshot_changed().await
        {
            loop {
                let snapshot = fetch(&proxy).await;
                let gone = snapshot.is_none();
                if !send(snapshot) {
                    return;
                }
                if gone {
                    break;
                }
                // The daemon signals every minute; silence means it may have died.
                let _ = tokio::time::timeout(std::time::Duration::from_secs(90), changes.next()).await;
            }
        } else if !send(None) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    }
}

/// `watch` as a stream, for the UI subscriptions.
pub fn updates() -> impl futures_util::Stream<Item = Option<Snapshot>> + Send + 'static {
    use futures_util::{StreamExt, stream};
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    let producer = stream::once(watch(move |s| sender.send(s).is_ok())).filter_map(|()| std::future::ready(None));
    let consumer = stream::unfold(receiver, |mut r| async move { r.recv().await.map(|s| (s, r)) });
    stream::select(producer, consumer)
}

pub async fn refresh() {
    if let Ok(proxy) = connect().await {
        let _ = proxy.refresh().await;
    }
}

pub async fn acknowledge(id: String) {
    if let Ok(proxy) = connect().await {
        let _ = proxy.acknowledge(&id).await;
    }
}
