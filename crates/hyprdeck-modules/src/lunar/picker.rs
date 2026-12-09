use super::{
    LunarConfig,
    observer::Observer,
    places::{self, Place, SearchError},
};
use hyprdeck_core::keymod;
use std::{path::PathBuf, sync::mpsc};
use unicode_segmentation::UnicodeSegmentation;

pub(super) const ROWS: usize = places::LIMIT + 1;

pub(crate) struct ObserverPicker {
    configured: Observer,
    current: Observer,
    is_default: bool,
    config_path: Option<PathBuf>,
    pub open: bool,
    pub query: String,
    pub(super) rows: Vec<Choice>,
    pub highlight: usize,
    hint: &'static str,
    pending: Option<mpsc::Receiver<places::Results>>,
    accept_pending: bool,
}

pub(super) enum Choice {
    Default,
    Place(Place),
}

impl ObserverPicker {
    pub fn new(config: &LunarConfig) -> Self {
        let configured = Observer::from_config(config);
        Self {
            current: configured.clone(),
            is_default: true,
            configured,
            config_path: places::path_override(config.places_path.as_deref()),
            open: false,
            query: String::new(),
            rows: Vec::new(),
            highlight: 0,
            hint: "",
            pending: None,
            accept_pending: false,
        }
    }

    pub fn current(&self) -> &Observer {
        &self.current
    }

    pub(crate) fn memorized(&self) -> Option<Observer> {
        (!self.is_default).then(|| self.current.clone())
    }

    pub(crate) fn restore(&mut self, observer: Observer) {
        self.current = observer;
        self.is_default = false;
    }

    pub(super) fn label(&self, row: &Choice) -> String {
        match row {
            Choice::Default => format!("{} · Default", self.configured.label),
            Choice::Place(place) => place.label.clone(),
        }
    }

    pub(crate) fn row_count(&self) -> usize {
        self.rows.len()
    }

    pub fn hint(&self) -> &str {
        self.hint
    }

    pub fn toggle(&mut self) {
        if self.open {
            self.close();
        } else {
            self.open = true;
            self.query.clear();
            self.find();
        }
    }

    pub fn close(&mut self) {
        self.open = false;
        self.pending = None;
        self.accept_pending = false;
    }

    fn find(&mut self) {
        self.pending = None;
        self.accept_pending = false;
        self.highlight = 0;
        let query = self.query.trim();
        let quick = self.configured.quick_places();
        self.rows.clear();
        self.hint = "↑↓ Choose  ·  Enter Apply  ·  Esc Close";
        if query.is_empty() {
            self.rows.push(Choice::Default);
            self.rows
                .extend(quick.into_iter().take(ROWS - 1).map(Choice::Place));
            return;
        }

        match manual_coordinates(query) {
            Manual::Valid(place) => {
                self.rows.push(Choice::Place(place));
                self.hint = "Coordinates use the device clock.";
                return;
            }
            Manual::Invalid => {
                self.hint = "Use latitude ±90, longitude ±180.";
                return;
            }
            Manual::Text => {}
        }

        let normalized = places::city_key(query);
        self.rows.extend(
            quick
                .into_iter()
                .filter(|p| places::city_key(&p.label).starts_with(&normalized))
                .take(places::LIMIT)
                .map(Choice::Place),
        );
        if normalized.chars().count() < 2 {
            self.hint = "Type at least two characters.";
            return;
        }
        self.pending = self
            .config_path
            .as_ref()
            .and_then(|p| places::search(p, query));
        self.hint = if self.pending.is_some() {
            "Searching offline…"
        } else {
            "Offline place database unavailable."
        };
    }

    pub fn apply(&mut self, row: usize) -> bool {
        self.current = match self.rows.get(row) {
            Some(Choice::Default) => {
                self.is_default = true;
                self.configured.clone()
            }
            Some(Choice::Place(place)) => {
                self.is_default = false;
                Observer::from_place(place)
            }
            None => return false,
        };
        self.close();
        true
    }

    /// (paint changed, observer changed)
    pub fn poll(&mut self) -> (bool, bool) {
        let Some(pending) = &self.pending else {
            return (false, false);
        };
        let found = match pending.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return (false, false),
            Err(mpsc::TryRecvError::Disconnected) => Err(SearchError::Unreadable),
        };
        self.pending = None;
        self.hint = match found {
            Ok(rows) => {
                if !rows.is_empty() {
                    self.rows = rows.into_iter().map(Choice::Place).collect();
                    self.highlight = 0;
                }
                if self.rows.is_empty() {
                    "No matches. Try a city or coordinates."
                } else {
                    "↑↓ Choose  ·  Enter Apply  ·  Esc Close"
                }
            }
            Err(SearchError::Missing) => "Offline place database not installed.",
            Err(SearchError::Unreadable) => "Offline place database could not be read.",
        };
        if std::mem::take(&mut self.accept_pending) && self.apply(self.highlight) {
            return (true, true);
        }
        (true, false)
    }

    /// None leaves the event for the containing drawer; Some(true) installs a new observer.
    pub fn key(&mut self, key: u32, modifiers: u32) -> Option<bool> {
        if !self.open {
            return None;
        }
        if matches!(key, 0xff1b) {
            self.close();
            return Some(false);
        }
        if modifiers & (keymod::CTRL | keymod::ALT | keymod::LOGO) != 0 {
            return None;
        }
        match key {
            0xff0d | 0xff8d => {
                if self.pending.is_some() {
                    self.accept_pending = true;
                    let (_, changed) = self.poll();
                    return Some(changed);
                }
                return Some(self.apply(self.highlight));
            }
            0xff52 | 0xff97 => self.highlight = self.highlight.saturating_sub(1),
            0xff54 | 0xff99 => {
                self.highlight = (self.highlight + 1).min(self.rows.len().saturating_sub(1));
            }
            0xff08 => {
                if let Some((i, _)) = self.query.grapheme_indices(true).next_back() {
                    self.query.truncate(i);
                    self.find();
                }
            }
            _ => {
                let c = printable(key)?;
                if self.query.chars().count() < 96 {
                    self.query.push(c);
                    self.find();
                }
            }
        }
        Some(false)
    }
}

