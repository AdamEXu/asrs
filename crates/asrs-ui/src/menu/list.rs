//! A select's popup on Windows and Linux, as Chromium draws it there: `InternalPopupMenu`'s page,
//! in which `list_picker.js` fills a `<select size=20>` list box and sizes the window to it.
//! The page's CSS px are device px (`zoomFactor: 1`): only the lengths `InternalPopupMenu` scales
//! grow with the display's scale.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use asrs_canvas::Pixmap;
use asrs_canvas::text::dom::Lu;
use gpui_kit::{App, Bounds, Pixels, Window};
use tiny_skia::{Color, Paint, Rect, Transform};

use crate::input::{composite_masks, skia};
use crate::platform::{SelectMenu, SelectMenuItemKind};
use crate::text::{self, FontSpec, TextStyle, WhiteSpace};

const LU: Lu = 64;
/// The list box's `size`.
pub const ROWS: usize = 20;
/// `ListPicker.LISTBOX_SELECT_BORDER`, in device px.
const BORDER: Lu = LU;
/// `option, optgroup { padding-inline-end: 2px }`.
const PADDING_END: Lu = 2 * LU;
/// `extraPaddingForOptionInsideOptgroup`.
const GROUP_INDENT: Lu = 20 * LU;
/// `optgroup::-internal-optgroup-label { padding: 0 2px 1px 2px }`.
const LABEL_PADDING: Lu = 2 * LU;
const LABEL_PADDING_BOTTOM: Lu = LU;
/// `getScrollbarWidth()`, in CSS px of the owner.
pub const SCROLLBAR: f32 = 15.0;

const BORDER_COLOR: u32 = 0x767676;
/// The owner's `background-color: Field`, which the list box takes.
#[cfg(windows)]
const FIELD: u32 = 0xffffff;
#[cfg(not(windows))]
const FIELD: u32 = 0xefefef;
const FIELD_TEXT: u32 = 0x000000;
const GRAY_TEXT: u32 = 0x808080;
/// `SelectedItem` and `SelectedItemText` of an option checked in the focused list box, and
/// `-internal-inactive-list-box-selection` of one that is disabled.
const SELECTED_ITEM: u32 = 0x1967d2;
const SELECTED_ITEM_TEXT: u32 = 0xffffff;
const INACTIVE_SELECTION: u32 = 0xc8c8c8;
const SEPARATOR: u32 = 0x000000;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ItemKind {
    Option { grouped: bool },
    Group,
    Separator,
}

/// One of the popup's items as the page gets it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Item {
    /// `DisplayLabel()` of an option, the label of an optgroup.
    pub label: String,
    pub kind: ItemKind,
    pub enabled: bool,
}

/// The items of `menu`: `ItemText()` sets an option inside an optgroup four spaces in, which the
/// page shows as its group's padding instead.
pub fn items(menu: &SelectMenu) -> Vec<Item> {
    menu.items
        .iter()
        .map(|item| {
            let (label, kind) = match item.kind {
                SelectMenuItemKind::Option => match item.label.strip_prefix("    ") {
                    Some(label) => (label, ItemKind::Option { grouped: true }),
                    None => (&*item.label, ItemKind::Option { grouped: false }),
                },
                SelectMenuItemKind::Group => (&*item.label, ItemKind::Group),
                SelectMenuItemKind::Separator => ("", ItemKind::Separator),
            };
            Item {
                label: label.to_owned(),
                kind,
                enabled: item.enabled,
            }
        })
        .collect()
}

/// An item's box in the list box's content, in device `LayoutUnit`s.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub top: Lu,
    pub height: Lu,
    /// The text's content box: its left edge and top.
    pub text: (Lu, Lu),
    /// The inline size the item asks for.
    pub width: Lu,
}

/// The list box's items laid out at one device scale.
#[derive(Clone, Debug, PartialEq)]
pub struct ListLayout {
    pub items: Vec<Item>,
    key: u64,
    pub scale: f32,
    pub rows: Vec<Row>,
    /// The items' extent, `calculateScrollHeight_()`.
    pub content: Lu,
    /// The widest item.
    pub width: Lu,
    /// The window, in whole device px, and whether the list box scrolls.
    pub window: (i32, i32),
    pub scrolls: bool,
    /// The select's font, at its size in the page (`ComputedPixelSize()`).
    pub font: FontSpec,
}

/// `FontDescription::ComputedPixelSize()` of the owner, in CSS px of the owner.
fn page_font(font: FontSpec, scale: f32) -> FontSpec {
    FontSpec {
        size: (font.size * scale + 0.5).trunc() / scale,
        ..font
    }
}

