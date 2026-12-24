//! Placement of the floating pill.
//!
//! The pill is anchored by the bottom-centre point of its window, so it grows
//! and shrinks in place. On Linux the window keeps one size (GTK makes it taller
//! than requested) and only its input shape changes, which avoids resize flicker
//! and lets clicks pass through the transparent area. Elsewhere the window
//! itself is resized.
use super::*;
use tauri::{PhysicalPosition, PhysicalSize};

const SCREEN_MARGIN: f64 = 10.0;
const MAX_WIDTH: f64 = 300.0;
const MAX_HEIGHT: f64 = 56.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Anchor {
    x: i32,
    y: i32,
}

/// Where the user wants the pill, and where the window was last put. They differ
/// when a wide pill is pushed inward by a screen edge.
#[derive(Debug, Clone, Copy)]
struct Placement {
    wanted: Anchor,
    seen: Anchor,
}

impl Placement {
    /// Adopts a measured spot only if the user moved the window there.
    fn observe(&mut self, measured: Anchor) -> bool {
        let moved = (self.seen.x - measured.x).abs() > 2 || (self.seen.y - measured.y).abs() > 2;
        if moved {
            *self = Self {
                wanted: measured,
                seen: measured,
            };
        }
        moved
    }
}

static PLACEMENT: Mutex<Option<Placement>> = Mutex::new(None);

#[derive(Debug, Clone, Copy)]
struct Area {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Area {
    fn of(monitor: &tauri::Monitor) -> Self {
        let area = monitor.work_area();
        Self {
            x: area.position.x,
            y: area.position.y,
            width: area.size.width as i32,
            height: area.size.height as i32,
        }
    }

    fn contains(&self, anchor: Anchor) -> bool {
        (self.x..=self.x + self.width).contains(&anchor.x)
            && (self.y..=self.y + self.height).contains(&anchor.y)
    }

    fn default_anchor(&self, scale: f64) -> Anchor {
        Anchor {
            x: self.x + self.width / 2,
            y: self.y + self.height - (SCREEN_MARGIN * scale).round() as i32,
        }
    }
}

fn anchor_of(position: PhysicalPosition<i32>, size: PhysicalSize<u32>) -> Anchor {
    Anchor {
        x: position.x + size.width as i32 / 2,
        y: position.y + size.height as i32,
    }
}

/// Top-left corner for a window of `size`, kept fully inside `area`.
fn origin(anchor: Anchor, size: PhysicalSize<u32>, area: Area) -> PhysicalPosition<i32> {
    let fit = |wanted: i32, start: i32, span: i32, length: i32| {
        wanted.min(start + span - length).max(start)
    };
    let (width, height) = (size.width as i32, size.height as i32);
    PhysicalPosition::new(
        fit(anchor.x - width / 2, area.x, area.width, width),
        fit(anchor.y - height, area.y, area.height, height),
    )
}

fn anchor_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(config_dir(app)?.join("pill.json"))
}

/// Puts the pill where the user left it, or at the bottom centre when that
/// spot is no longer on a connected screen.
fn restore_position(app: &AppHandle, window: &WebviewWindow) -> Result<Option<Placement>, String> {
    let saved = fs::read_to_string(anchor_path(app)?)
        .ok()
        .and_then(|content| serde_json::from_str::<Anchor>(&content).ok());
    let monitors = window
        .available_monitors()
        .map_err(|error| error.to_string())?;
    let placed = saved.and_then(|anchor| {
        monitors
            .iter()
            .map(Area::of)
            .find(|area| area.contains(anchor))
            .map(|area| (anchor, area))
    });
    let (anchor, area) = match placed {
        Some(placed) => placed,
        None => {
            let primary = window
                .primary_monitor()
                .map_err(|error| error.to_string())?;
            let Some(monitor) = primary.as_ref().or(monitors.first()) else {
                return Ok(None);
            };
            let area = Area::of(monitor);
            (area.default_anchor(monitor.scale_factor()), area)
        }
    };
    let (_, size) = measure(window)?;
    let corner = origin(anchor, size, area);
    window
        .set_position(corner)
        .map_err(|error| error.to_string())?;
    Ok(Some(Placement {
        wanted: anchor,
        seen: anchor_of(corner, size),
    }))
}

