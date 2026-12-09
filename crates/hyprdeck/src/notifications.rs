//! Desktop notification D-Bus bridge and authenticated notification activation.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use hyprdeck_core::ipc::{command::hyprctl, command_socket_path};
use hyprdeck_core::notification::{NotificationOpenTarget, NotificationWindow};
use hyprdeck_core::notification_history::valid_desktop_entry;
use hyprdeck_core::{NotificationAction, NotificationRequest};
use serde::Deserialize;
use tokio::{
    sync::{Mutex, Semaphore, mpsc},
    time::timeout,
};
use zbus::{
    Connection, OwnedVariant, fdo::DBusProxy, message::Header, names::BusName,
    object_server::SignalEmitter,
};

const INTERFACE: &str = "org.freedesktop.Notifications";
const OBJECT: &str = "/org/freedesktop/Notifications";
const LOOKUP_TIMEOUT: Duration = Duration::from_millis(250);
const ACTIVATION_TIMEOUT: Duration = Duration::from_millis(600);
const MAX_OWNER_RECORDS: usize = 512;
const MAX_WINDOW_LOOKUPS: usize = 8;
const SIGNAL_TIMEOUT: Duration = Duration::from_millis(50);

#[derive(Debug)]
pub enum NotificationCommand {
    Notify(NotificationRequest),
    FoundWindow(NotificationOpenTarget),
    Close(u32),
    SenderGone(String),
}

#[derive(Default)]
struct Owners {
    /// One registry keyed by server-issued notification ID. A new revision invalidates any old click.
    values: HashMap<u32, (String, u64)>,
    next_id: u32,
    next_generation: u64,
}

impl Owners {
    fn assign(&mut self, sender: &str, replaces_id: u32) -> (u32, u64) {
        let id = if self
            .values
            .get(&replaces_id)
            .is_some_and(|(owner, _)| owner == sender)
        {
            replaces_id
        } else {
            loop {
                self.next_id = self.next_id.wrapping_add(1).max(1);
                if !self.values.contains_key(&self.next_id) {
                    break self.next_id;
                }
            }
        };
        self.next_generation = self.next_generation.wrapping_add(1);
        self.values
            .insert(id, (sender.to_owned(), self.next_generation));
        if self.values.len() > MAX_OWNER_RECORDS
            && let Some(oldest) = self
                .values
                .iter()
                .min_by_key(|(_, (_, generation))| generation)
                .map(|(id, _)| *id)
        {
            self.values.remove(&oldest);
        }
        (id, self.next_generation)
    }

    fn owns(&self, target: &NotificationOpenTarget) -> bool {
        self.values
            .get(&target.id)
            .is_some_and(|(sender, generation)| {
                sender == &target.sender && *generation == target.generation
            })
    }
}