fn style(font: FontSpec, bold: bool) -> TextStyle {
    let mut style = TextStyle::new(FontSpec {
        weight: if bold { 700.0 } else { font.weight },
        ..font
    });
    style.white_space = WhiteSpace::Pre;
    style
}

fn device(v: f32) -> Lu {
    v as Lu * LU
}

impl ListLayout {
    /// The page `list_picker.js` builds for `items` in a select of `font`, and the window
    /// `fixWindowSize_()` gives it for an owner `anchor_width` CSS px wide.
    pub fn new(
        cx: &mut App,
        items: Vec<Item>,
        font: FontSpec,
        anchor_width: f32,
        scale: f32,
    ) -> Self {
        let font = page_font(font, scale);
        let size = font.size * scale;
        let pad = device((4.0 * scale).round());
        let min = device((24.0 * scale).round());
        let start = device((4.0 * scale).trunc());
        let label_min = (1.2 * size * LU as f32) as Lu;
        let (option, group) = (style(font, false), style(font, true));
        let mut rows = Vec::with_capacity(items.len());
        let mut y = 0;
        let mut width: Lu = 0;
        for item in &items {
            let row = match item.kind {
                ItemKind::Option { grouped } => {
                    let line = text::layout(cx, &option, &item.label, scale, None);
                    let height = (line.height + 2 * pad).max(min);
                    let offset = (height - 2 * pad - line.height) / 2;
                    let x = start + if grouped { GROUP_INDENT } else { 0 };
                    Row {
                        top: y,
                        height,
                        text: (x, y + pad + offset),
                        width: x + line.width + PADDING_END,
                    }
                }
                ItemKind::Group => {
                    let line = text::layout(cx, &group, &item.label, scale, None);
                    let label = line.height.max(label_min) + LABEL_PADDING_BOTTOM;
                    let x = start + LABEL_PADDING;
                    Row {
                        top: y,
                        height: pad + label,
                        text: (x, y + pad),
                        width: x + line.width + LABEL_PADDING + PADDING_END,
                    }
                }
                ItemKind::Separator => Row {
                    top: y,
                    height: LU,
                    text: (0, y),
                    width: 0,
                },
            };
            y += row.height;
            width = width.max(row.width);
            rows.push(row);
        }
        let item_height = items
            .iter()
            .zip(&rows)
            .find(|(item, _)| matches!(item.kind, ItemKind::Option { .. }))
            .map_or(min, |(_, row)| row.height);
        let most = ROWS as Lu * item_height + 2 * BORDER;
        let scrolls = y + 2 * BORDER > most;
        let height = if scrolls { most } else { y + 2 * BORDER };
        let bar = if scrolls {
            device(SCROLLBAR * scale)
        } else {
            0
        };
        let wide = (width + 2 * BORDER + bar).max(device((anchor_width * scale).round()));
        let whole_dips = |px: f32| ((px / scale).ceil() * scale) as i32;
        let window = (
            whole_dips((wide as f32 / LU as f32).round()),
            whole_dips(height as f32 / LU as f32),
        );
        let mut hasher = DefaultHasher::new();
        items.hash(&mut hasher);
        ListLayout {
            items,
            key: hasher.finish(),
            scale,
            rows,
            content: y,
            width,
            window,
            scrolls,
            font,
        }
    }

    /// The window in CSS px of the owner.
    pub fn size(&self) -> (f32, f32) {
        (
            self.window.0 as f32 / self.scale,
            self.window.1 as f32 / self.scale,
        )
    }

    /// The list box's client height, in device px.
    pub fn client_height(&self) -> i32 {
        self.window.1 - 2
    }

    fn client_width(&self) -> i32 {
        let bar = if self.scrolls {
            (SCROLLBAR * self.scale) as i32
        } else {
            0
        };
        self.window.0 - 2 - bar
    }

    /// The largest scroll offset, in device px.
    pub fn max_scroll(&self) -> i32 {
        (self.content.div_euclid(LU) + i32::from(self.content % LU != 0) - self.client_height())
            .max(0)
    }

    /// `scrollIntoView(false)`: the offset that puts row `index` at the bottom of the list.
    pub fn scroll_to_bottom(&self, index: usize) -> i32 {
        self.rows.get(index).map_or(0, |row| {
            let bottom = (row.top + row.height + LU / 2).div_euclid(LU);
            (bottom - self.client_height()).clamp(0, self.max_scroll())
        })
    }

