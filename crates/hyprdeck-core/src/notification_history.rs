//! Bounded local notification history, independent of transient toast lifetime.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::Notification;
use crate::notification::NotificationOpenTarget;

pub const HISTORY_LIMIT: usize = 256;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct HistoryCard {
    pub key: u64,
    pub app: String,
    pub icon: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub desktop_entry: String,
    /// Wall-clock time when HyprDeck last received this notification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received_unix: Option<i64>,
    pub summary: String,
    pub body: String,
    pub agent_reload: bool,
}

#[derive(Debug, Default)]
struct State {
    revision: u64,
    next_key: u64,
    cards: Arc<Vec<HistoryCard>>,
    // D-Bus IDs only belong to the current daemon lifetime.
    active_keys: HashMap<u32, u64>,
    // Origins are never serialized; only the live daemon can invoke a callback.
    open_targets: HashMap<u64, NotificationOpenTarget>,
}

#[derive(Clone, Debug, Default)]
pub struct NotificationHistory(Arc<Mutex<State>>);

impl NotificationHistory {
    pub fn restore(mut cards: Vec<HistoryCard>) -> Self {
        cards.truncate(HISTORY_LIMIT);
        let mut seen = std::collections::HashSet::new();
        cards.retain_mut(|card| {
            if card.key == 0 || card.key == u64::MAX || !seen.insert(card.key) {
                return false;
            }
            card.sanitize();
            true
        });
        let next_key = cards.iter().map(|card| card.key).max().unwrap_or(0);
        Self(Arc::new(Mutex::new(State {
            next_key,
            cards: Arc::new(cards),
            ..State::default()
        })))
    }

    pub fn snapshot(&self) -> (u64, Arc<Vec<HistoryCard>>) {
        let state = self.0.lock().expect("notification history lock");
        (state.revision, Arc::clone(&state.cards))
    }

    pub(crate) fn remember(&self, notification: &Notification) {
        let mut state = self.0.lock().expect("notification history lock");
        let id = notification.id;
        let key = if id != 0 {
            state.active_keys.get(&id).copied()
        } else {
            None
        };
        let key = key.unwrap_or_else(|| {
            state.next_key = state.next_key.checked_add(1).unwrap_or(1);
            state.next_key
        });
        let mut card = HistoryCard {
            key,
            app: notification.app_name.clone(),
            icon: notification.app_icon.clone(),
            desktop_entry: notification.desktop_entry.clone(),
            received_unix: Some(notification.received_unix()),
            summary: notification.summary.clone(),
            body: notification.body.clone(),
            agent_reload: notification.is_agent_reload(),
        };
        card.sanitize();
        let evicted = {
            let cards = Arc::make_mut(&mut state.cards);
            cards.retain(|card| card.key != key);
            cards.insert(0, card);
            (cards.len() > HISTORY_LIMIT).then(|| cards.pop().expect("overflow card").key)
        };
        if let Some(evicted) = evicted {
            state.active_keys.retain(|_, key| *key != evicted);
            state.open_targets.remove(&evicted);
        }
        state.active_keys.insert(id, key);
        state.open_targets.retain(|_, target| target.id != id);
        if let Some(target) = &notification.open_target {
            state.open_targets.insert(key, target.clone());
        }
        state.revision = state.revision.wrapping_add(1);
    }

    pub fn dismiss(&self, key: u64) -> bool {
        self.dismiss_many([key]) != 0
    }

    /// Dismiss the cards shown by the drawer together, without sweeping in later arrivals.
    pub fn dismiss_many(&self, keys: impl IntoIterator<Item = u64>) -> usize {
        let keys: std::collections::HashSet<_> = keys.into_iter().collect();
        if keys.is_empty() {
            return 0;
        }
        let mut state = self.0.lock().expect("notification history lock");
        let old_len = state.cards.len();
        Arc::make_mut(&mut state.cards).retain(|card| !keys.contains(&card.key));
        let removed = old_len - state.cards.len();
        if removed != 0 {
            state.open_targets.retain(|key, _| !keys.contains(key));
            state.revision = state.revision.wrapping_add(1);
        }
        removed
    }

    /// Test Open eligibility without making a compositor or D-Bus call.
    pub fn can_open(&self, key: u64) -> bool {
        let state = self.0.lock().expect("notification history lock");
        state
            .open_targets
            .get(&key)
            .is_some_and(|target| target.default_action || target.window.is_some())
    }

    /// Check eligibility against current compositor windows when available.
    pub fn can_open_in(&self, key: u64, windows: &[crate::ipc::WindowInfo]) -> bool {
        let state = self.0.lock().expect("notification history lock");
        state.open_targets.get(&key).is_some_and(|target| {
            target.default_action
                || target.window.as_ref().is_some_and(|target_window| {
                    windows.iter().any(|window| {
                        window.address == target_window.address && window.workspace_id >= 0
                    })
                })
        })
    }