struct NotificationService {
    tx: mpsc::UnboundedSender<NotificationCommand>,
    owners: Mutex<Owners>,
    hypr_socket: Option<PathBuf>,
    window_lookups: Arc<Semaphore>,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl NotificationService {
    /// Display or replace a notification. Identity comes from the bus, not a hint.
    #[allow(clippy::too_many_arguments)] // D-Bus signature mandated by the specification.
    async fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedVariant>,
        expire_timeout: i32,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> u32 {
        let Some(sender) = header.sender() else {
            return 0;
        };
        let sender = sender.as_str();
        let desktop_entry = hints
            .get("desktop-entry")
            .and_then(|value| <&str>::try_from(value).ok())
            .filter(|value| valid_desktop_entry(value))
            .unwrap_or_default()
            .to_owned();
        let actions: Vec<_> = actions
            .as_chunks::<2>()
            .0
            .iter()
            .take(32)
            .map(|pair| NotificationAction {
                key: pair[0].clone(),
                label: pair[1].clone(),
            })
            .collect();
        let default_action = actions.iter().any(|action| action.key == "default");
        let mut owners = self.owners.lock().await;
        let (id, generation) = owners.assign(sender, replaces_id);
        let target = NotificationOpenTarget {
            id,
            sender: sender.to_owned(),
            generation,
            default_action,
            window: None,
        };
        let request = NotificationRequest {
            id,
            app_name,
            app_icon,
            desktop_entry,
            open_target: Some(target.clone()),
            summary,
            body,
            actions,
            expire_timeout_ms: expire_timeout,
        };
        if self.tx.send(NotificationCommand::Notify(request)).is_err() {
            tracing::warn!("notification service stopped before request could be displayed");
            return id;
        }
        drop(owners);
        // A sender must never wait for compositor IPC. Even a wedged
        // compositor has no effect on the response to Notify.
        if let (Some(socket), Ok(permit)) = (
            self.hypr_socket.clone(),
            self.window_lookups.clone().try_acquire_owned(),
        ) {
            let connection = connection.clone();
            tokio::spawn(async move {
                let _permit = permit;
                discover_window(connection, socket, target).await;
            });
        }
        id
    }

    async fn close_notification(&self, id: u32, #[zbus(header)] header: Header<'_>) {
        let Some(sender) = header.sender() else {
            return;
        };
        let mut owners = self.owners.lock().await;
        if owners
            .values
            .get(&id)
            .is_none_or(|(owner, _)| owner != sender.as_str())
        {
            return;
        }
        owners.values.remove(&id);
        if self.tx.send(NotificationCommand::Close(id)).is_err() {
            tracing::warn!("notification service stopped before notification could close");
        }
    }

    async fn get_capabilities(&self) -> Vec<String> {
        vec!["body".into(), "persistence".into(), "actions".into()]
    }

    async fn get_server_information(&self) -> (String, String, String, String) {
        (
            "HyprDeck".into(),
            "HyprDeck".into(),
            env!("CARGO_PKG_VERSION").into(),
            "1.2".into(),
        )
    }

    // Declare the standard signal for introspection. Activation supplies a bus
    // destination explicitly so another client's equal numeric ID is irrelevant.
    #[zbus(signal)]
    async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;
}

async fn peer_pid(connection: &Connection, sender: &str) -> Option<u32> {
    let proxy = DBusProxy::new(connection).await.ok()?;
    proxy
        .get_connection_unix_process_id(BusName::try_from(sender).ok()?)
        .await
        .ok()
        .filter(|pid| *pid > 0)
}

#[derive(Deserialize)]
struct Client {
    address: String,
    pid: u32,
    mapped: bool,
    hidden: bool,
    workspace: Workspace,
}

#[derive(Deserialize)]
struct Workspace {
    id: i32,
}

impl Client {
    fn normal_address(&self) -> Option<&str> {
        let address = self.address.strip_prefix("0x")?;
        (self.mapped
            && !self.hidden
            && self.workspace.id >= 0
            && !address.is_empty()
            && address.len() <= 16
            && address.bytes().all(|b| b.is_ascii_hexdigit()))
        .then_some(address)
    }
}

async fn clients(socket: &Path) -> Option<Vec<Client>> {
    let json = hyprctl(socket, "j/clients").await.ok()?;
    serde_json::from_str(&json).ok()
}

async fn unique_window(socket: &Path, pid: u32) -> Option<NotificationWindow> {
    window_for_pid(&clients(socket).await?, pid)
}

fn window_for_pid(clients: &[Client], pid: u32) -> Option<NotificationWindow> {
    // A peer with a second mapped surface would be ambiguous even if that
    // surface is hidden or special and cannot itself be safely focused.
    let mut matches = clients
        .iter()
        .filter(|client| client.pid == pid && client.mapped);
    let candidate = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some(NotificationWindow {
        address: candidate.normal_address()?.to_owned(),
        pid,
    })
}

async fn discover_window(
    connection: Connection,
    socket: PathBuf,
    mut target: NotificationOpenTarget,
) {
    let Ok(Some(window)) = timeout(LOOKUP_TIMEOUT, async {
        let pid = peer_pid(&connection, &target.sender).await?;
        unique_window(&socket, pid).await
    })
    .await
    else {
        return;
    };
    target.window = Some(window);
    let Ok(interface) = connection
        .object_server()
        .interface::<_, NotificationService>(OBJECT)
        .await
    else {
        return;
    };
    let service = interface.get().await;
    let owners = service.owners.lock().await;
    if owners.owns(&target) {
        let _ = service.tx.send(NotificationCommand::FoundWindow(target));
    }
}

async fn focus_sender_window(
    socket: &Path,
    target: &NotificationOpenTarget,
    window: &NotificationWindow,
    pid: u32,
    owners: &Mutex<Owners>,
) -> bool {
    if window.pid != pid {
        return false;
    }
    let Some(clients) = clients(socket).await else {
        return false;
    };
    let real_address = clients
        .iter()
        .filter(|client| client.pid == pid)
        .filter_map(Client::normal_address)
        .find(|address| *address == window.address);
    let Some(address) = real_address else {
        return false;
    };
    if !owners.lock().await.owns(target) {
        return false;
    }
    // Hyprland focuswindow follows the window onto its workspace and display.
    // Using one native dispatch avoids input and separate workspace races.
    let payload = format!("/dispatch focuswindow address:0x{address}");
    match hyprctl(socket, &payload).await {
        Ok(reply) if reply.trim() == "ok" => true,
        Ok(reply) if reply.starts_with("error:") && reply.contains("dispatch in lua") => {
            // Lua-configured Hyprland interprets dispatch arguments as Lua.
            // Only the validated compositor hexadecimal address is interpolated.
            let payload =
                format!(r#"/eval hl.dispatch(hl.dsp.focus({{window = "address:0x{address}"}}))"#);
            if !owners.lock().await.owns(target) {
                return false;
            }
            hyprctl(socket, &payload)
                .await
                .is_ok_and(|reply| reply.trim() == "ok")
        }
        _ => false,
    }
}

async fn activate(
    connection: &Connection,
    socket: &Path,
    target: &NotificationOpenTarget,
) -> Option<bool> {
    let interface = connection
        .object_server()
        .interface::<_, NotificationService>(OBJECT)
        .await
        .ok()?;
    let service = interface.get().await;
    if !service.owners.lock().await.owns(target) {
        return Some(false);
    }
    let pid = peer_pid(connection, &target.sender).await?;
    let focused = if let Some(window) = &target.window {
        timeout(
            LOOKUP_TIMEOUT,
            focus_sender_window(socket, target, window, pid, &service.owners),
        )
        .await
        .unwrap_or(false)
    } else {
        false
    };
    if !target.default_action {
        return Some(focused);
    }
    // Do not call arbitrary methods, run a command, or use data from the body.
    // Only the original unique D-Bus peer receives a standard default callback.
    let owners = service.owners.lock().await;
    if !owners.owns(target) {
        return Some(false);
    }
    timeout(
        SIGNAL_TIMEOUT,
        connection.emit_signal(
            Some(target.sender.as_str()),
            OBJECT,
            INTERFACE,
            "ActionInvoked",
            &(target.id, "default"),
        ),
    )
    .await
    .ok()?
    .ok()?;
    Some(true)
}

pub async fn open_notification(
    connection: &Connection,
    socket: &Path,
    target: NotificationOpenTarget,
) -> bool {
    timeout(ACTIVATION_TIMEOUT, activate(connection, socket, &target))
        .await
        .ok()
        .flatten()
        .unwrap_or(false)
}

/// Claim the desktop-notification well-known name and start serving requests.
/// The returned connection must remain alive for the daemon to remain active.
pub async fn start_notification_service(
    tx: mpsc::UnboundedSender<NotificationCommand>,
) -> zbus::Result<Connection> {
    start_with_socket(tx, command_socket_path().ok()).await
}

async fn start_with_socket(
    tx: mpsc::UnboundedSender<NotificationCommand>,
    hypr_socket: Option<PathBuf>,
) -> zbus::Result<Connection> {
    let connection = zbus::connection::Builder::session()
        // Never displace another daemon or surrender to a second instance.
        .replace_existing_names(false)
        .allow_name_replacements(false)
        .name(INTERFACE)
        .serve_at(OBJECT, NotificationService {
            tx: tx.clone(), owners: Mutex::new(Owners::default()), hypr_socket,
            window_lookups: Arc::new(Semaphore::new(MAX_WINDOW_LOOKUPS)),
        })
        .build().await?;
    let bus = DBusProxy::new(&connection).await?;
    let mut changes = bus.receive_name_owner_changed().await?;
    let watcher = connection.clone();
    tokio::spawn(async move {
        loop {
            let event = tokio::select! {
                () = tx.closed() => break,
                event = changes.next() => event,
            };
            let Some(event) = event else { break };
            let Ok(args) = event.args() else { continue };
            let sender = args.name().as_str();
            if !sender.starts_with(':') || args.new_owner().is_some() {
                continue;
            }
            let Ok(interface) = watcher
                .object_server()
                .interface::<_, NotificationService>(OBJECT)
                .await
            else {
                break;
            };
            let service = interface.get().await;
            let mut owners = service.owners.lock().await;
            let previous = owners.values.len();
            owners.values.retain(|_, (owner, _)| owner != sender);
            if previous != owners.values.len()
                && tx
                    .send(NotificationCommand::SenderGone(sender.to_owned()))
                    .is_err()
            {
                break;
            }
        }
    });
    Ok(connection)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;

    #[test]
    fn cross_sender_replace_and_stale_generation_are_rejected() {
        let mut owners = Owners::default();
        let (original, generation) = owners.assign(":1.5", 0);
        let mut target = NotificationOpenTarget {
            id: original,
            sender: ":1.5".into(),
            generation,
            default_action: true,
            window: None,
        };
        assert!(owners.owns(&target));
        assert_ne!(owners.assign(":1.6", original).0, original);
        assert!(owners.owns(&target));
        let (id, new_generation) = owners.assign(":1.5", original);
        assert_eq!(id, original);
        assert!(!owners.owns(&target));
        target.generation = new_generation;
        assert!(owners.owns(&target));
    }

    #[test]
    fn window_fallback_rejects_wrong_pid_ambiguity_and_untrusted_addresses() {
        let data = r#"[
            {"address":"0xabc","pid":42,"mapped":true,"hidden":false,"workspace":{"id":8}},
            {"address":"0xdef","pid":17,"mapped":true,"hidden":false,"workspace":{"id":9}},
            {"address":"0x123","pid":17,"mapped":true,"hidden":false,"workspace":{"id":10}},
            {"address":"0xa;exec bad","pid":9,"mapped":true,"hidden":false,"workspace":{"id":8}},
            {"address":"0xde","pid":11,"mapped":true,"hidden":true,"workspace":{"id":8}},
            {"address":"0xaf","pid":13,"mapped":true,"hidden":false,"workspace":{"id":-99}}
        ]"#;
        let clients: Vec<Client> = serde_json::from_str(data).unwrap();
        assert_eq!(window_for_pid(&clients, 42).unwrap().address, "abc");
        for pid in [0, 17, 9, 11, 13] {
            assert!(window_for_pid(&clients, pid).is_none());
        }
    }

    async fn notify_test(proxy: &zbus::Proxy<'_>, replaces: u32, actions: &[&str]) -> u32 {
        let hints = HashMap::from([(
            "desktop-entry",
            OwnedVariant::from(zbus::wire::Str::from("sample.desktop")),
        )]);
        proxy
            .call(
                "Notify",
                &(
                    "fixture", replaces, "", "title", "body", actions, hints, 0_i32,
                ),
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    #[ignore = "run under dbus-run-session to use a disposable bus"]
    async fn private_bus_activation_focuses_exact_window_and_never_broadcasts() {
        let socket = std::env::temp_dir().join(format!(
            "hyprdeck-notification-open-{}.sock",
            std::process::id()
        ));
        let listener = UnixListener::bind(&socket).unwrap();
        let (focus_tx, mut focus_rx) = mpsc::unbounded_channel();
        let focus = tokio::spawn(async move {
            let clients = format!(
                r#"[{{"address":"0xabc","pid":{},"mapped":true,"hidden":false,"workspace":{{"id":8}}}}]"#,
                std::process::id()
            );
            let mut dispatches = 0;
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = String::new();
                stream.read_to_string(&mut request).await.unwrap();
                let reply = if request == "j/clients" {
                    &clients
                } else {
                    let compatibility_case = request.starts_with("/dispatch") && dispatches == 1;
                    dispatches += 1;
                    focus_tx.send(request).unwrap();
                    if compatibility_case {
                        "error: dispatch in lua"
                    } else {
                        "ok"
                    }
                };
                stream.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        let (tx, mut rx) = mpsc::unbounded_channel();
        let server = start_with_socket(tx, Some(socket.clone())).await.unwrap();
        let client_a = Connection::session().await.unwrap();
        let client_b = Connection::session().await.unwrap();
        let proxy_a = zbus::Proxy::new(&client_a, INTERFACE, OBJECT, INTERFACE)
            .await
            .unwrap();
        let proxy_b = zbus::Proxy::new(&client_b, INTERFACE, OBJECT, INTERFACE)
            .await
            .unwrap();
        let mut signals_a = proxy_a.receive_signal("ActionInvoked").await.unwrap();
        let mut signals_b = proxy_b.receive_signal("ActionInvoked").await.unwrap();
        let old_id = notify_test(&proxy_a, 0, &["default", "Open"]).await;
        let Some(NotificationCommand::Notify(old_req)) = rx.recv().await else {
            panic!("missing original notification")
        };
        assert_eq!(old_req.desktop_entry, "sample.desktop");
        let old_target = old_req.open_target.unwrap();
        assert!(old_target.window.is_none());
        assert!(
            matches!(rx.recv().await, Some(NotificationCommand::FoundWindow(target)) if target.id == old_id && target.window.is_some())
        );

        let foreign_id = notify_test(&proxy_b, old_id, &[]).await;
        assert_ne!(foreign_id, old_id);
        let Some(NotificationCommand::Notify(foreign_req)) = rx.recv().await else {
            panic!("missing second notification")
        };
        let Some(NotificationCommand::FoundWindow(fallback)) = rx.recv().await else {
            panic!("missing verified window")
        };
        assert_eq!(foreign_req.id, fallback.id);
        assert!(!fallback.default_action);
        assert!(open_notification(&server, &socket, fallback).await);
        assert_eq!(
            focus_rx.try_recv().unwrap(),
            "/dispatch focuswindow address:0xabc"
        );
        proxy_b
            .call::<_, _, ()>("CloseNotification", &(old_id,))
            .await
            .unwrap();

        let id = notify_test(&proxy_a, old_id, &["default", "Open"]).await;
        assert_eq!(id, old_id);
        let Some(NotificationCommand::Notify(req)) = rx.recv().await else {
            panic!("missing replacement notification")
        };
        let Some(NotificationCommand::FoundWindow(target)) = rx.recv().await else {
            panic!("missing replacement window")
        };
        assert_eq!(req.id, target.id);
        assert!(!open_notification(&server, &socket, old_target).await);
        assert!(focus_rx.try_recv().is_err());
        assert!(open_notification(&server, &socket, target.clone()).await);
        assert_eq!(
            focus_rx.try_recv().unwrap(),
            "/dispatch focuswindow address:0xabc"
        );
        assert_eq!(
            focus_rx.try_recv().unwrap(),
            r#"/eval hl.dispatch(hl.dsp.focus({window = "address:0xabc"}))"#
        );
        let message = timeout(Duration::from_secs(2), signals_a.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            message.body().deserialize::<(u32, String)>().unwrap(),
            (id, "default".into())
        );
        assert!(
            timeout(Duration::from_millis(80), signals_b.next())
                .await
                .is_err()
        );

        drop(signals_a);
        drop(proxy_a);
        client_a.close().await.unwrap();
        assert!(matches!(
            timeout(Duration::from_secs(2), rx.recv()).await.unwrap(),
            Some(NotificationCommand::SenderGone(owner)) if owner == target.sender
        ));
        assert!(!open_notification(&server, &socket, target).await);
        focus.abort();
        std::fs::remove_file(socket).unwrap();
    }
}
