#![allow(clippy::disallowed_methods)]

//! Which text of the real hub window, headless, is LCD where the hub is not opaque (the acrylic hub
//! on Windows), as upstream's Windows captures read it.

#[path = "support/hub_page.rs"]
#[allow(dead_code)]
mod hub_page;

use std::sync::Arc;

use asrs_canvas::text::lut::{LcdGammaLut, ROWS};
use asrs_canvas::text::{
    Bounds, FixedAdvance, FontMetrics, Glyph, LcdMask, Mask, Shaped, TextBackend,
};
use asrs_js::string::JsString;
use asrs_js::value::JsValue;
use asrs_model::messages::MainToHub;
use asrs_model::tab_type::TabType;
use asrs_ui::capture::HeadlessCapture;
use asrs_ui::text::{FontSpec, TextSystem};
use hub_page::Page;

const KEY: &str = "/Messages";

struct Blocks;

impl TextBackend for Blocks {
    fn shape(&mut self, font: &FontSpec, text: &str, zoom: f32) -> Shaped {
        FixedAdvance.shape(font, text, zoom)
    }

    fn metrics(&mut self, font: &FontSpec) -> FontMetrics {
        FixedAdvance.metrics(font)
    }

    fn glyph_bounds(&mut self, glyph: Glyph) -> Option<Bounds> {
        FixedAdvance.glyph_bounds(glyph)
    }

    fn raw_mask(&mut self, _: Glyph, _: f64, _: f64, _: u8) -> Option<Arc<Mask>> {
        Some(Arc::new(Mask {
            left: 0,
            top: -8,
            width: 2,
            height: 8,
            data: vec![0xff; 16],
            color: false,
        }))
    }

    fn raw_mask_transformed(&mut self, _: Glyph, _: [f64; 4], _: (u8, u8)) -> Option<Arc<Mask>> {
        None
    }

    fn raw_lcd_mask(&mut self, _: Glyph, _: f64, _: f64, _: u8) -> Option<Arc<LcdMask>> {
        Some(Arc::new(LcdMask {
            left: 0,
            top: -8,
            width: 2,
            height: 8,
            data: vec![0xff; 48],
        }))
    }
}

fn lut() -> LcdGammaLut {
    let row = std::array::from_fn(|i| i as u8);
    LcdGammaLut::from_rows([[row; ROWS]; 3])
}

fn console_lcd_runs(scale: f32, lines: usize) -> u64 {
    let mut headless = HeadlessCapture::new(Arc::new(())).expect("headless app");
    headless
        .context()
        .update(|cx| TextSystem::set_backend(cx, Box::new(Blocks), Some(lut())));
    let mut page = Page::open(&mut headless, scale);
    let id = page.window.window_id();
    page.headless
        .context()
        .update(|cx| TextSystem::set_grayscale(cx, id));
    page.frames(1);
    let before = page
        .headless
        .context()
        .update(|cx| TextSystem::stats(cx, id).lcd);
    page.model(|model| {
        let mut log = model.page().shared_log().borrow_mut();
        for i in 0..lines {
            let text = JsString::from(format!("line {i}").as_str());
            log.put_string(&JsString::from(KEY), i as f64 / 10.0, text)
                .unwrap();
        }
    });
    page.open_tab(TabType::Console, &JsValue::string(KEY));
    page.frames(3);
    let runs = page
        .headless
        .context()
        .update(|cx| TextSystem::stats(cx, id).lcd);
    page.close();
    runs - before
}

fn console_header_is_lcd_only_while_the_console_scrolls(scale: f32) {
    let still = console_lcd_runs(scale, 3);
    let scrolling = console_lcd_runs(scale, 200);
    assert!(
        scrolling > still,
        "{scale}x: {scrolling} LCD runs with a console that scrolls, {still} without"
    );
    if scale >= 1.5 {
        assert_eq!(still, 0, "{scale}x: tabs and the header are grayscale");
    }
}

