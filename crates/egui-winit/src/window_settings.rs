use egui::ViewportBuilder;

/// On Mac and Windows, [`WindowSettings::initialize_window`] moves the window to its saved position
/// after it is created, and only then maximizes it or makes it fullscreen.
const PLACE_AFTER_CREATION: bool = cfg!(any(target_os = "macos", target_os = "windows"));

/// Position and size of a native window.
///
/// Windows and Linux position windows in physical pixels, which are unambiguous
/// across monitors with different scale factors. Mac positions them in logical points.
/// We store the position in pixels together with the scale factor it was saved with,
/// so it can be converted to the logical units winit and Mac expect at restore time.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Deserialize, serde::Serialize))]
pub struct WindowGeometry {
    /// Position of window frame/titlebar in physical pixels.
    outer_position_pixels: Option<egui::Pos2>,

    /// Scale factor of the window when it was saved, without egui zoom.
    ///
    /// Needed to convert `outer_position_pixels` to logical units, which
    /// `ViewportBuilder::with_position` and Mac's `set_outer_position` take.
    /// Stored because at restore time there is no window to ask yet, and the
    /// monitor winit creates it on may not be the one it was saved on.
    scale_factor: f32,

    /// Inner size of window in points.
    inner_size_points: egui::Vec2,
}

impl WindowGeometry {
    pub fn from_window(egui_zoom_factor: f32, window: &winit::window::Window) -> Self {
        let scale_factor = window.scale_factor() as f32;
        let inner_size = window.inner_size();
        Self {
            outer_position_pixels: window
                .outer_position()
                .ok()
                .map(|p| egui::pos2(p.x as f32, p.y as f32)),
            scale_factor,
            inner_size_points: egui::vec2(inner_size.width as f32, inner_size.height as f32)
                / (egui_zoom_factor * scale_factor),
        }
    }
}

/// Can be used to store native window settings (position and size).
#[derive(Clone, Copy, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Deserialize, serde::Serialize))]
pub struct WindowSettings {
    /// Position and size when neither maximized nor fullscreen.
    normal_geometry: WindowGeometry,

    fullscreen: bool,

    maximized: bool,
}

impl WindowSettings {
    /// While maximized or fullscreen, keeps `last_normal_geometry`, so the window restores to it.
    pub fn from_window(
        egui_zoom_factor: f32,
        window: &winit::window::Window,
        last_normal_geometry: Option<WindowGeometry>,
    ) -> Self {
        let fullscreen = window.fullscreen().is_some();
        let maximized = window.is_maximized();
        let normal_geometry = last_normal_geometry
            .filter(|_| fullscreen || maximized)
            .unwrap_or_else(|| WindowGeometry::from_window(egui_zoom_factor, window));
        Self {
            normal_geometry,
            fullscreen,
            maximized,
        }
    }

    pub fn inner_size_points(&self) -> egui::Vec2 {
        self.normal_geometry.inner_size_points
    }

    /// Position and size when neither maximized nor fullscreen.
    pub fn normal_geometry(&self) -> WindowGeometry {
        self.normal_geometry
    }

    pub fn initialize_viewport_builder(
        &self,
        egui_zoom_factor: f32,
        mut viewport_builder: ViewportBuilder,
    ) -> ViewportBuilder {
        profiling::function_scope!();

        let geometry = &self.normal_geometry;

        if let Some(pos) = geometry.outer_position_pixels {
            // On Windows, winit converts this back to pixels with the scale factor of the monitor
            // the window is created on, which can differ from `geometry.scale_factor`.
            // So on Mac and Windows, `initialize_window` sets the saved position again.
            viewport_builder =
                viewport_builder.with_position(pos / (egui_zoom_factor * geometry.scale_factor));
        }

        viewport_builder = viewport_builder.with_inner_size(geometry.inner_size_points);
        if PLACE_AFTER_CREATION {
            // Moving a maximized or fullscreen window resets it,
            // so `initialize_window` maximizes or enters fullscreen after moving.
            viewport_builder
                .with_fullscreen(false)
                .with_maximized(false)
        } else {
            viewport_builder
                .with_fullscreen(self.fullscreen)
                .with_maximized(self.maximized)
        }
    }

