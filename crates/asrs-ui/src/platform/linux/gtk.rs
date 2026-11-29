//! What Chromium's `GtkUi` reads from GTK 3 for a tooltip: the default font and the colours of
//! `tooltip.background` and its `label`. GTK is loaded at run time, as Chromium loads it; where it
//! cannot be loaded or initialised the caller keeps Chromium's own defaults.

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::sync::OnceLock;

use libloading::Library;

type Ptr = *mut c_void;

const PANGO_SCALE: f64 = 1024.0;
const DEFAULT_DPI: f64 = 96.0;
const G_TYPE_NONE: usize = 4;
const STATE_NORMAL: c_uint = 0;
const PRIORITY_MAX: c_uint = c_uint::MAX;
const CAIRO_FORMAT_ARGB32: c_int = 0;
const SAMPLE: c_int = 24;

/// `GtkUi::InitializeFontSettings` and `AddGtkNativeColorMixer`'s tooltip colours, as
/// `0xRRGGBBAA`.
#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub font_pixels: f32,
    pub font_weight: f32,
    pub italic: bool,
    pub tooltip_background: u32,
    pub tooltip_foreground: u32,
}

#[repr(C)]
#[derive(Default)]
struct Rgba {
    red: f64,
    green: f64,
    blue: f64,
    alpha: f64,
}

/// Reads the theme once, on the first call, from GTK on the Wayland or the X11 backend; GTK is
/// then left loaded, as Chromium leaves it.
pub fn theme(wayland: bool) -> Option<&'static Theme> {
    static THEME: OnceLock<Option<Theme>> = OnceLock::new();
    // SAFETY: GTK is initialised and used from the thread that first asks, the main thread of
    // every caller, and nothing else in the process uses it.
    THEME.get_or_init(|| unsafe { read(wayland) }).as_ref()
}

struct Gtk(Library);

impl Gtk {
    /// # Safety
    /// `T` is the C signature of `name`.
    unsafe fn get<T: Copy>(&self, name: &str) -> Option<T> {
        // SAFETY: the caller gives the signature.
        unsafe { self.0.get::<T>(name.as_bytes()).ok().map(|f| *f) }
    }
}

macro_rules! call {
    ($gtk:expr, $name:literal: fn($($arg:ty),*) $(-> $ret:ty)?; $($value:expr),*) => {{
        let f: unsafe extern "C" fn($($arg),*) $(-> $ret)? = $gtk.get($name)?;
        f($($value),*)
    }};
}

unsafe fn read(wayland: bool) -> Option<Theme> {
    // Built at run time: the release check rejects a binary that holds the library's name, the
    // sign of a hard dependency on GTK, which asrs must start without.
    let name = format!("libgtk-{}.so.0", std::hint::black_box(3));
    // SAFETY: loading GTK runs its initialisers, which have no preconditions.
    let gtk = Gtk(unsafe { Library::new(name) }.ok()?);
    // SAFETY: every call below has its signature from GTK 3, Pango, GObject and cairo.
    unsafe {
        let backend = if wayland { c"wayland" } else { c"x11" };
        call!(gtk, "gdk_set_allowed_backends": fn(*const c_char); backend.as_ptr());
        if call!(gtk, "gtk_init_check": fn(*mut c_int, *mut c_void) -> c_int; std::ptr::null_mut(), std::ptr::null_mut())
            == 0
        {
            return None;
        }
        let (font_pixels, font_weight, italic) = font(&gtk, wayland)?;
        let tooltip = node(&gtk, std::ptr::null_mut(), "tooltip", &["background"])?;
        let tooltip_background = background(&gtk, tooltip)?;
        let label = node(&gtk, tooltip, "label", &[])?;
        let tooltip_foreground = color(&gtk, label)?;
        Some(Theme {
            font_pixels,
            font_weight,
            italic,
            tooltip_background,
            tooltip_foreground,
        })
    }
}