    /// The offset nearest `scroll` that shows all of row `index`.
    pub fn scroll_into_view(&self, index: usize, scroll: i32) -> i32 {
        let Some(row) = self.rows.get(index) else {
            return scroll;
        };
        let top = (row.top + LU / 2).div_euclid(LU);
        let bottom = (row.top + row.height + LU / 2).div_euclid(LU);
        let to = if top < scroll {
            top
        } else if bottom > scroll + self.client_height() {
            bottom - self.client_height()
        } else {
            scroll
        };
        to.clamp(0, self.max_scroll())
    }

    /// The row under a point of the window, in device px, while the list is at `scroll`.
    pub fn row_at(&self, x: f32, y: f32, scroll: i32) -> Option<usize> {
        let client = 1.0..(1 + self.client_width()) as f32;
        if !client.contains(&x) || !(1.0..(1 + self.client_height()) as f32).contains(&y) {
            return None;
        }
        let at = ((y - 1.0 + scroll as f32) * LU as f32) as Lu;
        self.rows
            .iter()
            .position(|row| (row.top..row.top + row.height).contains(&at))
    }

    /// The window's pixels with the list at `scroll` and row `highlighted` checked.
    pub fn paint(
        &self,
        cx: &mut App,
        scroll: i32,
        highlighted: Option<usize>,
        lcd: bool,
    ) -> Option<Pixmap> {
        let (w, h) = self.window;
        let mut pixmap = Pixmap::new(w as u32, h as u32)?;
        fill(&mut pixmap, [0, 0, w, h], BORDER_COLOR);
        let (cw, ch) = (self.client_width(), self.client_height());
        fill(&mut pixmap, [1, 1, w - 2, ch], FIELD);
        let snap = |v: Lu| (v + LU / 2).div_euclid(LU) + 1 - scroll;
        let (option, group) = (style(self.font, false), style(self.font, true));
        let clip = (1..1 + cw, 1..1 + ch);
        for (index, (item, row)) in self.items.iter().zip(&self.rows).enumerate() {
            let (top, bottom) = (snap(row.top), snap(row.top + row.height));
            if bottom <= 1 || top > ch {
                continue;
            }
            let checked = highlighted == Some(index);
            let (background, color, style) = match item.kind {
                ItemKind::Separator => {
                    let inset = self.font.size * self.scale / 2.0;
                    let left = (1.0 + inset).round() as i32;
                    let right = (1.0 + cw as f32 - inset).round() as i32;
                    fill_clipped(&mut pixmap, [left, top, right - left, 1], SEPARATOR, &clip);
                    continue;
                }
                ItemKind::Group => {
                    let color = if item.enabled { FIELD_TEXT } else { GRAY_TEXT };
                    (FIELD, color, &group)
                }
                ItemKind::Option { .. } => match (checked, item.enabled) {
                    (true, true) => (SELECTED_ITEM, SELECTED_ITEM_TEXT, &option),
                    (true, false) => (INACTIVE_SELECTION, GRAY_TEXT, &option),
                    (false, true) => (FIELD, FIELD_TEXT, &option),
                    (false, false) => (FIELD, GRAY_TEXT, &option),
                },
            };
            if background != FIELD {
                fill_clipped(&mut pixmap, [1, top, cw, bottom - top], background, &clip);
            }
            if item.label.is_empty() {
                continue;
            }
            let origin = (
                1.0 + row.text.0 as f32 / LU as f32,
                (1 - scroll) as f32 + row.text.1 as f32 / LU as f32,
            );
            let behind = [
                (background >> 16) as u8,
                (background >> 8) as u8,
                background as u8,
            ];
            let masks = text::glyph_masks(
                cx,
                style,
                &item.label,
                self.scale,
                1e5,
                origin,
                color,
                lcd.then_some(behind),
            );
            composite_masks(&mut pixmap, &masks, color, clip.clone());
        }
        Some(pixmap)
    }

    /// The bounds of the scrollbar's box: the list box's padding box, in CSS px of the owner.
    pub fn scroller(&self, window: Bounds<Pixels>) -> Bounds<Pixels> {
        let inset = gpui_kit::px(1.0 / self.scale);
        Bounds::new(
            window.origin + gpui_kit::point(inset, inset),
            gpui_kit::size(
                window.size.width - inset * 2.0,
                window.size.height - inset * 2.0,
            ),
        )
    }
}

