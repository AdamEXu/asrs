// Ported from Chromium m142 (BSD-3-Clause, Copyright The Chromium Authors). See THIRD_PARTY_NOTICES.md.

//! The arrows `NativeThemeFluent::PaintArrowButton` draws on scrollbar and spin buttons where
//! `GetArrowIconTypeface` finds Segoe Fluent Icons: a glyph of that font, antialiased and placed at
//! quarter pixels as `SkFont` draws it. Chromium looks the font up on every platform, but only
//! Windows ships it; elsewhere the buttons keep `PaintArrow`'s triangles.

use gpui_kit::{App, Window};
#[cfg(windows)]
use gpui_kit::{point, px};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

impl Direction {
    /// `kCodePointMap`.
    pub fn code_point(self) -> char {
        match self {
            Direction::Up => '\u{EDDB}',
            Direction::Down => '\u{EDDC}',
            Direction::Left => '\u{EDD9}',
            Direction::Right => '\u{EDDA}',
        }
    }

    fn back(self) -> bool {
        matches!(self, Direction::Up | Direction::Left)
    }

    fn vertical(self) -> bool {
        matches!(self, Direction::Up | Direction::Down)
    }
}

/// `kScrollbarButtonSideLength`.
const BUTTON_SIDE: f32 = 18.0;

/// `NativeThemeFluent::GetArrowRect` with the icon font: the arrow's box `[x, y, width, height]` in
/// a button `w` x `h` device px, from its top left corner. Its width is the font's size.
pub fn icon_rect(w: i32, h: i32, direction: Direction, pressed: bool) -> [f32; 4] {
    let unscaled = if pressed { 8.0 } else { 9.0 };
    let scale = w.max(h) as f32 / BUTTON_SIDE;
    let side = (unscaled * scale).ceil();
    let (width, height) = ((w as f32).min(side), (h as f32).min(side));
    let mut x = (w as f32 - width) / 2.0;
    let mut y = (h as f32 - height) / 2.0;
    let offset = (if direction.back() { -1.0 } else { 1.0 } * scale).round();
    if direction.vertical() {
        y += offset;
    } else {
        x += offset;
    }
    [x, y, width, height]
}

/// Where Skia puts a glyph drawn at device `(x, y)` with subpixel positioning on a horizontal
/// baseline: the pixel its origin falls in and its quarter-pixel phase.
pub fn glyph_origin(x: f32, y: f32) -> (i32, i32, u8) {
    let biased = x + 0.125;
    let ix = biased.floor();
    let phase = (((biased - ix) * 4.0).floor() as u8).min(3);
    (ix as i32, (y + 0.5).floor() as i32, phase)
}

/// Whether `GetArrowIconTypeface` finds the font, which decides between glyphs and triangles.
pub fn available() -> bool {
    #[cfg(windows)]
    return imp::available();
    #[cfg(not(windows))]
    false
}

/// Paints the glyph of `direction` in a button `w` x `h` device px whose top left corner is at
/// device `corner` of the window, in `color`. `false` where the font is missing.
pub fn paint(
    corner: [f64; 2],
    [w, h]: [i32; 2],
    direction: Direction,
    pressed: bool,
    color: u32,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    #[cfg(windows)]
    {
        let [x, y, side, height] = icon_rect(w, h, direction, pressed);
        let ox = corner[0] as f32 + x;
        let oy = corner[1] as f32 + y + height;
        let (ix, iy, phase) = glyph_origin(ox, oy);
        let rgb = [(color >> 24) as u8, (color >> 16) as u8, (color >> 8) as u8];
        let Some(coverage) = imp::coverage(direction, side, phase, rgb) else {
            return false;
        };
        if coverage.width == 0 || coverage.height == 0 {
            return true;
        }
        let scale = f64::from(window.scale_factor());
        let at = |v: i32| px((f64::from(v) / scale) as f32);
        let origin = point(at(ix + coverage.left), at(iy + coverage.top));
        let key = ("fluent-arrow", direction, side.to_bits(), phase, rgb);
        crate::input::skia::paint_bgra(
            key,
            origin,
            |_| {
                let mut bgra = Vec::with_capacity(coverage.alpha.len() * 4);
                for &a in &coverage.alpha {
                    bgra.extend_from_slice(&[rgb[2], rgb[1], rgb[0], a]);
                }
                image::RgbaImage::from_raw(coverage.width, coverage.height, bgra)
            },
            window,
            cx,
        );
        true
    }
    #[cfg(not(windows))]
    {
        let _ = (corner, w, h, direction, pressed, color, window, cx);
        false
    }
}