/// `FontScale`.
unsafe fn font_scale(gtk: &Gtk) -> Option<f64> {
    // SAFETY: signatures from GTK 3 and GObject; `g_object_get`'s list ends with a null name.
    unsafe {
        let settings = call!(gtk, "gtk_settings_get_default": fn() -> Ptr;);
        let mut dpi: c_int = -1;
        if !settings.is_null() {
            let get: unsafe extern "C" fn(Ptr, *const c_char, ...) = gtk.get("g_object_get")?;
            get(
                settings,
                c"gtk-xft-dpi".as_ptr(),
                &raw mut dpi,
                std::ptr::null::<c_char>(),
            );
        }
        let resolution = if dpi > 0 {
            f64::from(dpi) / 1024.0
        } else {
            let screen = call!(gtk, "gdk_screen_get_default": fn() -> Ptr;);
            if screen.is_null() {
                0.0
            } else {
                call!(gtk, "gdk_screen_get_resolution": fn(Ptr) -> f64; screen)
            }
        };
        let scale = if resolution > 0.0 {
            resolution / DEFAULT_DPI
        } else {
            1.0
        };
        Some((scale * 64.0).round() / 64.0)
    }
}

/// The size in px, weight and slant of a `GtkLabel`'s font, as `InitializeFontSettings` takes
/// them: on Wayland the font scale is part of the device scale instead.
unsafe fn font(gtk: &Gtk, wayland: bool) -> Option<(f32, f32, bool)> {
    // SAFETY: signatures from GTK 3, GObject and Pango.
    unsafe {
        let label = call!(gtk, "gtk_label_new": fn(*const c_char) -> Ptr; std::ptr::null());
        if label.is_null() {
            return None;
        }
        call!(gtk, "g_object_ref_sink": fn(Ptr) -> Ptr; label);
        let context = call!(gtk, "gtk_widget_get_pango_context": fn(Ptr) -> Ptr; label);
        let desc = call!(gtk, "pango_context_get_font_description": fn(Ptr) -> Ptr; context);
        let size = f64::from(call!(gtk, "pango_font_description_get_size": fn(Ptr) -> c_int; desc))
            / PANGO_SCALE;
        let absolute =
            call!(gtk, "pango_font_description_get_size_is_absolute": fn(Ptr) -> c_int; desc) != 0;
        let weight = call!(gtk, "pango_font_description_get_weight": fn(Ptr) -> c_int; desc);
        let italic = call!(gtk, "pango_font_description_get_style": fn(Ptr) -> c_int; desc) == 2;
        call!(gtk, "g_object_unref": fn(Ptr); label);
        let pixels = if absolute {
            size
        } else {
            size * DEFAULT_DPI / 72.0
        };
        let pixels = if wayland {
            pixels
        } else {
            pixels * font_scale(gtk)?
        };
        Some((pixels.round() as f32, weight as f32, italic))
    }
}

/// `AppendCssNodeToStyleContext` of GTK 3 for a node named `object` with `classes`, in the
/// normal state at scale 1.
unsafe fn node(gtk: &Gtk, parent: Ptr, object: &str, classes: &[&str]) -> Option<Ptr> {
    let cstring = |s: &str| std::ffi::CString::new(s).ok();
    // SAFETY: signatures from GTK 3; the path is copied into the context before it is unrefd.
    unsafe {
        let path = if parent.is_null() {
            call!(gtk, "gtk_widget_path_new": fn() -> Ptr;)
        } else {
            let own = call!(gtk, "gtk_style_context_get_path": fn(Ptr) -> Ptr; parent);
            call!(gtk, "gtk_widget_path_copy": fn(Ptr) -> Ptr; own)
        };
        call!(gtk, "gtk_widget_path_append_type": fn(Ptr, usize) -> c_int; path, G_TYPE_NONE);
        let object = cstring(object)?;
        call!(gtk, "gtk_widget_path_iter_set_object_name": fn(Ptr, c_int, *const c_char); path, -1, object.as_ptr());
        for class in classes.iter().chain(&["chromium"]) {
            let class = cstring(class)?;
            call!(gtk, "gtk_widget_path_iter_add_class": fn(Ptr, c_int, *const c_char); path, -1, class.as_ptr());
        }
        call!(gtk, "gtk_widget_path_iter_set_state": fn(Ptr, c_int, c_uint); path, -1, STATE_NORMAL);
        let context = call!(gtk, "gtk_style_context_new": fn() -> Ptr;);
        call!(gtk, "gtk_style_context_set_path": fn(Ptr, Ptr); context, path);
        call!(gtk, "gtk_style_context_set_state": fn(Ptr, c_uint); context, STATE_NORMAL);
        call!(gtk, "gtk_style_context_set_scale": fn(Ptr, c_int); context, 1);
        call!(gtk, "gtk_style_context_set_parent": fn(Ptr, Ptr); context, parent);
        call!(gtk, "gtk_widget_path_unref": fn(Ptr); path);
        Some(context)
    }
}