fn selected_row_lcd_runs(scale: f32, columns: usize) -> u64 {
    let mut headless = HeadlessCapture::new(Arc::new(())).expect("headless app");
    headless
        .context()
        .update(|cx| TextSystem::set_backend(cx, Box::new(Blocks), Some(lut())));
    let mut page = Page::open(&mut headless, scale);
    let id = page.window.window_id();
    page.headless
        .context()
        .update(|cx| TextSystem::set_grayscale(cx, id));
    let keys: Vec<String> = (0..columns).map(|i| format!("/Value{i}")).collect();
    page.model(|model| {
        let mut log = model.page().shared_log().borrow_mut();
        for (column, key) in keys.iter().enumerate() {
            for i in 0..200 {
                let value = (1000 * column + i) as f64;
                log.put_number(&JsString::from(key.as_str()), i as f64 / 10.0, value)
                    .unwrap();
            }
        }
    });
    let fields = JsValue::Array(keys.iter().map(|k| JsValue::string(k)).collect());
    page.open_tab(TabType::Table, &fields);
    page.frames(3);
    let lcd = |page: &mut Page<'_>| {
        page.headless
            .context()
            .update(|cx| TextSystem::stats(cx, id).lcd)
    };
    let before = lcd(&mut page);
    page.selection(|selection| selection.set_selected_time(0.5));
    page.frames(3);
    let runs = lcd(&mut page) - before;
    page.close();
    runs
}

fn selected_rows_are_grayscale_past_the_timestamp(scale: f32) {
    let one = selected_row_lcd_runs(scale, 1);
    let three = selected_row_lcd_runs(scale, 3);
    assert_eq!(
        one, three,
        "{scale}x: selecting a row draws {one} LCD runs with one column and {three} with three"
    );
}

fn tab_bar_lcd_runs(scale: f32, closed: usize) -> u64 {
    let mut headless = HeadlessCapture::new(Arc::new(())).expect("headless app");
    let mut page = Page::open(&mut headless, scale);
    let id = page.window.window_id();
    page.headless.context().update(|cx| {
        TextSystem::set_backend(cx, Box::new(Blocks), Some(lut()));
        TextSystem::set_grayscale(cx, id);
    });
    for _ in 0..closed {
        page.main(MainToHub::CloseTab, JsValue::Bool(true));
    }
    page.frames(3);
    let runs = page
        .headless
        .context()
        .update(|cx| TextSystem::stats(cx, id).lcd);
    page.close();
    runs
}

fn tab_titles_are_lcd_only_where_known_to_be_on_opaque_backgrounds(scale: f32) {
    let four = tab_bar_lcd_runs(scale, 0);
    let two = tab_bar_lcd_runs(scale, 2);
    if scale < 1.5 {
        assert!(
            two > four,
            "{scale}x: {two} LCD runs with two tabs, {four} with four"
        );
    }
    assert_eq!(four, 0, "{scale}x: four tabs draw no LCD text");
}

fn empty_table_lcd_runs(scale: f32, tables: usize) -> u64 {
    let mut headless = HeadlessCapture::new(Arc::new(())).expect("headless app");
    let mut page = Page::open(&mut headless, scale);
    let id = page.window.window_id();
    page.headless.context().update(|cx| {
        TextSystem::set_backend(cx, Box::new(Blocks), Some(lut()));
        TextSystem::set_grayscale(cx, id);
    });
    for _ in 0..3 {
        page.main(MainToHub::CloseTab, JsValue::Bool(true));
    }
    for _ in 0..tables {
        page.open_tab(TabType::Table, &JsValue::Array(Vec::new()));
    }
    page.frames(3);
    let runs = page
        .headless
        .context()
        .update(|cx| TextSystem::stats(cx, id).lcd);
    page.close();
    runs
}

fn jump_field_is_lcd_only_below_a_tab_bar_layer(scale: f32) {
    let fits = empty_table_lcd_runs(scale, 1);
    let overflows = empty_table_lcd_runs(scale, 8);
    if scale < 1.5 {
        assert_eq!(
            overflows, fits,
            "{scale}x: {overflows} LCD runs below a tab bar that overflows, {fits} below one that fits"
        );
    } else {
        assert!(
            overflows > fits,
            "{scale}x: {overflows} LCD runs below a tab bar that overflows, {fits} below one that fits"
        );
    }
}

fn main() {
    if !cfg!(any(target_os = "macos", target_os = "linux")) {
        println!("hub lcd: skipped, no headless renderer on this platform");
        return;
    }
    for scale in [1.0, 2.0] {
        console_header_is_lcd_only_while_the_console_scrolls(scale);
        selected_rows_are_grayscale_past_the_timestamp(scale);
        tab_titles_are_lcd_only_where_known_to_be_on_opaque_backgrounds(scale);
        jump_field_is_lcd_only_below_a_tab_bar_layer(scale);
    }
    println!("hub_lcd: ok");
}
