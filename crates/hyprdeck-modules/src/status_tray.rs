//! Desktop StatusNotifier support. D-Bus waits never run on the panel thread.
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use zbus::fdo::{self, DBusProxy, RequestNameFlags, RequestNameReply};
use zbus::message::Header;
use zbus::names::{BusName, WellKnownName};
use zbus::object_server::SignalEmitter;
use zbus::{Connection, Proxy};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const PATH: &str = "/StatusNotifierWatcher";
const ITEM_PATH: &str = "/StatusNotifierItem";
const LIMIT: usize = 128;
const TIMEOUT: Duration = Duration::from_millis(350);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Item {
    pub destination: String,
    pub path: String,
    pub iface: &'static str,
    pub id: String,
    pub title: String,
    pub icon: String,
    pub comm: String,
    pub pixels: Option<Arc<image::RgbaImage>>,
}
impl Item {
    pub fn key(&self) -> String {
        format!("{}{}", self.destination, self.path)
    }
}

#[derive(Clone, Default)]
struct Watcher(Arc<Mutex<BTreeSet<String>>>);

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    async fn register_status_notifier_item(
        &self,
        service: String,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &Connection,
        #[zbus(signal_emitter)] sig: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        let sender = header
            .sender()
            .ok_or_else(|| fdo::Error::Failed("Missing sender".into()))?
            .as_str();
        let path = if service.starts_with('/') {
            zbus::ObjectPath::try_from(service.as_str())
                .map_err(|_| fdo::Error::InvalidArgs("Invalid item object path".into()))?;
            service.as_str()
        } else {
            let name = BusName::try_from(service.as_str())
                .map_err(|_| fdo::Error::InvalidArgs("Invalid item bus name".into()))?;
            let owner = DBusProxy::new(conn).await?.get_name_owner(name).await?;
            if owner.as_str() != sender {
                return Err(fdo::Error::AccessDenied(
                    "Item belongs to another connection".into(),
                ));
            }
            ITEM_PATH
        };
        if path.len() > 512 {
            return Err(fdo::Error::InvalidArgs("Item path too long".into()));
        }
        let key = format!("{sender}{path}");
        let new = {
            let mut items = self.0.lock().unwrap_or_else(|e| e.into_inner());
            items.len() < LIMIT && items.insert(key.clone())
        };
        if new {
            let _ = Self::status_notifier_item_registered(&sig, &key).await;
        }
        Ok(())
    }

    // This watcher always has its in-process HyprDeck host.
    async fn register_status_notifier_host(&self, _service: String) {}
    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }
    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    #[zbus(signal)]
    async fn status_notifier_item_registered(
        sig: &SignalEmitter<'_>,
        item: &str,
    ) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn status_notifier_item_unregistered(
        sig: &SignalEmitter<'_>,
        item: &str,
    ) -> zbus::Result<()>;
}

fn item_address(raw: &str) -> Option<(BusName<'_>, &str)> {
    let (name, path) = match raw.find('/') {
        Some(i) => (&raw[..i], &raw[i..]),
        None => (raw, ITEM_PATH),
    };
    if path.len() > 512 {
        return None;
    }
    zbus::ObjectPath::try_from(path).ok()?;
    Some((BusName::try_from(name).ok()?, path))
}

fn clean(raw: String) -> String {
    raw.chars()
        .filter(|c| {
            !c.is_control() && !matches!(*c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        })
        .take(96)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn decode_pixmap(images: Vec<(i32, i32, Vec<u8>)>) -> Option<Arc<image::RgbaImage>> {
    let (w, h, mut argb) = images
        .into_iter()
        .filter(|(w, h, p)| {
            (1..=256).contains(w)
                && (1..=256).contains(h)
                && p.len() == (*w as usize) * (*h as usize) * 4
        })
        .min_by_key(|(w, h, _)| (64 - *w.max(h)).abs())?;
    for p in argb.as_chunks_mut::<4>().0 {
        p.rotate_left(1);
    }
    image::RgbaImage::from_raw(w as u32, h as u32, argb).map(Arc::new)
}

async fn inspect(conn: &Connection, bus: &DBusProxy<'_>, raw: &str) -> Option<Item> {
    let (name, path) = item_address(raw)?;
    let unique = bus.get_name_owner(name).await.ok()?;
    let destination = unique.to_string();
    let comm = bus
        .get_connection_unix_process_id(unique.into())
        .await
        .ok()
        .and_then(|pid| std::fs::read_to_string(format!("/proc/{pid}/comm")).ok())
        .map(|s| clean(s.trim().to_owned()))
        .unwrap_or_default();
    for iface in [
        "org.kde.StatusNotifierItem",
        "org.freedesktop.StatusNotifierItem",
    ] {
        let p = Proxy::new(conn, destination.as_str(), path, iface)
            .await
            .ok()?;
        let id = clean(p.get_property::<String>("Id").await.unwrap_or_default());
        let status = p.get_property::<String>("Status").await.ok();
        if id.is_empty() && status.is_none() {
            continue;
        }
        let title = clean(p.get_property::<String>("Title").await.unwrap_or_default());
        let icon = clean(
            p.get_property::<String>("IconName")
                .await
                .unwrap_or_default(),
        );
        let pixels = if icon.is_empty() {
            p.get_property::<Vec<(i32, i32, Vec<u8>)>>("IconPixmap")
                .await
                .ok()
                .and_then(decode_pixmap)
        } else {
            None
        };
        return Some(Item {
            destination,
            path: path.into(),
            iface,
            id,
            title,
            icon,
            comm,
            pixels,
        });
    }
    None
}

struct Bridge {
    items: Arc<Mutex<Vec<Item>>>,
    activate: tokio::sync::mpsc::Sender<Item>,
}
fn bridge() -> &'static Bridge {
    static BRIDGE: OnceLock<Bridge> = OnceLock::new();
    BRIDGE.get_or_init(|| {
        let items = Arc::new(Mutex::new(Vec::new()));
        let (activate, rx) = tokio::sync::mpsc::channel(16);
        let output = items.clone();
        let _ = std::thread::Builder::new()
            .name("hyprdeck-tray".into())
            .spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    rt.block_on(run(output, rx));
                }
            });
        Bridge { items, activate }
    })
}
pub(super) fn snapshot() -> Vec<Item> {
    bridge()
        .items
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}
pub(super) fn activate(item: &Item) {
    let _ = bridge().activate.try_send(item.clone());
}