#[cfg(windows)]
mod imp {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::Arc;

    use asrs_canvas::text::TextBackend;
    use asrs_canvas::text::lut::MaskGammaLut;
    use asrs_canvas::text::win::DirectWrite;
    use asrs_canvas::text::win::settings::{Edging, TextSettings};

    use super::Direction;

    const FAMILY: &str = "Segoe Fluent Icons";

    /// A glyph's coverage after mask gamma, relative to the pixel its origin falls in.
    pub struct Coverage {
        pub left: i32,
        pub top: i32,
        pub width: u32,
        pub height: u32,
        pub alpha: Vec<u8>,
    }

    type Key = (Direction, u32, u8, [u8; 3]);

    struct Icons {
        backend: Option<DirectWrite>,
        lut: MaskGammaLut,
        drawn: HashMap<Key, Option<Arc<Coverage>>>,
    }

    thread_local! {
        static ICONS: RefCell<Icons> = RefCell::new(Icons {
            backend: DirectWrite::with_settings(Some(TextSettings {
                edging: Edging::AntiAlias,
                bgr: false,
            })),
            lut: MaskGammaLut::embedded().unwrap_or_else(MaskGammaLut::identity),
            drawn: HashMap::new(),
        });
    }

    pub fn available() -> bool {
        ICONS.with_borrow_mut(|icons| {
            let up = Direction::Up.code_point();
            icons
                .backend
                .as_mut()
                .is_some_and(|b| b.named_glyph(FAMILY, up, 9.0).is_some())
        })
    }

    pub fn coverage(
        direction: Direction,
        size: f32,
        phase: u8,
        color: [u8; 3],
    ) -> Option<Arc<Coverage>> {
        ICONS.with_borrow_mut(|icons| {
            let key = (direction, size.to_bits(), phase, color);
            if let Some(drawn) = icons.drawn.get(&key) {
                return drawn.clone();
            }
            let backend = icons.backend.as_mut()?;
            let glyph = backend.named_glyph(FAMILY, direction.code_point(), size)?;
            let drawn = backend.raw_mask(glyph, 1.0, 1.0, phase).map(|mask| {
                let alpha = mask.data.iter().map(|&c| icons.lut.apply(color, c));
                Arc::new(Coverage {
                    left: mask.left,
                    top: mask.top,
                    width: mask.width,
                    height: mask.height,
                    alpha: alpha.collect(),
                })
            });
            icons.drawn.insert(key, drawn.clone());
            drawn
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_sit_where_chromium_draws_icons() {
        assert_eq!(
            icon_rect(15, 18, Direction::Up, false),
            [3.0, 3.5, 9.0, 9.0]
        );
        assert_eq!(
            icon_rect(15, 18, Direction::Down, true),
            [3.5, 6.0, 8.0, 8.0]
        );
        assert_eq!(
            icon_rect(18, 15, Direction::Left, false),
            [3.5, 3.0, 9.0, 9.0]
        );
        assert_eq!(
            icon_rect(30, 36, Direction::Down, false),
            [6.0, 11.0, 18.0, 18.0]
        );
        assert_eq!(
            icon_rect(15, 7, Direction::Up, false),
            [3.5, -1.0, 8.0, 7.0]
        );
        assert_eq!(
            icon_rect(15, 7, Direction::Down, true),
            [4.0, 1.0, 7.0, 7.0]
        );
        assert_eq!(glyph_origin(3.5, 6.0), (3, 6, 2));
        assert_eq!(glyph_origin(3.875, 6.5), (4, 7, 0));
    }
}