    pub fn initialize_window(&self, window: &winit::window::Window) {
        if !PLACE_AFTER_CREATION {
            return;
        }

        // The position from `initialize_viewport_builder` can be off:
        // on Windows, winit converts it to pixels with the scale factor of the monitor the window
        // was created on, not the one we saved it on.
        // On Mac, windows were sometimes not restored onto secondary monitors from it alone.
        // So set the saved position directly, in the unit each platform positions windows in:
        let geometry = &self.normal_geometry;
        if let Some(pos) = geometry.outer_position_pixels {
            if cfg!(target_os = "macos") {
                // Mac places windows in points. Pixels are ambiguous across monitors with different scale factors.
                let pos = pos / geometry.scale_factor;
                #[expect(
                    clippy::disallowed_types,
                    reason = "these are OS points, unaffected by egui zoom"
                )]
                window.set_outer_position(winit::dpi::LogicalPosition::new(pos.x, pos.y));
            } else {
                window.set_outer_position(winit::dpi::PhysicalPosition::new(pos.x, pos.y));
            }
        }

        if self.fullscreen && cfg!(target_os = "macos") {
            // Mac only enters fullscreen once the window is visible, animating from its current frame.
            // Maximize so the first frame fills the screen,
            // and enter fullscreen in `before_first_show`.
            window.set_maximized(true);
        } else if self.fullscreen {
            window.set_fullscreen(Some(winit::window::Fullscreen::Borderless(None)));
        } else if self.maximized {
            crate::set_maximized(window, true);
        }
    }

    /// Call once the first frame is painted, right before showing the window.
    pub fn before_first_show(&self, window: &winit::window::Window) {
        if cfg!(target_os = "macos") && self.fullscreen {
            // Enter the fullscreen deferred by `initialize_window`.
            // Un-maximize first, so the window leaves fullscreen to its normal frame:
            window.set_maximized(false);
            window.set_fullscreen(Some(winit::window::Fullscreen::Borderless(None)));
        }
    }

    /// Call right after showing the window for the first time.
    pub fn after_first_show(&self, window: &winit::window::Window) {
        // X11 window managers ignore maximize and fullscreen requests for hidden windows,
        // so the ones from `initialize_viewport_builder` are lost:
        if is_x11(window) {
            if self.fullscreen {
                window.set_fullscreen(Some(winit::window::Fullscreen::Borderless(None)));
            } else if self.maximized {
                window.set_maximized(true);
            }
        }
    }

    pub fn clamp_size_to_sane_values(&mut self, largest_monitor_size_points: egui::Vec2) {
        use egui::NumExt as _;

        let size = &mut self.normal_geometry.inner_size_points;

        // Prevent ridiculously small windows:
        let min_size = egui::Vec2::splat(64.0);
        *size = size.at_least(min_size);

        // Make sure we don't try to create a window larger than the largest monitor
        // because on Linux that can lead to a crash.
        *size = size.at_most(largest_monitor_size_points);
    }

    pub fn clamp_position_to_monitors(
        &mut self,
        egui_zoom_factor: f32,
        event_loop: &winit::event_loop::ActiveEventLoop,
    ) {
        // If the app last ran on two monitors and only one is now connected, then
        // the given position is invalid.
        // If this happens on Mac, a maximized window gets zero size, so we drop the position.
        // If this happens on Windows, the window becomes invisible to the user 🤦‍♂️
        // So on Windows we clamp the position to the monitor it is on.
        let geometry = &mut self.normal_geometry;
        let Some(pos_px) = geometry.outer_position_pixels else {
            return;
        };

        if cfg!(target_os = "macos") {
            // Pixels mean different points on each Mac monitor, so compare in points:
            let pos = pos_px / geometry.scale_factor;
            let is_on_a_monitor = event_loop.available_monitors().any(|monitor| {
                (monitor_rect_px(&monitor) / monitor.scale_factor() as f32).contains(pos)
            });
            if !is_on_a_monitor {
                geometry.outer_position_pixels = None;
            }
        } else if cfg!(target_os = "windows") {
            // Default to the primary monitor, in case the correct monitor was disconnected.
            let Some(default_monitor) = event_loop
                .primary_monitor()
                .or_else(|| event_loop.available_monitors().next())
            else {
                return; // no monitors 🤷
            };
            let monitors: Vec<_> = event_loop
                .available_monitors()
                .map(|monitor| MonitorArea::new(&monitor))
                .collect();
            geometry.outer_position_pixels = Some(clamp_pos_to_monitors(
                egui_zoom_factor,
                geometry,
                pos_px,
                MonitorArea::new(&default_monitor),
                &monitors,
            ));
        }
    }
}

#[cfg(feature = "x11")]
fn is_x11(window: &winit::window::Window) -> bool {
    use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    matches!(
        window.window_handle().map(|h| h.as_raw()),
        Ok(RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_))
    )
}

#[cfg(not(feature = "x11"))]
fn is_x11(_window: &winit::window::Window) -> bool {
    false
}

/// Where a monitor is on the desktop, and how it is scaled.
#[derive(Clone, Copy, Debug)]
struct MonitorArea {
    rect_px: egui::Rect,
    scale_factor: f32,
}

impl MonitorArea {
    fn new(monitor: &winit::monitor::MonitorHandle) -> Self {
        Self {
            rect_px: monitor_rect_px(monitor),
            scale_factor: monitor.scale_factor() as f32,
        }
    }
}

