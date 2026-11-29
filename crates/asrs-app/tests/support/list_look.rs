//! A select's open list beside upstream's, by the pixels on screen below the select: the window
//! `list_picker.js` sizes and draws in Electron, and the port's from `Select::open_popup`, open and
//! after a Down.

use std::path::PathBuf;
use std::time::Duration;

use asrs_app::views::select::FormSelect;
use asrs_parity::json::Json;
use asrs_tabs::form::{OptGroup, Select as FormModel, SelectItem as FormItem, SelectOption};
use asrs_ui::gpui::{
    AnyWindowHandle, AppContext, AsyncApp, Bounds, Context, Entity, IntoElement, ParentElement,
    Render, Styled, Window, WindowBounds, WindowOptions, div, point, px, rgb, size,
};
use asrs_ui::input::Select;
use asrs_ui::platform::probe::{self, MouseAction, WindowImage};

/// Where the select is in its page and in the port's window, in CSS px.
const INSET: f64 = 40.0;
/// Where both windows ask to be, which a window manager may not honour.
const PLACE: (f64, f64) = (200.0, 200.0);
/// What a select takes from the left of the screen grabbed below it, in device px.
const LEFT: i32 = 50;
/// How long a frame may take to reach the screen on a software rasterizer.
const SETTLE: u64 = 2000;

/// `listKey` requests: Alt+Down opens the list, then Down and Escape.
pub const OPEN: &str = r#"{"op":"listKey","key":"Down","modifiers":["alt"]}"#;
pub const DOWN: &str = r#"{"op":"listKey","key":"Down","modifiers":[]}"#;
pub const ESCAPE: &str = r#"{"op":"listKey","key":"Escape","modifiers":[]}"#;
pub const CLOSE: &str = r#"{"op":"closeSelect"}"#;

enum Item {
    Option(String, bool),
    Grouped(String, bool),
    Group(String, bool),
}

pub struct Case {
    pub name: &'static str,
    items: Vec<Item>,
    selected: i32,
    width: f64,
}

pub fn cases() -> Vec<Case> {
    let numbered = |n: usize| -> Vec<Item> {
        (0..n)
            .map(|i| Item::Option(format!("Option {i}"), false))
            .collect()
    };
    vec![
        Case {
            name: "short",
            items: numbered(8),
            selected: 3,
            width: 150.0,
        },
        Case {
            name: "long",
            items: numbered(40),
            selected: 30,
            width: 150.0,
        },
        Case {
            name: "groups",
            items: vec![
                Item::Group("Group A".into(), false),
                Item::Grouped("Alpha".into(), false),
                Item::Grouped("Beta disabled".into(), true),
                Item::Option("Gamma".into(), false),
                Item::Group("Group B".into(), true),
                Item::Grouped("Delta".into(), false),
                Item::Option("Epsilon with a much longer label".into(), false),
            ],
            selected: 0,
            width: 120.0,
        },
    ]
}

impl Case {
    fn html(&self) -> String {
        let mut options = String::new();
        let mut open = false;
        let disabled = |d: bool| if d { " disabled" } else { "" };
        for item in &self.items {
            match item {
                Item::Group(label, d) => {
                    if open {
                        options += "</optgroup>";
                    }
                    options += &format!("<optgroup label=\"{label}\"{}>", disabled(*d));
                    open = true;
                }
                Item::Grouped(label, d) => {
                    options += &format!("<option{}>{label}</option>", disabled(*d));
                }
                Item::Option(label, d) => {
                    if open {
                        options += "</optgroup>";
                        open = false;
                    }
                    options += &format!("<option{}>{label}</option>", disabled(*d));
                }
            }
        }
        format!(
            "<!DOCTYPE html><body style=\"margin:0\"><select style=\"position:absolute;\
             left:{INSET}px;top:{INSET}px;width:{}px\">{options}</select><script>\
             document.querySelector('select').selectedIndex = {};</script>",
            self.width, self.selected
        )
    }

    /// The `listSelect` request, whose answer is the select's border box on screen.
    pub fn request(&self) -> String {
        Json::object([
            ("op", Json::string("listSelect")),
            ("x", Json::Number(PLACE.0)),
            ("y", Json::Number(PLACE.1)),
            ("html", Json::string(&self.html())),
        ])
        .to_compact()
    }

