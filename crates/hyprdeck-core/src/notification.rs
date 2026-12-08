//! Desktop-notification state, placement, and rendering primitives.
//!
//! The D-Bus service and Wayland surface lifecycle stay in the binary crate;
//! this module deliberately owns only deterministic, testable policy.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::{Canvas, NotificationAnchor, NotificationConfig, Rect, ThemeContext};

/// A notification action supplied as alternating `key`, `label` values by the
/// Desktop Notifications D-Bus API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationAction {
    pub key: String,
    pub label: String,
}

/// A request received from the desktop-notification D-Bus service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationRequest {
    pub id: u32,
    pub app_name: String,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub actions: Vec<NotificationAction>,
    /// Freedesktop timeout semantics: negative = server default, zero = never.
    pub expire_timeout_ms: i32,
}

/// A notification with its calculated deadline.
#[derive(Debug, Clone)]
pub struct Notification {
    pub id: u32,
    pub app_name: String,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub actions: Vec<NotificationAction>,
    expires_at: Option<Instant>,
    agent_reload: bool,
}

impl Notification {
    fn from_request(
        request: NotificationRequest,
        config: &NotificationConfig,
        now: Instant,
    ) -> Self {
        let timeout_ms = match request.expire_timeout_ms {
            timeout if timeout < 0 => config.default_timeout_ms,
            0 => 0,
            timeout => timeout as u32,
        };
        Self {
            id: request.id,
            app_name: request.app_name,
            app_icon: request.app_icon,
            summary: request.summary,
            body: request.body,
            actions: request.actions,
            agent_reload: false,
            expires_at: (timeout_ms > 0)
                .then(|| now + Duration::from_millis(u64::from(timeout_ms))),
        }
    }

    /// Whether the compositor should present this as a local reload receipt.
    pub fn is_agent_reload(&self) -> bool {
        self.agent_reload
    }

    fn expired(&self, now: Instant) -> bool {
        self.expires_at.is_some_and(|deadline| deadline <= now)
    }
}

/// Result of replacing, inserting, or expiring notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationChange {
    Added(u32),
    Replaced(u32),
    Closed(u32),
}

/// Queue model used by the Wayland runtime and D-Bus service bridge.
#[derive(Debug, Default)]
pub struct NotificationCenter {
    notifications: VecDeque<Notification>,
}

impl NotificationCenter {
    pub fn notify(
        &mut self,
        request: NotificationRequest,
        config: &NotificationConfig,
        now: Instant,
    ) -> NotificationChange {
        let id = request.id;
        let notification = Notification::from_request(request, config, now);
        if let Some(existing) = self.notifications.iter_mut().find(|item| item.id == id) {
            *existing = notification;
            NotificationChange::Replaced(id)
        } else {
            self.notifications.push_back(notification);
            NotificationChange::Added(id)
        }
    }

    /// Show a distinct local reload receipt. ID 0 is not issued by the
    /// desktop-notification service, so applications cannot replace it.
    pub fn notify_agent_reload(
        &mut self,
        display_lines: impl IntoIterator<Item = String>,
        now: Instant,
    ) {
        self.close(0);
        self.notifications.push_back(Notification {
            id: 0,
            app_name: "HyprDeck".into(),
            app_icon: String::new(),
            summary: "HyprDeck reloaded by an agent".into(),
            body: display_lines
                .into_iter()
                .take(3)
                .collect::<Vec<_>>()
                .join("\n"),
            actions: Vec::new(),
            expires_at: Some(now + Duration::from_secs(8)),
            agent_reload: true,
        });
    }

    pub fn close(&mut self, id: u32) -> Option<NotificationChange> {
        let index = self.notifications.iter().position(|item| item.id == id)?;
        self.notifications.remove(index);
        Some(NotificationChange::Closed(id))
    }

    pub fn expire(&mut self, now: Instant) -> Vec<NotificationChange> {
        let mut expired = Vec::new();
        self.notifications.retain(|notification| {
            let keep = !notification.expired(now);
            if !keep {
                expired.push(NotificationChange::Closed(notification.id));
            }
            keep
        });
        expired
    }

    /// Newest notifications appear closest to the configured anchor.
    pub fn visible(&self, max_visible: usize) -> impl Iterator<Item = &Notification> {
        self.notifications.iter().rev().take(max_visible)
    }

    pub fn len(&self) -> usize {
        self.notifications.len()
    }