    /// Disable fallback for a closed window, retaining any live app callback.
    pub fn reconcile_open_windows(&self, windows: &[crate::ipc::WindowInfo]) -> bool {
        let mut state = self.0.lock().expect("notification history lock");
        if state.open_targets.is_empty() {
            return false;
        }
        let addresses: std::collections::HashSet<_> = windows
            .iter()
            .filter(|window| window.workspace_id >= 0)
            .map(|window| window.address.as_str())
            .collect();
        let mut changed = false;
        for target in state.open_targets.values_mut() {
            if target
                .window
                .as_ref()
                .is_some_and(|window| !addresses.contains(window.address.as_str()))
            {
                target.window = None;
                changed = true;
            }
        }
        if changed {
            state.revision = state.revision.wrapping_add(1);
        }
        changed
    }

    pub fn open_target(&self, key: u64) -> Option<NotificationOpenTarget> {
        let state = self.0.lock().expect("notification history lock");
        state
            .open_targets
            .get(&key)
            .filter(|target| target.default_action || target.window.is_some())
            .cloned()
    }

    /// Resolve a toast's exact sender generation, including a window discovered
    /// after the layer surface was created. Never retarget a stale surface.
    pub fn toast_open_target(
        &self,
        toast: &NotificationOpenTarget,
    ) -> Option<NotificationOpenTarget> {
        let state = self.0.lock().expect("notification history lock");
        state
            .active_keys
            .get(&toast.id)
            .and_then(|key| state.open_targets.get(key))
            .filter(|live| {
                live.sender == toast.sender
                    && live.generation == toast.generation
                    && (live.default_action || live.window.is_some())
            })
            .cloned()
    }

    /// Install only a live lookup belonging to that exact notification revision.
    pub fn set_open_window(&self, resolved: NotificationOpenTarget) -> bool {
        let Some(window) = resolved.window else {
            return false;
        };
        let mut state = self.0.lock().expect("notification history lock");
        let Some(target) = state.open_targets.values_mut().find(|target| {
            target.id == resolved.id
                && target.generation == resolved.generation
                && target.sender == resolved.sender
        }) else {
            return false;
        };
        if target.window.as_ref() == Some(&window) {
            return false;
        }
        target.window = Some(window);
        state.revision = state.revision.wrapping_add(1);
        true
    }

    pub fn revoke_open(&self, id: u32) -> bool {
        self.remove_open_targets(|target| target.id == id)
    }

    pub fn forget_sender(&self, sender: &str) -> bool {
        self.remove_open_targets(|target| target.sender == sender)
    }

    fn remove_open_targets(&self, remove: impl Fn(&NotificationOpenTarget) -> bool) -> bool {
        let mut state = self.0.lock().expect("notification history lock");
        let previous = state.open_targets.len();
        state.open_targets.retain(|_, target| !remove(target));
        let changed = previous != state.open_targets.len();
        if changed {
            state.revision = state.revision.wrapping_add(1);
        }
        changed
    }

    pub(crate) fn forget_toast(&self, id: u32) {
        self.0
            .lock()
            .expect("notification history lock")
            .active_keys
            .remove(&id);
    }

    pub(crate) fn dismissed_toast(&self, id: u32) -> bool {
        let state = self.0.lock().expect("notification history lock");
        state
            .active_keys
            .get(&id)
            .is_some_and(|key| !state.cards.iter().any(|card| card.key == *key))
    }
}

impl HistoryCard {
    fn sanitize(&mut self) {
        self.app = plain(&self.app, 96);
        self.icon = plain(&self.icon, 96);
        if !valid_desktop_entry(&self.desktop_entry) {
            self.desktop_entry.clear();
        }
        self.summary = plain(&self.summary, 240);
        self.body = plain(&self.body, 1_200);
    }
}

fn plain(text: &str, limit: usize) -> String {
    text.chars().filter(|c| !matches!(c, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .take(limit)
        .map(|c| if c.is_control() && c != '\n' { ' ' } else { c })
        .collect()
}

/// Desktop entry hints are identifiers, never file paths, commands, or URLs.
pub fn valid_desktop_entry(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

#[cfg(test)]
mod toast_tests {
    use super::*;
    use crate::{NotificationCenter, NotificationConfig, NotificationRequest};

    #[test]
    fn toast_lookup_uses_exact_generation_and_respects_dismissal() {
        let history = NotificationHistory::default();
        let mut center = NotificationCenter::with_history(history.clone());
        let old = NotificationOpenTarget {
            id: 9,
            sender: ":1.9".into(),
            generation: 1,
            default_action: true,
            window: None,
        };
        let request = |target: NotificationOpenTarget| NotificationRequest {
            id: target.id,
            app_name: "Test".into(),
            app_icon: String::new(),
            desktop_entry: String::new(),
            summary: "Fixture".into(),
            body: "A test toast".into(),
            actions: Vec::new(),
            expire_timeout_ms: 0,
            open_target: Some(target),
        };
        let mut new = old.clone();
        new.generation = 2;
        let config = NotificationConfig::default();
        center.notify(request(old.clone()), &config, std::time::Instant::now());
        assert_eq!(history.toast_open_target(&old), Some(old.clone()));
        center.notify(request(new.clone()), &config, std::time::Instant::now());
        assert!(history.toast_open_target(&old).is_none());
        assert_eq!(history.toast_open_target(&new), Some(new.clone()));
        history.dismiss(history.snapshot().1[0].key);
        assert!(history.toast_open_target(&new).is_none());
    }
}