async fn run(output: Arc<Mutex<Vec<Item>>>, mut clicks: tokio::sync::mpsc::Receiver<Item>) {
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let own = Watcher::default();
        let conn = async {
            zbus::connection::Builder::session()
                .serve_at(PATH, own.clone())
                .build()
                .await
        }
        .await;
        let Ok(conn) = conn else {
            tick.tick().await;
            continue;
        };
        let Ok(bus) = DBusProxy::new(&conn).await else {
            tick.tick().await;
            continue;
        };
        let Ok(host) = WellKnownName::try_from(format!(
            "org.kde.StatusNotifierHost.hyprdeck_{}",
            std::process::id()
        )) else {
            return;
        };
        let _ = conn
            .request_name_with_flags(host.clone(), RequestNameFlags::DO_NOT_QUEUE)
            .await;
        let mut hosted_by = String::new();
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    let result = tokio::time::timeout(Duration::from_secs(4), async {
                        let watcher_name = BusName::try_from(WATCHER).ok()?;
                        let owner = match bus.get_name_owner(watcher_name).await {
                            Ok(owner) => owner.to_string(),
                            Err(fdo::Error::NameHasNoOwner(_)) => {
                                match conn.request_name_with_flags(WATCHER,RequestNameFlags::DO_NOT_QUEUE).await.ok()? {
                                    RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => conn.unique_name()?.to_string(),
                                    _ => return None,
                                }
                            }
                            Err(_) => return None,
                        };
                        let local = conn.unique_name().is_some_and(|n| n.as_str()==owner);
                        let entries = if local {
                            let entries = own.registered_status_notifier_items();
                            let owners = bus.list_names().await.ok()?;
                            let active: BTreeSet<_> = owners.iter().map(|n| n.as_str()).collect();
                            let (live,gone): (Vec<_>,Vec<_>) = entries.into_iter().partition(|entry| item_address(entry).is_some_and(|(name,_)|active.contains(name.as_str())));
                            if !gone.is_empty() {
                                {
                                    let mut items=own.0.lock().unwrap_or_else(|e|e.into_inner());
                                    for item in &gone { items.remove(item); }
                                }
                                if let Ok(iface)=conn.object_server().interface::<_,Watcher>(PATH).await {
                                    for item in gone { let _=Watcher::status_notifier_item_unregistered(iface.signal_emitter(),&item).await; }
                                }
                            }
                            live
                        } else {
                            let p=Proxy::new(&conn,owner.as_str(),PATH,WATCHER).await.ok()?;
                            if hosted_by != owner {
                                let registered = p.call::<_,_,()>("RegisterStatusNotifierHost",&(host.as_str(),)).await.is_ok();
                                if registered { hosted_by.clone_from(&owner); }
                            }
                            p.get_property::<Vec<String>>("RegisteredStatusNotifierItems").await.ok()?
                        };
                        let mut items=Vec::new();
                        let mut seen=BTreeSet::new();
                        for raw in entries.iter().take(LIMIT) {
                            if let Ok(Some(item)) = tokio::time::timeout(TIMEOUT, inspect(&conn, &bus, raw)).await
                                && seen.insert(item.key())
                            {
                                items.push(item);
                            }
                        }
                        Some(items)
                    }).await;
                    match result {
                        Ok(Some(items)) => *output.lock().unwrap_or_else(|e|e.into_inner())=items,
                        Ok(None) => {
                            output.lock().unwrap_or_else(|e|e.into_inner()).clear();
                            break;
                        }
                        Err(_) => {}
                    }
                }
                Some(item) = clicks.recv() => {
                    let registered=output.lock().unwrap_or_else(|e|e.into_inner()).iter().any(|i| i.key()==item.key());
                    if registered {
                        let _=tokio::time::timeout(TIMEOUT,async {
                            let p=Proxy::new(&conn,item.destination.as_str(), item.path.as_str(),item.iface).await?;
                            p.call::<_,_,()>("Activate",&(0_i32,0_i32)).await
                        }).await;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_legacy_and_object_path_addresses_but_not_malformed() {
        assert_eq!(
            item_address(":1.42/StatusNotifierItem").unwrap().1,
            ITEM_PATH
        );
        assert_eq!(
            item_address("org.kde.StatusNotifierItem-123-1").unwrap().1,
            ITEM_PATH
        );
        assert!(item_address("not a name/stale path").is_none());
    }
    #[test]
    fn transforms_argb_without_accepting_bad_dimensions() {
        let img = decode_pixmap(vec![(10000, 1, vec![0]), (1, 1, vec![255, 30, 40, 50])]).unwrap();
        assert_eq!(img.as_raw(), &[30, 40, 50, 255]);
    }
}