    pub fn is_empty(&self) -> bool {
        self.notifications.is_empty()
    }
}

/// Pixel size of the compact, two-line notification surface.
pub const NOTIFICATION_HEIGHT: u32 = 96;

/// A layer-shell independent position derived from a configured anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotificationPlacement {
    pub anchor: NotificationAnchor,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub left: i32,
}

/// Compute layer-shell margins for one item in a notification stack.
pub fn notification_placement(
    config: &NotificationConfig,
    output_width: u32,
    item_index: usize,
    item_height: u32,
) -> NotificationPlacement {
    let stack_offset = item_index.saturating_mul(item_height as usize + config.gap as usize) as i32;
    let x = config.margin_x as i32 + config.offset_x;
    let y = config.margin_y as i32 + config.offset_y;
    let centered_left =
        ((output_width.saturating_sub(config.width) / 2) as i32 + config.offset_x).max(0);

    match config.anchor {
        NotificationAnchor::TopLeft => NotificationPlacement {
            anchor: config.anchor,
            top: y + stack_offset,
            right: 0,
            bottom: 0,
            left: x,
        },
        NotificationAnchor::TopCenter => NotificationPlacement {
            anchor: config.anchor,
            top: y + stack_offset,
            right: 0,
            bottom: 0,
            left: centered_left,
        },
        NotificationAnchor::TopRight => NotificationPlacement {
            anchor: config.anchor,
            top: y + stack_offset,
            right: x,
            bottom: 0,
            left: 0,
        },
        NotificationAnchor::BottomLeft => NotificationPlacement {
            anchor: config.anchor,
            top: 0,
            right: 0,
            bottom: y + stack_offset,
            left: x,
        },
        NotificationAnchor::BottomCenter => NotificationPlacement {
            anchor: config.anchor,
            top: 0,
            right: 0,
            bottom: y + stack_offset,
            left: centered_left,
        },
        NotificationAnchor::BottomRight => NotificationPlacement {
            anchor: config.anchor,
            top: 0,
            right: x,
            bottom: y + stack_offset,
            left: 0,
        },
    }
}

