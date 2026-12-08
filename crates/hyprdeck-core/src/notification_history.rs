//! Bounded local notification history, independent of transient toast lifetime.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::Notification;

pub const HISTORY_LIMIT: usize = 256;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct HistoryCard {
    pub key: u64,
    pub app: String,
    pub icon: String,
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
        }
        state.active_keys.insert(id, key);
        state.revision = state.revision.wrapping_add(1);
    }

    pub fn dismiss(&self, key: u64) -> bool {
        let mut state = self.0.lock().expect("notification history lock");
        let Some(index) = state.cards.iter().position(|card| card.key == key) else {
            return false;
        };
        Arc::make_mut(&mut state.cards).remove(index);
        state.revision = state.revision.wrapping_add(1);
        true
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
