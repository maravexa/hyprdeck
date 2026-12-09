//! Small vector marks that do not depend on system emoji glyphs.

use hyprdeck_core::{Pixmap, Point, Rect};

use crate::render_utils as draw;

pub(super) const DISCORDIAN_YELLOW: [u8; 4] = [255, 255, 0, 255];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum HolidayIcon {
    Apple,
    Firework,
    Podium,
    Capitol,
    Wreath,
    BrokenChain,
    Flag,
    Hammer,
    Ship,
    Medal,
    Turkey,
    Pine,
    Clover,
}

impl HolidayIcon {
    pub(super) fn paint(self, canvas: &mut Pixmap, bounds: Rect, color: [u8; 4]) {
        let size = bounds.width.min(bounds.height);
        let node =
            |x: f32, y: f32| Point::new(bounds.x + x * size / 12., bounds.y + y * size / 12.);
        let path = |canvas: &mut Pixmap, points: &[(f32, f32)]| {
            for edge in points.windows(2) {
                draw::draw_line(
                    canvas,
                    node(edge[0].0, edge[0].1),
                    node(edge[1].0, edge[1].1),
                    color,
                    (size * 0.11).max(0.76),
                );
            }
        };
        let dot = |canvas: &mut Pixmap, x, y, r: f32| {
            draw::fill_circle(canvas, node(x, y), r * size / 12., color);
        };
        match self {
            Self::Apple => {
                dot(canvas, 4.2, 6.9, 2.8);
                dot(canvas, 7.8, 6.9, 2.8);
                dot(canvas, 6., 8.3, 2.5);
                path(canvas, &[(5.9, 4.5), (6.5, 2.), (8.8, 1.3)]);
            }
            Self::Firework => {
                for (x, y) in [
                    (6., 1.1),
                    (9.6, 2.1),
                    (11., 5.5),
                    (9.7, 9.2),
                    (6., 10.8),
                    (2.4, 9.2),
                    (1., 5.5),
                    (2.4, 2.1),
                ] {
                    let dx = (x - 6.) * 0.43;
                    let dy = (y - 6.) * 0.43;
                    path(canvas, &[(6. + dx, 6. + dy), (x, y)]);
                }
                dot(canvas, 6., 6., 0.7);
            }
            Self::Podium => {
                path(
                    canvas,
                    &[(1.2, 5.), (10.8, 5.), (9.2, 10.6), (2.8, 10.6), (1.2, 5.)],
                );
                path(canvas, &[(6.8, 5.), (6.8, 2.6), (8.2, 1.3)]);
                dot(canvas, 8.5, 1.4, 0.9);
            }
            Self::Capitol => {
                path(canvas, &[(1., 4.5), (6., 1.), (11., 4.5), (1., 4.5)]);
                for x in [2.9, 6., 9.1] {
                    path(canvas, &[(x, 5.8), (x, 9.1)]);
                }
                path(canvas, &[(1., 10.4), (11., 10.4)]);
            }
            Self::Wreath => {
                path(
                    canvas,
                    &[(5.3, 10.8), (2.9, 9.4), (1.4, 6.2), (2.9, 3.), (4.4, 2.)],
                );
                path(
                    canvas,
                    &[(6.7, 10.8), (9.1, 9.4), (10.6, 6.2), (9.1, 3.), (7.6, 2.)],
                );
                for (x, y) in [(3., 5.), (2.7, 7.2), (9., 5.), (9.3, 7.2)] {
                    dot(canvas, x, y, 1.1);
                }
            }
            Self::BrokenChain => {
                path(
                    canvas,
                    &[
                        (5., 6.7),
                        (3.2, 8.5),
                        (2.1, 8.4),
                        (1.2, 7.5),
                        (1.2, 6.5),
                        (3.4, 4.3),
                        (4.7, 4.3),
                    ],
                );
                path(
                    canvas,
                    &[
                        (7., 5.3),
                        (8.8, 3.5),
                        (9.9, 3.6),
                        (10.8, 4.5),
                        (10.8, 5.5),
                        (8.6, 7.7),
                        (7.3, 7.7),
                    ],
                );
                path(canvas, &[(5.5, 2.1), (6.1, 3.6)]);
                path(canvas, &[(6.5, 9.9), (5.9, 8.4)]);
            }
            Self::Flag => {
                path(
                    canvas,
                    &[(2., 10.9), (2., 1.1), (10.8, 1.1), (10.8, 7.), (2., 7.)],
                );
                path(canvas, &[(5.5, 3.1), (10.6, 3.1)]);
                path(canvas, &[(2.1, 5.1), (10.6, 5.1)]);
                dot(canvas, 3.9, 3.1, 0.85);
            }
            Self::Hammer => {
                path(canvas, &[(1.9, 10.4), (7.2, 4.9)]);
                path(
                    canvas,
                    &[(5.1, 2.4), (6.5, 1.), (10.9, 5.4), (9.5, 6.8), (5.1, 2.4)],
                );
                path(canvas, &[(6., 2.4), (9.9, 6.1)]);
            }
            Self::Ship => {
                path(
                    canvas,
                    &[(1., 8.2), (11., 8.2), (8.8, 10.7), (3.2, 10.7), (1., 8.2)],
                );
                path(canvas, &[(6.2, 1.), (6.2, 7.)]);
                path(canvas, &[(5.8, 1.3), (2.4, 6.5), (5.8, 6.5)]);
                path(canvas, &[(7.5, 2.5), (9.9, 6.5), (7.5, 6.5)]);
            }
            Self::Medal => {
                path(canvas, &[(2.7, 1.1), (4., 5.3), (8., 5.3), (9.3, 1.1)]);
                dot(canvas, 6., 8.4, 2.75);
            }
            Self::Turkey => {
                for (x, y) in [(2.4, 5.), (3.1, 3.), (5., 2.), (6.9, 3.), (8., 4.8)] {
                    path(canvas, &[(5.6, 8.), (x, y), (x + 0.8, y + 1.)]);
                }
                dot(canvas, 6.1, 7.8, 2.55);
                dot(canvas, 9.2, 6.4, 1.3);
                path(canvas, &[(4.9, 10.1), (4.4, 11.)]);
                path(canvas, &[(7.1, 10.1), (7.7, 11.)]);
            }
            Self::Pine => {
                path(
                    canvas,
                    &[
                        (6., 0.9),
                        (8.6, 4.3),
                        (7.4, 4.3),
                        (10.5, 7.5),
                        (9., 7.5),
                        (11., 9.4),
                        (1., 9.4),
                        (3., 7.5),
                        (1.5, 7.5),
                        (4.6, 4.3),
                        (3.4, 4.3),
                        (6., 0.9),
                    ],
                );
                path(canvas, &[(6., 9.4), (6., 11.2)]);
            }
            Self::Clover => {
                for (x, y) in [(4.2, 3.4), (7.7, 3.4), (4.2, 6.8), (7.7, 6.8)] {
                    dot(canvas, x, y, 2.15);
                }
                path(canvas, &[(6., 6.), (6.6, 9.6), (5.7, 11.)]);
            }
        }
    }
}