fn printable(key: u32) -> Option<char> {
    let unicode = match key {
        0x20..=0x7e | 0xa0..=0xff => key,
        0x01000100..=0x0110ffff => key & 0x00ff_ffff,
        0xffb0..=0xffb9 => key - 0xffb0 + u32::from('0'),
        0xffae => u32::from('.'),
        0xffad => u32::from('-'),
        0xffab => u32::from('+'),
        0xffac => u32::from(','),
        _ => return None,
    };
    char::from_u32(unicode).filter(|c| !c.is_control())
}

enum Manual {
    Valid(Place),
    Invalid,
    Text,
}

fn manual_coordinates(query: &str) -> Manual {
    let pieces: Vec<_> = if query.contains(',') {
        query.split(',').map(str::trim).collect()
    } else {
        query.split_whitespace().collect()
    };
    let [a, b] = pieces.as_slice() else {
        return Manual::Text;
    };
    match (a.parse::<f64>(), b.parse::<f64>()) {
        (Ok(lat), Ok(lon)) => match Place::coordinates(lat, lon) {
            Some(coords) => Manual::Valid(Place {
                label: format!("{lat:.4}, {lon:.4}"),
                coords,
                zone: None,
            }),
            None => Manual::Invalid,
        },
        _ => Manual::Text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lunar::places::tests::Fixture;
    use std::{
        thread,
        time::{Duration, Instant},
    };

    fn keys(picker: &mut ObserverPicker, text: &str) {
        for c in text.chars() {
            let key = if u32::from(c) <= 0xff {
                c.into()
            } else {
                0x0100_0000 | u32::from(c)
            };
            assert_eq!(picker.key(key, 0), Some(false));
        }
    }

    fn await_result(picker: &mut ObserverPicker) -> bool {
        let until = Instant::now() + Duration::from_secs(3);
        while picker.pending.is_some() {
            let (_, selected) = picker.poll();
            if selected {
                return true;
            }
            assert!(Instant::now() < until, "offline lookup timed out");
            thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn keyboard_can_search_navigate_apply_and_restore_default_without_crossing_cards() {
        let data = Fixture::new();
        let config = LunarConfig {
            places_path: Some(data.0.to_str().unwrap().into()),
            ..Default::default()
        };
        let mut sun = ObserverPicker::new(&config);
        let moon = ObserverPicker::new(&config);
        assert!(sun.pending.is_none());
        assert_eq!(sun.key(0xff0d, 0), None);
        sun.toggle();
        assert!(sun.pending.is_none());
        assert!(sun.label(&sun.rows[0]).ends_with(" · Default"));
        keys(&mut sun, "Springfield");
        assert!(!await_result(&mut sun));
        assert_eq!(sun.rows.len(), 2);
        assert_eq!(sun.key(0xff54, 0), Some(false));
        assert_eq!(sun.key(0xff0d, 0), Some(true));
        assert!(!sun.open);
        assert_eq!(sun.current().label, "Springfield, Massachusetts, US");
        assert_eq!(moon.current().label, "Rochester, NY");
        sun.toggle();
        keys(&mut sun, "14564 US");
        let accepted = sun.key(0xff0d, 0);
        assert!(accepted == Some(true) || await_result(&mut sun));
        assert!(sun.current().label.starts_with("Victor"));
        sun.toggle();
        assert_eq!(sun.key(0xff0d, 0), Some(true));
        assert_eq!(sun.current().label, "Rochester, NY");
    }

    #[test]
    fn manual_coords_and_editing_work_without_database() {
        let mut picker = ObserverPicker::new(&LunarConfig {
            places_path: Some("/nonexistent/hyprdeck-places-fixture.tsv".into()),
            ..Default::default()
        });
        picker.toggle();
        keys(&mut picker, "91, -77.4");
        assert!(picker.rows.is_empty());
        assert!(picker.hint().contains("±90"));
        assert_eq!(picker.key(0xff1b, 0), Some(false));
        picker.toggle();
        keys(&mut picker, "42.98, -77.41x");
        assert_eq!(picker.key(0xff08, 0), Some(false));
        assert!(picker.pending.is_none());
        assert_eq!(picker.key(0xff0d, 0), Some(true));
        assert_eq!(picker.current().label, "42.9800, -77.4100");
        assert!(
            picker
                .current()
                .date_label(1796760000)
                .ends_with("Device time")
        );
        picker.toggle();
        keys(&mut picker, "not present");
        await_result(&mut picker);
        assert!(picker.hint().contains("not installed"));
        assert!(picker.rows.is_empty());
    }
}
