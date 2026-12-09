//! macOS window chrome: a taller title bar for tabs. AppKit draws the traffic
//! lights for a 28 pt bar; this moves them to the vertical centre of a taller
//! one (like Tauri's trafficLightPosition). AppKit puts them back on resize
//! and on layout passes, so `place_traffic_lights` runs on every frame and
//! only touches the views when they have moved.

use winit::window::Window;

/// Centre the traffic lights in a `bar_h` points tall bar, `x` points from
/// the left edge.
#[cfg(target_os = "macos")]
pub fn place_traffic_lights(window: &Window, bar_h: f64, x: f64) {
    use objc2::rc::Retained;
    use objc2_app_kit::{NSView, NSWindowButton};
    use objc2_foundation::NSPoint;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if objc2::MainThreadMarker::new().is_none() {
        return;
    }
    let Ok(handle) = window.window_handle() else { return };
    let RawWindowHandle::AppKit(h) = handle.as_raw() else { return };
    let Some(view) = (unsafe { Retained::<NSView>::retain(h.ns_view.as_ptr().cast()) }) else { return };
    let Some(win) = view.window() else { return };
    let buttons: Vec<_> = [NSWindowButton::CloseButton, NSWindowButton::MiniaturizeButton, NSWindowButton::ZoomButton]
        .into_iter()
        .filter_map(|b| win.standardWindowButton(b))
        .collect();
    let [close, mini, _zoom] = buttons.as_slice() else { return };
    // NSTitlebarContainerView: the buttons' grandparent.
    let Some(parent) = (unsafe { close.superview() }) else { return };
    let Some(container) = (unsafe { parent.superview() }) else { return };
    // Cheap when nothing moved: this runs every frame.
    let want_y = ((bar_h - close.frame().size.height) / 2.0).round();
    if close.frame().origin.x == x && close.frame().origin.y == want_y && container.frame().size.height == bar_h {
        return;
    }
    let gap = mini.frame().origin.x - close.frame().origin.x;
    let mut rect = container.frame();
    rect.size.height = bar_h;
    rect.origin.y = win.frame().size.height - bar_h;
    container.setFrame(rect);
    // The NSTitlebarView inside fills the container.
    let mut pr = parent.frame();
    pr.origin.y = 0.0;
    pr.size.height = bar_h;
    parent.setFrame(pr);
    for (i, b) in buttons.iter().enumerate() {
        let f = b.frame();
        b.setFrameOrigin(NSPoint::new(x + i as f64 * gap, ((bar_h - f.size.height) / 2.0).round()));
    }
}

#[cfg(not(target_os = "macos"))]
pub fn place_traffic_lights(_window: &Window, _bar_h: f64, _x: f64) {}

/// The window is in native full screen (the green button / ⌃⌘F): AppKit
/// hides the traffic lights there.
#[cfg(target_os = "macos")]
pub fn is_fullscreen(window: &Window) -> bool {
    use objc2::rc::Retained;
    use objc2_app_kit::{NSView, NSWindowStyleMask};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if objc2::MainThreadMarker::new().is_none() {
        return window.fullscreen().is_some();
    }
    let Ok(handle) = window.window_handle() else { return false };
    let RawWindowHandle::AppKit(h) = handle.as_raw() else { return false };
    let Some(view) = (unsafe { Retained::<NSView>::retain(h.ns_view.as_ptr().cast()) }) else { return false };
    view.window().is_some_and(|w| w.styleMask().contains(NSWindowStyleMask::FullScreen))
}

#[cfg(not(target_os = "macos"))]
pub fn is_fullscreen(window: &Window) -> bool {
    window.fullscreen().is_some()
}