/// The monitor that the window saved with `geometry` at `position_px` covers the most of,
/// or `default_monitor` if it is on none of them.
fn find_active_monitor(
    egui_zoom_factor: f32,
    geometry: &WindowGeometry,
    position_px: egui::Pos2,
    default_monitor: MonitorArea,
    monitors: &[MonitorArea],
) -> MonitorArea {
    profiling::function_scope!();

    // Use the scale factor the window was saved with. With each monitor's own scale factor,
    // the window would grow on a monitor with a higher one, and that monitor could win
    // even if the window was never on it.
    let window_size_px = geometry.inner_size_points * (egui_zoom_factor * geometry.scale_factor);
    let window_rect = egui::Rect::from_min_size(position_px, window_size_px);

    let mut active_monitor = default_monitor;
    let mut active_monitor_overlap = 0.0;
    for monitor in monitors {
        let overlap = window_rect.intersect(monitor.rect_px).area();

        if active_monitor_overlap < overlap {
            active_monitor = *monitor;
            active_monitor_overlap = overlap;
        }
    }

    active_monitor
}

fn monitor_rect_px(monitor: &winit::monitor::MonitorHandle) -> egui::Rect {
    let pos = monitor.position();
    let size = monitor.size();
    egui::Rect::from_min_size(
        egui::pos2(pos.x as f32, pos.y as f32),
        egui::vec2(size.width as f32, size.height as f32),
    )
}

fn clamp_pos_to_monitors(
    egui_zoom_factor: f32,
    geometry: &WindowGeometry,
    position_px: egui::Pos2,
    default_monitor: MonitorArea,
    monitors: &[MonitorArea],
) -> egui::Pos2 {
    profiling::function_scope!();

    let active_monitor = find_active_monitor(
        egui_zoom_factor,
        geometry,
        position_px,
        default_monitor,
        monitors,
    );

    let mut window_size_px =
        geometry.inner_size_points * (egui_zoom_factor * active_monitor.scale_factor);
    // Add size of title bar. This is 32 px by default in Win 10/11.
    if cfg!(target_os = "windows") {
        window_size_px +=
            egui::Vec2::new(0.0, 32.0 * egui_zoom_factor * active_monitor.scale_factor);
    }
    let monitor_rect = active_monitor.rect_px;

    // Window size cannot be negative or the subsequent `clamp` will panic.
    let window_size = (monitor_rect.size() - window_size_px).max(egui::Vec2::ZERO);
    // To get the maximum position, we get the rightmost corner of the display, then
    // subtract the size of the window to get the bottom right most value window.position
    // can have.
    position_px.clamp(monitor_rect.min, monitor_rect.min + window_size)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRIMARY: MonitorArea = MonitorArea {
        rect_px: egui::Rect {
            min: egui::pos2(0.0, 0.0),
            max: egui::pos2(2560.0, 1440.0),
        },
        scale_factor: 1.0,
    };

    /// To the right of [`PRIMARY`], scaled to 300 %.
    const SCALED: MonitorArea = MonitorArea {
        rect_px: egui::Rect {
            min: egui::pos2(2560.0, 0.0),
            max: egui::pos2(6400.0, 2160.0),
        },
        scale_factor: 3.0,
    };

    fn restored(
        position_px: egui::Pos2,
        size_points: egui::Vec2,
        scale_factor: f32,
        monitors: &[MonitorArea],
    ) -> egui::Pos2 {
        let geometry = WindowGeometry {
            outer_position_pixels: Some(position_px),
            scale_factor,
            inner_size_points: size_points,
        };
        clamp_pos_to_monitors(1.0, &geometry, position_px, PRIMARY, monitors)
    }

    /// Regression test for <https://github.com/storytold/photocraft/issues/16660>.
    #[test]
    fn a_window_is_restored_to_its_own_monitor_beside_one_with_another_scale() {
        let monitors = [PRIMARY, SCALED];

        let on_primary = egui::pos2(200.0, 120.0);
        let size = egui::vec2(2100.0, 1150.0);
        assert_eq!(restored(on_primary, size, 1.0, &monitors), on_primary);

        let on_scaled = egui::pos2(3000.0, 100.0);
        let size = egui::vec2(800.0, 500.0);
        assert_eq!(restored(on_scaled, size, 3.0, &monitors), on_scaled);
    }

    #[test]
    fn a_window_whose_monitor_is_gone_is_restored_to_the_default_monitor() {
        let on_scaled = egui::pos2(3000.0, 100.0);
        let pos = restored(on_scaled, egui::vec2(800.0, 500.0), 3.0, &[PRIMARY]);
        assert!(PRIMARY.rect_px.contains(pos), "{pos:?}");
    }
}