/// Outer position and size. GTK is asked directly because `outer_size` stays at
/// zero there until a window manager happens to send a configure event.
#[cfg(target_os = "linux")]
fn measure(window: &WebviewWindow) -> Result<(PhysicalPosition<i32>, PhysicalSize<u32>), String> {
    use gtk::prelude::{GtkWindowExt, WidgetExt};

    let (sender, receiver) = std::sync::mpsc::channel();
    let target = window.clone();
    window
        .run_on_main_thread(move || {
            let rect = target.gtk_window().ok().map(|gtk_window| {
                let scale = gtk_window.scale_factor();
                let ((x, y), (width, height)) = (gtk_window.position(), gtk_window.size());
                (
                    PhysicalPosition::new(x * scale, y * scale),
                    PhysicalSize::new((width * scale) as u32, (height * scale) as u32),
                )
            });
            let _ = sender.send(rect);
        })
        .map_err(|error| error.to_string())?;
    receiver
        .recv_timeout(Duration::from_secs(2))
        .ok()
        .flatten()
        .ok_or_else(|| "The pill window did not respond.".to_string())
}

#[cfg(not(target_os = "linux"))]
fn measure(window: &WebviewWindow) -> Result<(PhysicalPosition<i32>, PhysicalSize<u32>), String> {
    Ok((
        window.outer_position().map_err(|error| error.to_string())?,
        window.outer_size().map_err(|error| error.to_string())?,
    ))
}

/// The current anchor. The first call shows and places the pill, which stays
/// blank until this returns. Later calls save the spot
/// after a drag, so nothing has to run while the window is being moved.
fn current_anchor(app: &AppHandle, window: &WebviewWindow) -> Result<Anchor, String> {
    let mut placement = PLACEMENT.lock().map_err(|error| error.to_string())?;
    let measured = || measure(window).map(|(position, size)| anchor_of(position, size));
    if let Some(placement) = placement.as_mut() {
        if placement.observe(measured()?) {
            write_json(anchor_path(app)?, &placement.wanted)?;
        }
        return Ok(placement.wanted);
    }
    window.show().map_err(|error| error.to_string())?;
    let first = match restore_position(app, window)? {
        Some(first) => first,
        None => {
            let anchor = measured()?;
            Placement {
                wanted: anchor,
                seen: anchor,
            }
        }
    };
    *placement = Some(first);
    Ok(first.wanted)
}

/// Sets the interactive area of the pill, centred on its bottom edge.
#[tauri::command]
pub(super) async fn set_pill_region(
    app: AppHandle,
    window: WebviewWindow,
    width: f64,
    height: f64,
) -> Result<(), String> {
    authorize_window(&window, &["pill"])?;
    if !width.is_finite() || !height.is_finite() {
        return Err("Invalid pill size.".to_string());
    }
    let width = width.clamp(1.0, MAX_WIDTH);
    let height = height.clamp(1.0, MAX_HEIGHT);
    #[cfg(target_os = "linux")]
    {
        let anchor = current_anchor(&app, &window)?;
        apply_region(&window, anchor, width, height)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let (sender, mut receiver) = async_runtime::channel(1);
        let target = window.clone();
        window
            .run_on_main_thread(move || {
                let result = current_anchor(&app, &target)
                    .and_then(|anchor| apply_region(&target, anchor, width, height));
                let _ = sender.try_send(result);
            })
            .map_err(|error| error.to_string())?;
        receiver
            .recv()
            .await
            .ok_or("The pill window did not respond.")?
    }
}

