//! Optional, bounded assistant for the host-advertised power profiles.
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use hyprdeck_core::{InputEvent, MouseButton, Pixmap, Point, Rect, ThemeContext};

use crate::render_utils as draw;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Profile {
    Performance,
    Balanced,
    Saver,
}

impl Profile {
    const ORDER: [Self; 3] = [Self::Performance, Self::Balanced, Self::Saver];

    fn id(self) -> &'static str {
        match self {
            Self::Performance => "performance",
            Self::Balanced => "balanced",
            Self::Saver => "power-saver",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Performance => "Performance",
            Self::Balanced => "Balanced",
            Self::Saver => "Power Saver",
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ProfileSnapshot {
    available: Vec<Profile>,
    active: Option<Profile>,
}

fn parse_profiles(stdout: &str) -> ProfileSnapshot {
    let mut found = Vec::new();
    let mut active = None;
    for line in stdout.lines() {
        let (is_active, name) = match line.trim().strip_prefix('*') {
            Some(name) => (true, name.trim()),
            None => (false, line.trim()),
        };
        let Some(name) = name.strip_suffix(':') else {
            continue;
        };
        if let Some(profile) = Profile::ORDER.iter().copied().find(|p| p.id() == name) {
            found.push(profile);
            if is_active {
                active = Some(profile);
            }
        }
    }
    ProfileSnapshot {
        available: Profile::ORDER
            .into_iter()
            .filter(|profile| found.contains(profile))
            .collect(),
        active,
    }
}

fn inline_active_area(title: Rect, label_width: f32, active_width: f32) -> Option<Rect> {
    let active_width = active_width.ceil() + 1.;
    (label_width + 12. + active_width <= title.width).then_some(Rect::new(
        title.x + title.width - active_width,
        title.y,
        active_width,
        title.height,
    ))
}

async fn operation(args: &[&str]) -> Option<String> {
    // No shell, privilege escalation, or writes apart from a specific user selection.
    let mut command = tokio::process::Command::new("powerprofilesctl");
    command.args(args).env("LC_ALL", "C").kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(2), command.output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() || out.stdout.len() > 16_384 {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

type PendingProfile = (Option<Profile>, Receiver<(ProfileSnapshot, bool)>);

#[derive(Default)]
pub(super) struct PowerProfiles {
    snapshot: ProfileSnapshot,
    last_read: Option<Instant>,
    pending: Option<PendingProfile>,
    selection_error: bool,
    hover: Option<Profile>,
}

impl PowerProfiles {
    pub(super) const HEIGHT: f32 = 112.;

    pub(super) fn focus_label(&self) -> &str {
        self.snapshot.active.map_or_else(
            || {
                if self.last_read.is_none() {
                    "Checking profile…"
                } else {
                    "Profile unavailable"
                }
            },
            Profile::label,
        )
    }

    fn start(&mut self, selection: Option<Profile>) -> bool {
        if self.pending.is_some() {
            return false;
        }
        let (send, receive) = mpsc::sync_channel(1);
        if std::thread::Builder::new()
            .name("hyprdeck-power-profiles".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .ok()
                    .map(|runtime| {
                        runtime.block_on(async {
                            let result = if let Some(profile) = selection {
                                operation(&["set", profile.id()]).await.is_some()
                            } else {
                                true
                            };
                            let snapshot = operation(&["list"])
                                .await
                                .map_or_else(ProfileSnapshot::default, |output| {
                                    parse_profiles(&output)
                                });
                            let failed = selection
                                .is_some_and(|profile| !result || snapshot.active != Some(profile));
                            (snapshot, failed)
                        })
                    })
                    .unwrap_or_else(|| (ProfileSnapshot::default(), selection.is_some()));
                let _ = send.send(result);
            })
            .is_err()
        {
            self.last_read = Some(Instant::now());
            return false;
        }
        self.pending = Some((selection, receive));
        true
    }

    pub(super) fn update(&mut self) -> bool {
        if let Some((requested, receive)) = &self.pending {
            let (new, failed) = match receive.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => {
                    (ProfileSnapshot::default(), requested.is_some())
                }
            };
            if requested.is_some() {
                self.selection_error = failed;
            }
            let changed = self.snapshot != new || requested.is_some() || self.last_read.is_none();
            self.snapshot = new;
            self.last_read = Some(Instant::now());
            self.pending = None;
            return changed;
        }
        if self
            .last_read
            .is_none_or(|last| last.elapsed() >= Duration::from_secs(5))
        {
            self.start(None);
        }
        false
    }

    fn buttons(&self, bounds: Rect) -> impl Iterator<Item = (Profile, Rect)> + '_ {
        let count = self.snapshot.available.len() as f32;
        let gap = 6.;
        let width = ((bounds.width - 20. - (count - 1.) * gap) / count.max(1.)).max(0.);
        self.snapshot
            .available
            .iter()
            .copied()
            .enumerate()
            .map(move |(index, profile)| {
                (
                    profile,
                    Rect::new(
                        bounds.x + 10. + index as f32 * (width + gap),
                        bounds.y + 69.,
                        width,
                        28.,
                    ),
                )
            })
    }

    pub(super) fn render(&self, canvas: &mut Pixmap, theme: &ThemeContext, bounds: Rect) {
        let p = &theme.colors.drawer;
        let font = &theme.fonts.family;
        draw::fill_rounded_rect(canvas, bounds, draw::dim_color(p.surface, 235. / 255.), 8.);
        let title = Rect::new(
            bounds.x + 10.,
            bounds.y + 5.,
            (bounds.width - 20.).max(0.),
            26.,
        );
        let title_label = "Power profiles";
        let active = self
            .snapshot
            .active
            .map(|profile| format!("Active: {}", profile.label()));
        let active_inline = active.as_deref().and_then(|active| {
            inline_active_area(
                title,
                draw::measure_text_line(title_label, font, 15.),
                draw::measure_text_line(active, font, 12.),
            )
        });
        let title_width = active_inline.map_or(title.width, |area| area.x - title.x - 12.);
        draw::draw_text_ellipsis(
            canvas,
            title_label,
            Rect::new(title.x, title.y, title_width, title.height),
            font,
            15.,
            p.accent,
        );
        let active_stacked = active.is_some() && active_inline.is_none();
        if let Some(active) = active.as_deref() {
            if let Some(area) = active_inline {
                // This rectangle was sized with the actual shaped glyphs. The generic
                // ellipsis helper uses an approximation that can clip even when they fit.
                draw::draw_text(canvas, active, area, font, 12., p.muted);
            } else {
                let area = Rect::new(title.x, bounds.y + 30., title.width, 18.);
                draw::draw_text_ellipsis(canvas, active, area, font, 12., p.muted);
            }
        }
        let note = if self.selection_error {
            Some("Couldn’t change profile. Check system permissions or policy.")
        } else if self
            .pending
            .as_ref()
            .is_some_and(|(requested, _)| requested.is_some())
        {
            Some("Applying profile…")
        } else if active.is_some() {
            None
        } else if self.last_read.is_none() {
            Some("Checking available profiles…")
        } else {
            Some("No system power profiles available.")
        };
        if let Some(note) = note {
            draw::draw_text_ellipsis(
                canvas,
                note,
                Rect::new(
                    title.x,
                    bounds.y + if active_stacked { 48. } else { 30. },
                    title.width,
                    18.,
                ),
                font,
                12.,
                p.muted,
            );
        }
        for (profile, button) in self.buttons(bounds) {
            let active = self.snapshot.active == Some(profile);
            let ink = draw::paint_control(
                canvas,
                button,
                theme,
                if active {
                    draw::ControlRole::Selected
                } else {
                    draw::ControlRole::Secondary
                },
                self.hover == Some(profile),
                false,
            );
            draw::draw_text_centered(
                canvas,
                profile.label(),
                button.inset(2., 0., 2., 0.),
                font,
                12.,
                ink,
            );
        }
    }

    pub(super) fn handle_event(&mut self, event: &InputEvent, bounds: Rect) -> bool {
        let target = |x, y| {
            self.buttons(bounds)
                .find_map(|(profile, rect)| rect.contains(Point::new(x, y)).then_some(profile))
        };
        match *event {
            InputEvent::MouseMove { x, y } => {
                let next = target(x, y);
                std::mem::replace(&mut self.hover, next) != next
            }
            InputEvent::MousePress {
                x,
                y,
                button: MouseButton::Left,
            } => {
                let Some(profile) = target(x, y) else {
                    return false;
                };
                if self.snapshot.active != Some(profile) && self.start(Some(profile)) {
                    self.selection_error = false;
                }
                true
            }
            _ => false,
        }
    }

    pub(super) fn pointer_left(&mut self) -> bool {
        self.hover.take().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn active_profile_is_right_aligned_or_stacks_when_title_and_status_wont_fit() {
        let bounds = Rect::new(10., 5., 320., 26.);
        let active = inline_active_area(bounds, 100., 115.).unwrap();
        assert_eq!(active.y, bounds.y);
        assert_eq!(active.x + active.width, bounds.x + bounds.width);
        assert!(active.x >= bounds.x + 112.);
        assert!(inline_active_area(Rect::new(10., 5., 210., 26.), 100., 115.).is_none());
    }

    #[test]
    fn parser_ignores_unknown_profiles_and_supports_xena_without_performance() {
        let snapshot = parse_profiles(
            "* balanced:\n    PlatformDriver:\tplaceholder\n\n  power-saver:\n    PlatformDriver: placeholder\n  custom:\n",
        );
        assert_eq!(snapshot.available, [Profile::Balanced, Profile::Saver]);
        assert_eq!(snapshot.active, Some(Profile::Balanced));
        assert_eq!(
            parse_profiles("  power-saver:\n* performance:\n").active,
            Some(Profile::Performance)
        );
        assert_eq!(parse_profiles("unavailable"), ProfileSnapshot::default());
    }
}