fn fill(pixmap: &mut Pixmap, [x, y, w, h]: [i32; 4], rgb: u32) {
    let Some(rect) = Rect::from_xywh(x as f32, y as f32, w as f32, h as f32) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(
        (rgb >> 16) as u8,
        (rgb >> 8) as u8,
        rgb as u8,
        0xff,
    ));
    pixmap.fill_rect(rect, &paint, Transform::identity(), None);
}

fn fill_clipped(
    pixmap: &mut Pixmap,
    [x, y, w, h]: [i32; 4],
    rgb: u32,
    (cx, cy): &(std::ops::Range<i32>, std::ops::Range<i32>),
) {
    let left = x.max(cx.start);
    let right = (x + w).min(cx.end);
    let top = y.max(cy.start);
    let bottom = (y + h).min(cy.end);
    if right > left && bottom > top {
        fill(pixmap, [left, top, right - left, bottom - top], rgb);
    }
}

/// Paints the list's window.
pub fn paint_window(
    layout: &ListLayout,
    scroll: i32,
    highlighted: Option<usize>,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let lcd = text::may_be_lcd(window, cx);
    let key = (
        "select-list",
        layout.key,
        layout.window,
        layout.scale.to_bits(),
        scroll,
        highlighted,
        lcd,
    );
    skia::paint_with_app(
        key,
        bounds,
        |cx| layout.paint(cx, scroll, highlighted, lcd),
        window,
        cx,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::style::CONTROL_FONT;
    use crate::platform::SelectMenuItem;

    fn option(label: &str, kind: SelectMenuItemKind, enabled: bool) -> SelectMenuItem {
        SelectMenuItem {
            label: label.to_owned(),
            kind,
            enabled,
            tool_tip: String::new(),
        }
    }

    #[test]
    fn options_in_a_group_lose_their_indent() {
        let menu = SelectMenu {
            items: vec![
                option("Group", SelectMenuItemKind::Group, false),
                option("    In", SelectMenuItemKind::Option, true),
                option("Out", SelectMenuItemKind::Option, false),
            ],
            font_size: 13.0,
            font: CONTROL_FONT,
            selected: Some(1),
            right_aligned: false,
        };
        let kinds: Vec<_> = items(&menu)
            .into_iter()
            .map(|item| (item.label, item.kind, item.enabled))
            .collect();
        assert_eq!(
            kinds,
            [
                ("Group".to_owned(), ItemKind::Group, false),
                ("In".to_owned(), ItemKind::Option { grouped: true }, true),
                ("Out".to_owned(), ItemKind::Option { grouped: false }, false),
            ]
        );
    }

    fn rows(n: usize) -> ListLayout {
        let rows = (0..n as Lu)
            .map(|i| Row {
                top: i * 24 * LU,
                height: 24 * LU,
                text: (4 * LU, i * 24 * LU + 4 * LU),
                width: 60 * LU,
            })
            .collect::<Vec<_>>();
        let shown = n.min(ROWS) as i32;
        ListLayout {
            items: Vec::new(),
            key: 0,
            scale: 1.0,
            content: n as Lu * 24 * LU,
            width: 60 * LU,
            window: (150, shown * 24 + 2),
            scrolls: n > ROWS,
            font: CONTROL_FONT,
            rows,
        }
    }

    #[test]
    fn the_list_opens_with_its_selected_row_at_the_bottom() {
        let list = rows(40);
        assert_eq!(list.max_scroll(), 480);
        assert_eq!(list.scroll_to_bottom(30), 31 * 24 - 480);
        assert_eq!(list.scroll_to_bottom(3), 0);
        assert_eq!(rows(8).scroll_to_bottom(7), 0);
    }

    #[test]
    fn keys_scroll_a_row_just_into_view() {
        let list = rows(40);
        assert_eq!(list.scroll_into_view(25, 264), 264);
        assert_eq!(list.scroll_into_view(31, 264), 32 * 24 - 480);
        assert_eq!(list.scroll_into_view(5, 264), 120);
        assert_eq!(list.scroll_into_view(39, 0), 480);
    }

    #[test]
    fn rows_under_the_pointer_skip_the_border_and_scrollbar() {
        let list = rows(40);
        assert_eq!(list.row_at(10.0, 1.0, 0), Some(0));
        assert_eq!(list.row_at(10.0, 25.5, 24), Some(2));
        assert_eq!(list.row_at(0.5, 10.0, 0), None);
        assert_eq!(list.row_at(140.0, 10.0, 0), None);
        assert_eq!(list.row_at(10.0, 481.5, 0), None);
    }
}