#[cfg(target_os = "linux")]
fn apply_region(
    window: &WebviewWindow,
    _anchor: Anchor,
    width: f64,
    height: f64,
) -> Result<(), String> {
    use gtk::cairo::{RectangleInt, Region};
    use gtk::prelude::{GtkWindowExt, WidgetExt};

    let target = window.clone();
    window
        .run_on_main_thread(move || {
            let Ok(gtk_window) = target.gtk_window() else {
                return;
            };
            let (full_width, full_height) = gtk_window.size();
            let region = Region::create_rectangle(&RectangleInt::new(
                (full_width - width as i32) / 2,
                full_height - height as i32,
                width as i32,
                height as i32,
            ));
            gtk_window.input_shape_combine_region(Some(&region));
        })
        .map_err(|error| error.to_string())
}

#[cfg(not(target_os = "linux"))]
fn apply_region(
    window: &WebviewWindow,
    anchor: Anchor,
    width: f64,
    height: f64,
) -> Result<(), String> {
    let monitor = window
        .current_monitor()
        .map_err(|error| error.to_string())?
        .ok_or("The pill is not on a screen.")?;
    let scale = monitor.scale_factor();
    let size = PhysicalSize::new(
        (width * scale).round() as u32,
        (height * scale).round() as u32,
    );
    let corner = origin(anchor, size, Area::of(&monitor));
    window
        .set_size(size)
        .and_then(|()| window.set_position(corner))
        .map_err(|error| error.to_string())?;
    if let Some(placement) = PLACEMENT
        .lock()
        .map_err(|error| error.to_string())?
        .as_mut()
    {
        placement.seen = anchor_of(corner, size);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Area = Area {
        x: 1920,
        y: 32,
        width: 1920,
        height: 1048,
    };

    #[test]
    fn default_spot_is_bottom_centre_of_the_work_area() {
        assert_eq!(AREA.default_anchor(1.0), Anchor { x: 2880, y: 1070 });
        assert_eq!(AREA.default_anchor(2.0), Anchor { x: 2880, y: 1060 });
    }

    #[test]
    fn changing_size_keeps_the_anchor() {
        let anchor = AREA.default_anchor(1.0);
        for size in [PhysicalSize::new(64, 24), PhysicalSize::new(316, 56)] {
            assert_eq!(anchor_of(origin(anchor, size, AREA), size), anchor);
        }
    }

    #[test]
    fn the_pill_never_leaves_the_work_area() {
        let size = PhysicalSize::new(316, 56);
        let corner = origin(Anchor { x: 1925, y: 40 }, size, AREA);
        assert_eq!((corner.x, corner.y), (1920, 32));
        let corner = origin(Anchor { x: 3838, y: 1079 }, size, AREA);
        assert_eq!((corner.x, corner.y), (3524, 1023));
    }

    #[test]
    fn being_pushed_in_by_an_edge_does_not_move_the_pill_for_good() {
        let wanted = Anchor { x: 3800, y: 1070 };
        let size = PhysicalSize::new(316, 56);
        let seen = anchor_of(origin(wanted, size, AREA), size);
        let mut placement = Placement { wanted, seen };
        assert_ne!(seen, wanted);
        assert!(!placement.observe(seen));
        assert_eq!(placement.wanted, wanted);
        let dragged = Anchor { x: 2500, y: 600 };
        assert!(placement.observe(dragged));
        assert_eq!(placement.wanted, dragged);
    }

    #[test]
    fn resizing_around_a_drag_only_saves_the_dragged_anchor() {
        let initial = Anchor { x: 3800, y: 1070 };
        let dragged = Anchor { x: 2500, y: 600 };
        let mut placement = Placement {
            wanted: initial,
            seen: initial,
        };

        for width in [300, 56, 300] {
            let size = PhysicalSize::new(width, 56);
            placement.seen = anchor_of(origin(placement.wanted, size, AREA), size);
            assert!(!placement.observe(placement.seen));
            assert_eq!(placement.wanted, initial);
        }

        assert!(placement.observe(dragged));
        let size = PhysicalSize::new(56, 20);
        assert_eq!(
            anchor_of(origin(placement.wanted, size, AREA), size),
            dragged
        );
    }

    #[test]
    fn a_spot_on_a_disconnected_screen_is_rejected() {
        assert!(!AREA.contains(Anchor { x: 500, y: 500 }));
    }
}
