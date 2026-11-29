//! Read-back and input-injection helpers for platform checks and manual debugging. Nothing in the
//! app proper calls these.

use gpui_kit::{ScrollDelta, Window};

use super::{PopupMenu, WheelDelta, imp};

/// A window rectangle in screen points. On macOS the origin is the bottom-left of the primary
/// screen and y grows upwards.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl WindowImage {
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = (y as usize * self.width as usize + x as usize) * 4;
        [
            self.rgba[i],
            self.rgba[i + 1],
            self.rgba[i + 2],
            self.rgba[i + 3],
        ]
    }
}

/// One native scroll-wheel event, by its CGEvent fields (axis 1 is y, axis 2 is x).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WheelSample {
    pub continuous: bool,
    pub delta: [i32; 2],
    pub point_delta: [i64; 2],
    pub fixed_delta: [f64; 2],
    pub scroll_phase: i64,
    pub momentum_phase: i64,
}

/// GPUI's `ScrollDelta` in comparable form.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GpuiDelta {
    Pixels([f32; 2]),
    Lines([f32; 2]),
}

impl GpuiDelta {
    pub fn of(delta: &ScrollDelta) -> Self {
        match delta {
            ScrollDelta::Pixels(p) => Self::Pixels([f32::from(p.x), f32::from(p.y)]),
            ScrollDelta::Lines(l) => Self::Lines([l.x, l.y]),
        }
    }
}

/// What each side makes of one native wheel event: Chromium's `WebMouseWheelEvent` deltas and
/// the delta GPUI reports.
#[derive(Clone, Debug, PartialEq)]
pub struct WheelReading {
    pub chromium: WheelDelta,
    pub gpui: GpuiDelta,
}

/// A two-finger trackpad flick with momentum (phases began, changed, ended, then momentum
/// begin, continue, end), followed by notched wheel ticks of 1, 3, -1 and -5 lines. Synthetic
/// CGEvents carry integer point deltas only, so GPUI's `scrollingDeltaY` equals the integer here;
/// on real trackpads it is fractional while Chromium still reads the integer.
pub fn wheel_gesture_samples() -> Vec<WheelSample> {
    let trackpad = |point: i64, fixed: f64, scroll_phase: i64, momentum_phase: i64| WheelSample {
        continuous: true,
        delta: [0, point.signum() as i32],
        point_delta: [0, point],
        fixed_delta: [0.0, fixed],
        scroll_phase,
        momentum_phase,
    };
    let notch = |lines: i32| WheelSample {
        delta: [0, lines],
        fixed_delta: [0.0, f64::from(lines)],
        ..WheelSample::default()
    };
    vec![
        trackpad(0, 0.0, 1, 0),
        trackpad(1, 0.578125, 2, 0),
        trackpad(3, 2.71875, 2, 0),
        trackpad(7, 6.890625, 2, 0),
        trackpad(12, 12.3125, 2, 0),
        trackpad(9, 8.5, 2, 0),
        trackpad(-2, -1.5, 2, 0),
        trackpad(0, 0.0, 4, 0),
        trackpad(11, 10.6171875, 0, 1),
        trackpad(6, 6.25, 0, 2),
        trackpad(2, 1.8984375, 0, 2),
        trackpad(1, 0.5, 0, 2),
        trackpad(0, 0.0, 0, 3),
        notch(1),
        notch(3),
        notch(-1),
        notch(-5),
    ]
}

/// Builds the native menu for `menu` and reads the tree back from the OS.
pub fn native_menu_roundtrip(menu: &PopupMenu) -> Option<PopupMenu> {
    imp::probe::native_menu_roundtrip(menu)
}