unsafe fn parent(gtk: &Gtk, context: Ptr) -> Option<Ptr> {
    // SAFETY: signature from GTK 3.
    unsafe { Some(call!(gtk, "gtk_style_context_get_parent": fn(Ptr) -> Ptr; context)) }
}

/// `GetBgColorFromStyleContext`: the context's background and its parents', without borders,
/// radii or shadows, rendered into a 24 px square and averaged.
unsafe fn background(gtk: &Gtk, context: Ptr) -> Option<u32> {
    const CSS: &CStr = c"* {border-radius: 0px;border-style: none;box-shadow: none;}";
    // SAFETY: signatures from GTK 3 and cairo; the surface is ARGB32 with a stride of 4 * width,
    // which cairo gives a 24 px wide surface.
    unsafe {
        let provider = call!(gtk, "gtk_css_provider_new": fn() -> Ptr;);
        call!(gtk, "gtk_css_provider_load_from_data": fn(Ptr, *const c_char, isize, Ptr) -> c_int; provider, CSS.as_ptr(), -1, std::ptr::null_mut());
        let mut at = context;
        let mut chain = Vec::new();
        while !at.is_null() {
            call!(gtk, "gtk_style_context_add_provider": fn(Ptr, Ptr, c_uint); at, provider, PRIORITY_MAX);
            chain.push(at);
            at = parent(gtk, at)?;
        }
        call!(gtk, "g_object_unref": fn(Ptr); provider);
        let surface = call!(gtk, "cairo_image_surface_create": fn(c_int, c_int, c_int) -> Ptr; CAIRO_FORMAT_ARGB32, SAMPLE, SAMPLE);
        let cairo = call!(gtk, "cairo_create": fn(Ptr) -> Ptr; surface);
        for context in chain.iter().rev() {
            call!(gtk, "gtk_render_background": fn(Ptr, Ptr, f64, f64, f64, f64); *context, cairo, 0.0, 0.0, f64::from(SAMPLE), f64::from(SAMPLE));
        }
        call!(gtk, "cairo_surface_flush": fn(Ptr); surface);
        let data = call!(gtk, "cairo_image_surface_get_data": fn(Ptr) -> *const u32; surface);
        let count = (SAMPLE * SAMPLE) as usize;
        let pixels = if data.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(data, count).to_vec()
        };
        call!(gtk, "cairo_destroy": fn(Ptr); cairo);
        call!(gtk, "cairo_surface_destroy": fn(Ptr); surface);
        Some(average(&pixels))
    }
}

/// `CairoSurface::GetAveragePixelValue(false)` of premultiplied `0xAARRGGBB` pixels.
fn average(pixels: &[u32]) -> u32 {
    let [mut a, mut r, mut g, mut b] = [0u64; 4];
    for pixel in pixels {
        let [pa, pr, pg, pb] = pixel.to_be_bytes().map(u64::from);
        a += pa;
        r += pr;
        g += pg;
        b += pb;
    }
    if a == 0 {
        return 0;
    }
    let channel = |c: u64| (c * 255 / a) as u32 & 0xff;
    let alpha = (a / pixels.len() as u64) as u32 & 0xff;
    channel(r) << 24 | channel(g) << 16 | channel(b) << 8 | alpha
}

/// `GtkStyleContextGetColor`.
unsafe fn color(gtk: &Gtk, context: Ptr) -> Option<u32> {
    // SAFETY: signatures from GTK 3; `GdkRGBA` is four doubles.
    unsafe {
        let state = call!(gtk, "gtk_style_context_get_state": fn(Ptr) -> c_uint; context);
        let mut rgba = Rgba::default();
        call!(gtk, "gtk_style_context_get_color": fn(Ptr, c_uint, *mut Rgba); context, state, &raw mut rgba);
        let channel = |v: f64| (v * 255.0) as u32 & 0xff;
        Some(
            channel(rgba.red) << 24
                | channel(rgba.green) << 16
                | channel(rgba.blue) << 8
                | channel(rgba.alpha),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_average_weighs_colour_by_alpha() {
        assert_eq!(average(&[0xcc00_0000; 4]), 0x0000_00cc);
        assert_eq!(average(&[0xffff_ffff, 0]), 0xffff_ff7f);
        assert_eq!(average(&[0, 0]), 0);
    }
}