    fn model(&self) -> FormSelect {
        let items = self.items.iter().map(|item| match item {
            Item::Group(label, d) => FormItem::Group(OptGroup::new(label).disabled(*d)),
            Item::Grouped(label, d) | Item::Option(label, d) => FormItem::Option {
                option: SelectOption::new(None, label).disabled(*d),
                grouped: matches!(item, Item::Grouped(..)),
            },
        });
        let mut select = FormModel::with_items(items.collect());
        select.set_selected_index(self.selected);
        FormSelect::new(select)
    }
}

/// The screen below a select's border box at `(x, bottom)` CSS px.
pub fn below(x: f64, bottom: f64, scale: f64) -> WindowImage {
    let (x, y) = ((x * scale) as i32 - LEFT, (bottom * scale).round() as i32);
    probe::screen_image(x, y, 700, 1100.min(1800 - y))
        .unwrap_or_else(|| panic!("the screen below {x}, {y}"))
}

/// The screen below a select, closed, open and after a Down.
pub struct Shots {
    pub closed: WindowImage,
    pub open: WindowImage,
    pub down: WindowImage,
}

struct Host {
    select: Entity<Select<FormSelect>>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<'_, Self>) -> impl IntoElement {
        div().size_full().bg(rgb(0xffffff)).child(
            div()
                .absolute()
                .left(px(INSET as f32))
                .top(px(INSET as f32))
                .child(self.select.clone()),
        )
    }
}

async fn sleep(cx: &mut AsyncApp, ms: u64) {
    cx.background_executor()
        .timer(Duration::from_millis(ms))
        .await;
}

fn update(
    cx: &mut AsyncApp,
    handle: AnyWindowHandle,
    f: impl FnOnce(&mut Window, &mut asrs_ui::gpui::App),
) {
    cx.update(|cx| handle.update(cx, |_, window, cx| f(window, cx)))
        .expect("window");
}

/// Where the window's content is on screen, in CSS px.
fn content_origin(window: &Window, scale: f64) -> Option<(f64, f64)> {
    #[cfg(windows)]
    {
        let number = probe::window_number(window)?;
        let [_, [left, top, ..]] = probe::rects(number)?;
        Some((f64::from(left) / scale, f64::from(top) / scale))
    }
    #[cfg(not(windows))]
    {
        let _ = scale;
        asrs_ui::platform::window_bounds(window).map(|(x, y, ..)| (x, y))
    }
}

/// The port's select of `case`, `height` CSS px tall, opened through `Select::open_popup` and
/// driven by the platform's Down and Escape keys (`keys`).
pub async fn ours(
    cx: &mut AsyncApp,
    case: &Case,
    height: f64,
    scale: f64,
    keys: [u32; 2],
) -> Shots {
    let model = case.model();
    let (width, height) = (case.width as f32, height as f32);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(PLACE.0 as f32), px(PLACE.1 as f32)),
            size(px(700.0), px(300.0)),
        ))),
        ..Default::default()
    };
    let (handle, select): (AnyWindowHandle, _) = cx.update(|cx| {
        let mut select = None;
        let handle = cx.open_window(options, |window, cx| {
            let entity = cx.new(|cx| {
                let mut select = Select::new(model, window, cx);
                select.set_size(width, height);
                select
            });
            select = Some(entity.clone());
            cx.new(|_| Host { select: entity })
        });
        (handle.expect("window").into(), select.expect("select"))
    });
    sleep(cx, 900).await;
    let origin = cx.update(|cx| handle.update(cx, |_, window, _| content_origin(window, scale)));
    let (x, y) = origin.ok().flatten().expect("the window's place");
    for action in [MouseAction::Drag, MouseAction::Down, MouseAction::Up] {
        probe::post_mouse(action, (x + 600.0) * scale, (y + 250.0) * scale);
        sleep(cx, 250).await;
    }
    let focus = select.clone();
    update(cx, handle, |window, cx| {
        focus.update(cx, |select, cx| select.focus(window, cx));
    });
    sleep(cx, SETTLE).await;
    let (x, bottom) = (x + INSET, y + INSET + f64::from(height));
    let closed = below(x, bottom, scale);
    update(cx, handle, |window, cx| {
        select.update(cx, |select, cx| select.open_popup(window, cx));
    });
    sleep(cx, SETTLE).await;
    let open = below(x, bottom, scale);
    probe::post_keys(&keys[..1]);
    sleep(cx, SETTLE).await;
    let down = below(x, bottom, scale);
    probe::post_keys(&keys[1..]);
    sleep(cx, 500).await;
    update(cx, handle, |window, _| window.remove_window());
    sleep(cx, 400).await;
    Shots { closed, open, down }
}