/// A `<select>` popup's native menu read back from the OS.
#[derive(Clone, Debug, PartialEq)]
pub struct SelectMenuReading {
    pub items: Vec<SelectMenuItemReading>,
    /// The tag of the item the popup cell positions over the control.
    pub selected_tag: Option<isize>,
    pub pulls_down: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SelectMenuItemReading {
    pub separator: bool,
    /// The plain title, which AppKit's type-to-select matches.
    pub title: String,
    /// The string the menu draws.
    pub attributed_title: Option<String>,
    pub font_size: Option<f64>,
    pub enabled: bool,
    pub tag: isize,
}

/// Chooses item `index` of the popup open over `window`, as a click on it would, and closes the
/// menu. Returns whether a popup was open.
pub fn choose_open_popup_item(window: &Window, index: usize) -> bool {
    imp::probe::choose_open_popup_item(window, index)
}

/// Builds the native popup for a `<select>` and reads its menu and cell back from the OS,
/// without running it.
pub fn select_menu_roundtrip(menu: &super::SelectMenu) -> Option<SelectMenuReading> {
    imp::probe::select_menu_roundtrip(menu)
}

/// The application's main menu read back from the OS, with each item's role as its native
/// wiring shows it, and the titles of the items the OS added on its own. `works_when_hidden`
/// is read only for items with a key equivalent, the only ones it affects, and is true for the
/// rest.
pub fn read_application_menu() -> Option<(PopupMenu, Vec<String>)> {
    imp::probe::read_application_menu()
}

/// Chooses the main menu entry at `path`, as a click on it would.
pub fn perform_application_menu_item(path: &[usize]) -> bool {
    imp::probe::perform_application_menu_item(path)
}

/// Takes the app out of the Dock, so that a check on hidden windows disturbs nobody.
pub fn stay_in_background() {
    imp::probe::stay_in_background();
}

/// The main menu item of a role AppKit performs through the responder chain, and where the chain
/// from a window's first responder sends it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuRole {
    pub action: String,
    /// After AppKit has had its chance to validate the menu.
    pub enabled: bool,
    /// The class of the object the action goes to, and the class that implements it.
    pub target: Option<(String, String)>,
}

pub fn menu_role(window: &Window, role: &str) -> Option<MenuRole> {
    imp::probe::menu_role(window, role)
}

/// Sends the role's main menu item to the responder [`menu_role`] names, from the run loop as
/// AppKit does. Returns whether there is one.
pub fn perform_menu_role(window: &Window, role: &str) -> bool {
    imp::probe::perform_menu_role(window, role)
}

/// Sends a role's action to the app's delegate, where it ends without a window to take it.
pub fn perform_menu_role_without_window(role: &str) -> Option<()> {
    imp::probe::perform_menu_role_without_window(role)
}

pub fn validate_menu_role_without_window(role: &str) -> Option<bool> {
    imp::probe::validate_menu_role_without_window(role)
}

/// Has `toggleFullScreen:` only count, so that a check does not switch spaces.
pub fn intercept_full_screen() -> bool {
    imp::probe::intercept_full_screen()
}

pub fn full_screen_toggles() -> usize {
    imp::probe::full_screen_toggles()
}

/// Posts a notification of AppKit's about `window`, from the run loop.
pub fn post_window_notification(window: &Window, name: &str) {
    imp::probe::post_window_notification(window, name);
}

pub fn can_become_main(window: &Window) -> Option<bool> {
    imp::probe::can_become_main(window)
}

