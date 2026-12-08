//! Drawing for the non-interactive portion of visible handoff.
//!
//! A caller must present this on a dedicated overlay with an explicitly empty
//! input region. The Stop control belongs on a separate, interactive surface.
use crate::handoff::{HandoffMode, HandoffView};
use crate::{Canvas, Color, Point, Rect};

pub const ORANGE: Color = [255, 136, 53, 255];
const DARK: Color = [24, 15, 10, 255];

pub enum PointerCue {
    /// The display position is known for the current authorized target.
    Absolute(Point),
    /// The target requested relative pointer motion; no absolute point is known.
    Captured,
    Hidden,
}

fn intersection(a: Rect, b: Rect) -> Option<Rect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let w = (a.x + a.width).min(b.x + b.width) - x;
    let h = (a.y + a.height).min(b.y + b.height) - y;
    (w > 0.0 && h > 0.0).then_some(Rect::new(x, y, w, h))
}

pub fn workspace_fill(view: Option<&HandoffView<'_>>, workspace: i32) -> Option<Color> {
    view.filter(|v| v.workspace == workspace && v.mode == HandoffMode::Driving)
        .map(|_| ORANGE)
}

/// The supplied target rectangle is in compositor-global logical coordinates.
/// The transparent canvas corresponds to one output's physical-pixel size.
/// The caller supplies an unobscured, freshly observed, exact target only.
/// The badge stays on the output containing the window's upper-right corner.
pub fn draw_target(
    canvas: &mut Canvas,
    output: Rect,
    scale: f32,
    view: Option<&HandoffView<'_>>,
    target: Option<Rect>,
    pointer: PointerCue,
) {
    canvas.clear();
    let Some(view) = view.filter(|v| v.mode == HandoffMode::Driving) else {
        return;
    };
    let Some(target) = target else { return };
    if !scale.is_finite() || scale <= 0.0 || intersection(output, target).is_none() {
        return;
    }

    let local = |r: Rect| {
        Rect::new(
            (r.x - output.x) * scale,
            (r.y - output.y) * scale,
            r.width * scale,
            r.height * scale,
        )
    };
    let width = 3.0_f32.min(target.width / 2.0).min(target.height / 2.0);
    for edge in [
        Rect::new(target.x, target.y, target.width, width),
        Rect::new(
            target.x,
            target.y + target.height - width,
            target.width,
            width,
        ),
        Rect::new(target.x, target.y, width, target.height),
        Rect::new(
            target.x + target.width - width,
            target.y,
            width,
            target.height,
        ),
    ] {
        if let Some(clipped) = intersection(edge, output) {
            canvas.fill_rect(local(clipped), ORANGE);
        }
    }

    let badge = Rect::new(target.x + target.width - 38.0, target.y + 8.0, 30.0, 30.0);
    if target.width >= 46.0
        && target.height >= 46.0
        && output.contains(Point::new(badge.x, badge.y))
        && output.contains(Point::new(badge.x + badge.width, badge.y + badge.height))
    {
        let badge = local(badge);
        canvas.fill_circle(badge.center(), 15.0 * scale, ORANGE);
        canvas.fill_circle(badge.center(), 13.0 * scale, DARK);
        let label: String = if matches!(pointer, PointerCue::Captured) {
            "+".into()
        } else {
            view.agent
                .chars()
                .find(|c| !c.is_whitespace())
                .into_iter()
                .collect()
        };
        canvas.draw_text_centered(&label, badge, "sans-serif", 14.0 * scale, ORANGE);
    }

    if let PointerCue::Absolute(p) = pointer
        && output.contains(p)
        && target.contains(p)
    {
        let p = local(Rect::new(p.x, p.y, 0.0, 0.0));
        let center = Point::new(p.x, p.y);
        // Draw a ring, not a replacement cursor.
        let mut path = tiny_skia::PathBuilder::new();
        path.push_circle(center.x, center.y, 9.0 * scale);
        if let Some(path) = path.finish() {
            let mut paint = tiny_skia::Paint::default();
            paint.set_color_rgba8(ORANGE[0], ORANGE[1], ORANGE[2], ORANGE[3]);
            canvas.pixmap_mut().stroke_path(
                &path,
                &paint,
                &tiny_skia::Stroke {
                    width: 2.0 * scale,
                    ..Default::default()
                },
                tiny_skia::Transform::identity(),
                None,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handoff::{HandoffAuthority, HandoffTarget, TargetObservation};
    use std::num::{NonZeroU32, NonZeroU64};
    use std::time::{Duration, Instant};

    #[test]
    fn displaced_scaled_outputs_clip_outer_frame_without_inventing_seam() {
        let now = Instant::now();
        let mut authority = HandoffAuthority::default();
        let target = HandoffTarget {
            compositor: "fixture".into(),
            surface: NonZeroU64::new(10).unwrap(),
            pid: NonZeroU32::new(3).unwrap(),
            process_start: NonZeroU64::new(1).unwrap(),
        };
        let id = authority
            .start(
                target.clone(),
                "Sentinel".into(),
                Duration::from_secs(9),
                now,
                TargetObservation::Visible {
                    identity: &target,
                    workspace: 4,
                    focused: true,
                },
            )
            .unwrap();
        let output = Rect::new(-100.0, 30.0, 100.0, 100.0);
        let bounds = Rect::new(-20.0, 40.0, 130.0, 70.0);
        let mut canvas = Canvas::new(200, 200);
        let view = authority.view(now).unwrap();
        assert_eq!(workspace_fill(Some(&view), 4), Some(ORANGE));
        assert_eq!(workspace_fill(Some(&view), 5), None);
        draw_target(
            &mut canvas,
            output,
            2.0,
            Some(&view),
            Some(bounds),
            PointerCue::Hidden,
        );
        assert_eq!(canvas.pixmap().pixel(161, 22).unwrap().alpha(), 255);
        assert_eq!(canvas.pixmap().pixel(199, 80).unwrap().alpha(), 0);
        assert_eq!(canvas.pixmap().pixel(199, 22).unwrap().alpha(), 255);
        assert!(authority.stop(id));
        draw_target(
            &mut canvas,
            output,
            2.0,
            authority.view(now).as_ref(),
            Some(bounds),
            PointerCue::Hidden,
        );
        assert!(canvas.data().iter().all(|value| *value == 0));
    }
}