/// Render one compact notification using the currently selected panel theme.
pub fn render_notification(canvas: &mut Canvas, notification: &Notification, theme: &ThemeContext) {
    canvas.clear();
    let bounds = Rect::new(0.0, 0.0, canvas.width() as f32, canvas.height() as f32);
    canvas.fill_rounded_rect_alpha(
        bounds,
        if notification.agent_reload {
            [24, 15, 10, 255]
        } else {
            theme.colors.background
        },
        theme.border_radius.max(6.0),
        if notification.agent_reload {
            1.0
        } else {
            theme.opacity
        },
    );

    let accent = Rect::new(0.0, 0.0, 4.0, bounds.height);
    let orange = crate::handoff_visual::ORANGE;
    let accent_color = if notification.agent_reload {
        orange
    } else {
        theme.colors.accent
    };
    canvas.fill_rounded_rect(accent, accent_color, 2.0);
    let content_x = 16.0;
    let content_width = (bounds.width - content_x - 12.0).max(1.0);
    let title = if notification.summary.trim().is_empty() {
        &notification.app_name
    } else {
        &notification.summary
    };
    canvas.draw_text_ellipsis(
        title,
        Rect::new(content_x, 10.0, content_width, 30.0),
        theme
            .fonts
            .bold_family
            .as_deref()
            .unwrap_or(&theme.fonts.family),
        theme.fonts.size.max(12.0),
        if notification.agent_reload {
            orange
        } else {
            theme.colors.foreground
        },
    );
    if notification.agent_reload {
        let foreground = [255, 236, 227, 255];
        for (index, line) in notification.body.lines().take(3).enumerate() {
            // Render plain text, not desktop notification markup. Each field
            // gets its own row so a long reason cannot hide a supplied revision.
            canvas.draw_text_ellipsis(
                line,
                Rect::new(content_x, 40.0 + index as f32 * 17.0, content_width, 17.0),
                &theme.fonts.family,
                12.0,
                foreground,
            );
        }
    } else if !notification.body.trim().is_empty() {
        let mut muted = theme.colors.foreground;
        muted[3] = muted[3].min(210);
        canvas.draw_text_ellipsis(
            &notification.body.replace('\n', " "),
            Rect::new(content_x, 46.0, content_width, 28.0),
            &theme.fonts.family,
            (theme.fonts.size - 1.0).max(11.0),
            muted,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> NotificationConfig {
        NotificationConfig {
            enabled: true,
            width: 400,
            gap: 8,
            ..NotificationConfig::default()
        }
    }

    fn request(id: u32, timeout: i32) -> NotificationRequest {
        NotificationRequest {
            id,
            app_name: "app".into(),
            app_icon: String::new(),
            summary: "summary".into(),
            body: "body".into(),
            actions: vec![NotificationAction {
                key: "open".into(),
                label: "Open".into(),
            }],
            expire_timeout_ms: timeout,
        }
    }

    #[test]
    fn replacement_keeps_one_item_and_resets_its_deadline() {
        let now = Instant::now();
        let mut center = NotificationCenter::default();
        assert_eq!(
            center.notify(request(7, 5), &config(), now),
            NotificationChange::Added(7)
        );
        assert_eq!(
            center.notify(request(7, 1_000), &config(), now),
            NotificationChange::Replaced(7)
        );
        assert_eq!(center.len(), 1);
        assert!(center.expire(now + Duration::from_millis(10)).is_empty());
    }

    #[test]
    fn expiry_removes_only_elapsed_notifications() {
        let now = Instant::now();
        let mut center = NotificationCenter::default();
        center.notify(request(1, 10), &config(), now);
        center.notify(request(2, 0), &config(), now);
        assert_eq!(
            center.expire(now + Duration::from_millis(11)),
            vec![NotificationChange::Closed(1)]
        );
        assert_eq!(center.len(), 1);
    }

    #[test]
    fn reload_receipt_is_orange_with_a_distinct_id_and_lifetime() {
        use crate::panel::{ColorPalette, FontConfig, Padding, ResolvedModuleStyles};
        let now = Instant::now();
        let mut center = NotificationCenter::default();
        center.notify(request(1, 0), &config(), now);
        center.notify_agent_reload(
            ["Reason: <b>literal</b>".into(), "Revision: 1deca57".into()],
            now,
        );
        let items: Vec<_> = center.visible(3).collect();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, 0);
        assert!(items[0].is_agent_reload());
        assert_eq!(items[0].body, "Reason: <b>literal</b>\nRevision: 1deca57");
        assert!(!items[1].is_agent_reload());
        let theme = ThemeContext {
            colors: ColorPalette {
                background: [240, 240, 240, 255],
                foreground: [0, 0, 0, 255],
                accent: [10, 20, 30, 255],
                urgent: [0, 0, 0, 255],
                separator: [0, 0, 0, 255],
            },
            fonts: FontConfig {
                family: "sans-serif".into(),
                size: 13.,
                bold_family: None,
                mono_family: None,
            },
            padding: Padding::default(),
            border_radius: 0.,
            opacity: 1.,
            icon_slot_size: 26.,
            icon_padding: 3.,
            verbose_text_padding: 3.,
            module_styles: ResolvedModuleStyles::default(),
        };
        let mut canvas = Canvas::new(360, NOTIFICATION_HEIGHT);
        let offset = (360 * 50 + 2) * 4;
        render_notification(&mut canvas, items[0], &theme);
        assert_eq!(
            &canvas.data()[offset..offset + 4],
            &crate::handoff_visual::ORANGE
        );
        render_notification(&mut canvas, items[1], &theme);
        assert_eq!(&canvas.data()[offset..offset + 4], &theme.colors.accent);
        assert_eq!(
            center.expire(now + Duration::from_secs(8)),
            [NotificationChange::Closed(0)]
        );
        assert_eq!(center.len(), 1);
    }

    #[test]
    fn placements_stack_from_the_selected_anchor() {
        let mut config = config();
        config.anchor = NotificationAnchor::BottomRight;
        config.margin_x = 20;
        config.margin_y = 12;
        config.offset_x = -3;
        let first = notification_placement(&config, 1920, 0, 96);
        let second = notification_placement(&config, 1920, 1, 96);
        assert_eq!(first.right, 17);
        assert_eq!(first.bottom, 12);
        assert_eq!(second.bottom, 116);
    }

    #[test]
    fn centered_position_uses_output_width() {
        let mut config = config();
        config.anchor = NotificationAnchor::TopCenter;
        assert_eq!(notification_placement(&config, 1_000, 0, 96).left, 300);
    }
}