/// Has AppKit make `window` the main window from the run loop as in an active app, which this one
/// need not be, and which takes no focus.
pub fn make_main(window: &Window) {
    imp::probe::make_main(window);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowChrome {
    pub title: bool,
    pub buttons: bool,
}

pub fn window_chrome(window: &Window) -> Option<WindowChrome> {
    imp::probe::window_chrome(window)
}

/// `-[NSWindow setRepresentedFilename:]`, which the oracle's injected libraries listen to.
pub fn set_represented_filename(window: &Window, name: &str) {
    imp::probe::set_represented_filename(window, name);
}

/// Offers the main menu a key-down event with the given characters and `NSEventModifierFlags`.
/// Returns whether an entry took it.
pub fn perform_key_equivalent(key: &str, modifiers: u32) -> bool {
    imp::probe::perform_key_equivalent(key, modifiers)
}

/// The frame size the window's delegate answers a live resize to `size` with.
pub fn will_resize(window: &Window, size: (f64, f64)) -> Option<(f64, f64)> {
    imp::probe::will_resize(window, size)
}

/// How much larger a titled, resizable window's frame is than its content on a display at `scale`.
pub fn framed_window(scale: f64) -> Option<(f64, f64)> {
    imp::probe::framed_window(scale)
}

/// Takes a key-down event with this virtual key code off the application's queue, and what
/// [`super::numpad_enter`] says while it is the current event.
pub fn numpad_enter_for(key_code: u16) -> Option<bool> {
    imp::probe::numpad_enter_for(key_code)
}

pub fn read_wheel_sample(sample: &WheelSample) -> Option<WheelReading> {
    imp::probe::read_wheel_sample(sample)
}

/// Posts a native wheel event at the centre of `window`'s content. See [`post_wheel_at`].
pub fn post_wheel(window: &Window, sample: &WheelSample) -> bool {
    imp::probe::post_wheel(window, sample)
}

/// Moves the cursor to a point in global top-left screen coordinates and posts a native wheel
/// event there through the HID event tap, so the window server routes it to whatever window is
/// under the cursor, exactly like a device event.
pub fn post_wheel_at(x: f64, y: f64, sample: &WheelSample) -> bool {
    imp::probe::post_wheel_at(x, y, sample)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseAction {
    Down,
    Drag,
    Up,
}

/// A left-button event at a point in global top-left screen coordinates, posted through the HID
/// event tap like a real mouse.
pub fn post_mouse(action: MouseAction, x: f64, y: f64) -> bool {
    imp::probe::post_mouse(action, x, y)
}

/// What a synthetic pointer device stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerKind {
    Touch,
    Pen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContactPhase {
    Down,
    Move,
    Up,
    /// A pen in range, not touching.
    Hover,
}

/// One contact of a frame of pointer input, at a point in screen px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Contact {
    pub id: u32,
    pub x: f64,
    pub y: f64,
    pub phase: ContactPhase,
}

/// A touch screen or pen digitizer of `InjectSyntheticPointerInput`, whose frames reach windows
/// as a real one's do.
#[cfg(windows)]
pub use super::win::probe::SyntheticPointer;

/// The cursor position in global top-left screen coordinates.
pub fn cursor_location() -> (f64, f64) {
    imp::probe::cursor_location()
}

/// The handle of the window that has the activation, on X11 the keyboard focus.
#[cfg(any(windows, target_os = "linux"))]
pub fn foreground_window() -> Option<u32> {
    imp::probe::foreground_window()
}

/// Brings another process's window to the foreground, which the foreground process may do.
#[cfg(windows)]
pub fn set_foreground_window(number: u32) -> bool {
    imp::probe::set_foreground_window(number)
}

pub fn warp_cursor(x: f64, y: f64) {
    imp::probe::warp_cursor(x, y);
}

pub fn window_frame(window: &Window) -> Option<Frame> {
    imp::probe::window_frame(window)
}

pub fn content_size(window: &Window) -> Option<(f64, f64)> {
    imp::probe::content_size(window)
}

pub fn window_number(window: &Window) -> Option<u32> {
    imp::probe::window_number(window)
}

/// Frames of the visible popup menu windows of this process.
pub fn menu_window_frames() -> Vec<Frame> {
    imp::probe::menu_window_frames()
}

pub fn hides_on_deactivate(window: &Window) -> Option<bool> {
    imp::probe::hides_on_deactivate(window)
}

/// Whether any part of the window is on screen: ordered in and not fully covered.
pub fn is_visible(window: &Window) -> Option<bool> {
    imp::probe::is_visible(window)
}

pub fn app_is_active() -> Option<bool> {
    imp::probe::app_is_active()
}

/// Whether `window` is attached as a sheet to `parent`.
pub fn is_sheet_of(window: &Window, parent: &Window) -> bool {
    imp::probe::is_sheet_of(window, parent)
}

/// Clicks the button titled `title` in the sheet attached to `parent`, as a user would.
pub fn click_sheet_button(parent: &Window, title: &str) -> bool {
    imp::probe::click_sheet_button(parent, title)
}

/// The configuration of the open or save panel attached to `parent` as a sheet.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PanelState {
    pub open: bool,
    pub title: String,
    pub message: String,
    pub prompt: String,
    pub allowed_file_types: Vec<String>,
    pub directory: Option<String>,
    pub name: String,
    pub can_create_directories: bool,
    pub can_choose_files: bool,
    pub can_choose_directories: bool,
    pub allows_multiple_selection: bool,
}

pub fn sheet_panel_state(parent: &Window) -> Option<PanelState> {
    imp::probe::sheet_panel_state(parent)
}

/// Cancels the open or save panel attached to `parent`.
pub fn cancel_sheet_panel(parent: &Window) -> bool {
    imp::probe::cancel_sheet_panel(parent)
}

pub fn has_attached_sheet(window: &Window) -> bool {
    imp::probe::has_attached_sheet(window)
}

pub fn has_sidebar_vibrancy(window: &Window) -> bool {
    imp::probe::has_sidebar_vibrancy(window)
}

/// Undoes [`super::tag_srgb_colorspace`], leaving the drawable untagged as GPUI makes it.
pub fn untag_colorspace(window: &Window) -> bool {
    imp::probe::untag_colorspace(window)
}

/// Height of the primary screen in points, for converting between AppKit's bottom-left and
/// global top-left screen coordinates.
pub fn screen_height() -> f64 {
    imp::probe::screen_height()
}

/// Posts AppKit's notification of a changed scrollbar style.
#[cfg(target_os = "macos")]
pub fn post_scroller_style_change() {
    super::mac::scrollbars::post_style_change();
}