/// The box of the pixels that changed.
fn changed(before: &WindowImage, after: &WindowImage) -> Option<[u32; 4]> {
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
    for y in 0..before.height {
        for x in 0..before.width {
            if before.pixel(x, y) != after.pixel(x, y) {
                (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
            }
        }
    }
    (x1 > 0).then(|| [x0, y0, x1 - x0, y1 - y0])
}

fn crop(image: &WindowImage, [x, y, w, h]: [u32; 4]) -> WindowImage {
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for row in y..y + h {
        for col in x..x + w {
            rgba.extend_from_slice(&image.pixel(col, row));
        }
    }
    WindowImage {
        width: w,
        height: h,
        rgba,
    }
}

/// Pixels whose channels differ by more than `level`.
fn differing(a: &WindowImage, b: &WindowImage, level: u8) -> usize {
    a.rgba
        .chunks(4)
        .zip(b.rgba.chunks(4))
        .filter(|(p, q)| p.iter().zip(q.iter()).any(|(u, v)| u.abs_diff(*v) > level))
        .count()
}

/// Writes `image` to `ASRS_LIST_DUMP`, if set.
fn dump(name: &str, image: &WindowImage) {
    let Some(dir) = std::env::var_os("ASRS_LIST_DUMP") else {
        return;
    };
    let rgba = asrs_parity::pixel::Rgba {
        width: image.width,
        height: image.height,
        data: image.rgba.clone(),
    };
    let path = PathBuf::from(dir).join(format!("{name}.png"));
    asrs_parity::pixel::write_png(&path, &rgba).expect("png");
}

/// Covers the scrollbar's buttons, whose arrows Chromium draws on Windows with the Segoe Fluent
/// Icons font and the port does not (#413).
fn blank_arrows(image: &mut WindowImage, scale: f64) {
    let bar = (15.0 * scale) as u32;
    let button = (18.0 * scale) as u32;
    let (w, h) = (image.width, image.height);
    for y in (1..1 + button).chain(h - 1 - button..h - 1) {
        for x in w - 1 - bar..w - 1 {
            let i = ((y * w + x) * 4) as usize;
            image.rgba[i..i + 4].copy_from_slice(&[0, 0, 0, 255]);
        }
    }
}

/// The checks of one case: the same box below the select, and no pixel of it more than 32 levels
/// off, open and after a Down.
pub fn compare(
    case: &Case,
    theirs: &Shots,
    ours: &Shots,
    scale: f64,
) -> Vec<(String, bool, String)> {
    let Some(their_box) = changed(&theirs.closed, &theirs.open) else {
        return vec![(
            format!("{} list opens in Electron", case.name),
            false,
            String::new(),
        )];
    };
    let our_box = changed(&ours.closed, &ours.open);
    let mut checks = vec![(
        format!("{} list's box", case.name),
        our_box == Some(their_box),
        format!("{our_box:?}, Electron {their_box:?}"),
    )];
    let Some([x, y, ..]) = our_box else {
        return checks;
    };
    for (state, a, b) in [
        ("open", &theirs.open, &ours.open),
        ("down", &theirs.down, &ours.down),
    ] {
        let mut a = crop(a, their_box);
        let mut b = crop(b, [x, y, their_box[2], their_box[3]]);
        if cfg!(windows) && case.items.len() > 20 {
            for image in [&mut a, &mut b] {
                blank_arrows(image, scale);
            }
        }
        dump(&format!("{}-{state}-electron", case.name), &a);
        dump(&format!("{}-{state}-asrs", case.name), &b);
        let (any, far) = (differing(&a, &b, 0), differing(&a, &b, 32));
        let total = a.width * a.height;
        checks.push((
            format!("{} list {state}", case.name),
            far == 0,
            format!("{any} of {total} pixels differ, {far} by more than 32"),
        ));
    }
    checks
}