/// What AppKit gets for tooltips set one after the other on one view, and whether its tooltip
/// manager then owns the view's tracking rect.
pub fn tooltip_roundtrip(texts: &[&str]) -> Vec<(Option<String>, bool)> {
    imp::probe::tooltip_roundtrip(texts)
}

pub fn is_tagged_srgb(window: &Window) -> Option<bool> {
    imp::probe::is_tagged_srgb(window)
}

/// The frame size the window's delegate answers for a proposed live-resize frame size.
pub fn proposed_resize(window: &Window, width: f64, height: f64) -> Option<(f64, f64)> {
    imp::probe::proposed_resize(window, width, height)
}

/// The window's composited pixels, as the window server holds them, including the backdrop of
/// translucent regions.
pub fn capture_window(window_number: u32) -> Option<WindowImage> {
    imp::probe::capture_window(window_number)
}

pub fn can_post_events() -> bool {
    imp::probe::can_post_events()
}

pub fn can_capture_screen() -> bool {
    imp::probe::can_capture_screen()
}

/// An X11 window's `WM_NORMAL_HINTS` or a Win32 window's track sizes, in device px, and whether it
/// is kept above others.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SizeHints {
    pub min: Option<(i32, i32)>,
    pub max: Option<(i32, i32)>,
    /// The minimum's and the maximum's numerator and denominator.
    pub aspect: Option<[i32; 4]>,
    pub above: bool,
}

/// The hints of the window `number` (see [`window_number`]) on `window`'s display.
pub fn size_hints(window: &Window, number: u32) -> Option<SizeHints> {
    imp::probe::size_hints(window, number)
}

/// Presses the keys of X11 keysyms or Windows virtual key codes in turn, then releases them.
pub fn post_keys(keysyms: &[u32]) -> bool {
    imp::probe::post_keys(keysyms)
}

/// What [`power`](super::power) reads from the system.
pub fn battery_power() -> Option<bool> {
    super::power::source::battery_power()
}

/// `DWMWA_SYSTEMBACKDROP_TYPE` of the window with this handle.
#[cfg(windows)]
pub fn backdrop_type(number: u32) -> Option<i32> {
    imp::probe::backdrop_type(number)
}

/// The window's and its client area's `[left, top, right, bottom]` on screen, in device px.
#[cfg(windows)]
pub fn rects(number: u32) -> Option<[[i32; 4]; 2]> {
    imp::probe::rects(number)
}

/// What the window answers a live resize of `edge` (a `WMSZ_*`) to this window rect with.
#[cfg(windows)]
pub fn sizing(number: u32, edge: u32, rect: [i32; 4]) -> [i32; 4] {
    imp::probe::sizing(number, edge, rect)
}

/// Tells the window its display's scale changed.
#[cfg(windows)]
pub fn change_scale(number: u32, scale: u32) {
    imp::probe::change_scale(number, scale);
}

/// The screen's pixels, in device px, where the platform lets them be read.
pub fn screen_image(x: i32, y: i32, width: i32, height: i32) -> Option<WindowImage> {
    #[cfg(any(windows, target_os = "linux"))]
    return imp::probe::screen_image(x, y, width, height);
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (x, y, width, height);
        None
    }
}

/// A visible top-level window: its handle, its and its client area's rects as [`rects`] gives
/// them, and its `GWL_STYLE` and `GWL_EXSTYLE`.
#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TopLevel {
    pub number: u32,
    pub rects: [[i32; 4]; 2],
    pub style: u32,
    pub ex_style: u32,
}

/// The visible top-level windows of a process, frontmost first.
#[cfg(windows)]
pub fn top_levels(process: u32) -> Vec<TopLevel> {
    imp::probe::top_levels(process)
}

/// A viewable child of the X11 root window: its id, its box in device px as `[left, top, right,
/// bottom]`, whether it is override-redirect, and the names of its `_NET_WM_WINDOW_TYPE`.
#[cfg(target_os = "linux")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RootChild {
    pub number: u32,
    pub rect: [i32; 4],
    pub override_redirect: bool,
    pub types: Vec<String>,
}

/// Gives the X11 window with this id the keyboard focus, where no window manager does.
#[cfg(target_os = "linux")]
pub fn focus_window(number: u32) -> bool {
    imp::probe::focus_window(number)
}

/// The viewable children of the X11 root window, bottom first.
#[cfg(target_os = "linux")]
pub fn root_children() -> Vec<RootChild> {
    imp::probe::root_children()
}

/// Electron's `minimize`, `maximize`, `unmaximize` or `restore` of the window with this handle.
#[cfg(windows)]
pub fn show_window(number: u32, state: &str) {
    imp::probe::show_window(number, state);
}
