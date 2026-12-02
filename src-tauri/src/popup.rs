use crate::{monitor::MonitorCommand, AppState};
use serde::Serialize;
use std::{io, ptr::null_mut, time::Duration};
use tauri::{
    window::Color, AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, Position, Rect,
    State, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST},
    System::Threading::{AttachThreadInput, GetCurrentThreadId},
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{
            BringWindowToTop, GetForegroundWindow, GetWindowLongW, GetWindowThreadProcessId,
            SetForegroundWindow, SetWindowLongW, SetWindowPos, GWL_STYLE, STYLESTRUCT,
            SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WM_NCACTIVATE,
            WM_NCCALCSIZE, WM_NCDESTROY, WM_NCPAINT, WM_STYLECHANGING, WS_CAPTION, WS_MAXIMIZEBOX,
            WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
        },
    },
};

pub const LABEL: &str = "popup";
const NATIVE_FRAME: u32 =
    WS_CAPTION | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX;
const TRAY_GAP: u32 = 8;
const PAD_X: u32 = 28;
const PAD_TOP: u32 = 28;
const PAD_BOTTOM: u32 = 16;

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Card,
    Menu,
}

#[derive(Clone, Copy, Default, Serialize)]
pub struct Presentation {
    pub token: u32,
    kind: Option<Kind>,
    refresh: bool,
}

#[derive(Default)]
pub struct Popup {
    pub presentation: Presentation,
    anchor: TrayAnchor,
    creating: bool,
    positioned: Option<Placement>,
    prepared_token: Option<u32>,
    shown_token: Option<u32>,
}

pub fn toggle(app: &AppHandle, kind: Kind, rect: Rect, click: PhysicalPosition<f64>) {
    let state = app.state::<AppState>();
    let requested = {
        let mut popup = state.popup.lock().unwrap();
        popup.anchor = TrayAnchor { rect, click };
        (popup.presentation.kind != Some(kind)).then_some(kind)
    };
    request(app, requested, false, None);
}

fn request(app: &AppHandle, kind: Option<Kind>, refresh: bool, expected: Option<u32>) {
    let state = app.state::<AppState>();
    let window = app.get_webview_window(LABEL);
    let mut popup = state.popup.lock().unwrap();
    if expected
        .is_some_and(|token| popup.presentation.token != token || popup.presentation.kind.is_none())
    {
        return;
    }
    popup.presentation = Presentation {
        token: popup.presentation.token.wrapping_add(1),
        kind,
        refresh,
    };
    let presentation = popup.presentation;
    let create = window.is_none() && kind.is_some() && !popup.creating;
    popup.creating |= create;
    drop(popup);

    if kind == Some(Kind::Card) {
        let _ = state.monitor.send(MonitorCommand::Refresh);
    }
    if window.is_some() {
        let _ = app.emit_to(LABEL, "present", presentation);
    } else if create {
        let app = app.clone();
        std::thread::spawn(move || {
            let result = create_window(&app);
            let state = app.state::<AppState>();
            let mut popup = state.popup.lock().unwrap();
            popup.creating = false;
            if let Err(error) = result {
                popup.presentation.kind = None;
                eprintln!("SparkleHID: {error}");
            }
        });
    }
}

fn create_window(app: &AppHandle) -> tauri::Result<()> {
    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("index.html".into()))
        .title("")
        .inner_size(304.0, 100.0)
        .decorations(false)
        .transparent(true)
        .background_color(Color(0, 0, 0, 0))
        .shadow(false)
        .resizable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .focused(false)
        .visible(false)
        .build()?;
    let popup_window = window.clone();
    window.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            request(popup_window.app_handle(), None, false, None);
        } else if let WindowEvent::Focused(false) = event {
            let window = popup_window.clone();
            let token = {
                let state = window.state::<AppState>();
                let popup = state.popup.lock().unwrap();
                popup
                    .shown_token
                    .filter(|&token| token == popup.presentation.token)
            };
            let Some(token) = token else { return };
            // A click on the tray also changes focus. Let its button-up event settle first.
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(85)).await;
                let focused_window = window.clone();
                let _ = window.run_on_main_thread(move || {
                    let is_foreground = focused_window
                        .hwnd()
                        .map(|hwnd| unsafe { GetForegroundWindow() == hwnd.0 })
                        .unwrap_or(false);
                    if !is_foreground {
                        request(focused_window.app_handle(), None, false, Some(token));
                    }
                });
            });
        }
    });
    let frameless_window = window.clone();
    let _ = window.run_on_main_thread(move || {
        if let Ok(hwnd) = frameless_window.hwnd() {
            if let Err(error) = install_frameless(hwnd.0) {
                eprintln!("SparkleHID frameless: {error}");
            }
        }
    });
    Ok(())
}

#[tauri::command]
pub fn dismiss_popup(app: AppHandle, token: u32) {
    request(&app, None, false, Some(token));
}

#[tauri::command]
pub fn refresh_from_menu(app: AppHandle) {
    request(&app, Some(Kind::Card), true, None);
}

#[tauri::command]
pub fn hide_popup(window: WebviewWindow, state: State<'_, AppState>, token: u32) {
    let active = state.popup.lock().unwrap().presentation;
    if active.token == token && active.kind.is_none() {
        let _ = window.hide();
    }
}

#[tauri::command]
pub fn show_popup(
    window: WebviewWindow,
    state: State<'_, AppState>,
    token: u32,
) -> Result<bool, String> {
    let prepared = {
        let popup = state.popup.lock().unwrap();
        popup.presentation.token == token && popup.prepared_token == Some(token)
    };
    if !prepared {
        return Ok(false);
    }
    if !window.is_visible().map_err(|error| error.to_string())? {
        window.show().map_err(|error| error.to_string())?;
    }
    let hwnd = window.hwnd().map_err(|error| error.to_string())?.0;
    activate_foreground(hwnd);
    let _ = window.set_focus();
    state.popup.lock().unwrap().shown_token = Some(token);
    Ok(true)
}

fn activate_foreground(hwnd: HWND) {
    unsafe {
        if SetForegroundWindow(hwnd) != 0 {
            return;
        }
        let fg = GetForegroundWindow();
        if !fg.is_null() && fg != hwnd {
            let fg_tid = GetWindowThreadProcessId(fg, null_mut());
            let cur_tid = GetCurrentThreadId();
            if fg_tid != 0 && fg_tid != cur_tid {
                AttachThreadInput(fg_tid, cur_tid, 1);
                SetForegroundWindow(hwnd);
                BringWindowToTop(hwnd);
                AttachThreadInput(fg_tid, cur_tid, 0);
            }
        }
    }
}

#[tauri::command]
pub fn resize_popup(
    window: WebviewWindow,
    state: State<'_, AppState>,
    token: u32,
    width: u32,
    height: u32,
) -> Result<Option<Layout>, String> {
    if width == 0 || height == 0 {
        return Ok(None);
    }
    let (anchor, previous, preparing) = {
        let popup = state.popup.lock().unwrap();
        if popup.presentation.token != token || popup.presentation.kind.is_none() {
            return Ok(None);
        }
        (
            popup.anchor,
            popup.positioned,
            popup.prepared_token != Some(token),
        )
    };
    let placement = Placement::at_tray(anchor, width, height).map_err(|error| error.to_string())?;
    if preparing && previous != Some(placement) && window.is_visible().unwrap_or(false) {
        window.hide().map_err(|error| error.to_string())?;
    }
    placement
        .apply(&window)
        .map_err(|error| error.to_string())?;
    let mut popup = state.popup.lock().unwrap();
    popup.positioned = Some(placement);
    popup.prepared_token = Some(token);
    Ok(Some(placement.layout))
}

fn install_frameless(hwnd: HWND) -> io::Result<()> {
    // Tao reapplies caption styles on show/hide. Strip them and suppress non-client painting.
    unsafe {
        if SetWindowSubclass(hwnd, Some(frameless), 1, 0) == 0 {
            return Err(io::Error::last_os_error());
        }
        let style = (GetWindowLongW(hwnd, GWL_STYLE) as u32 & !NATIVE_FRAME) | WS_POPUP;
        SetWindowLongW(hwnd, GWL_STYLE, style as i32);
        SetWindowPos(
            hwnd,
            null_mut(),
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
        );
    }
    Ok(())
}

unsafe extern "system" fn frameless(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    _data: usize,
) -> LRESULT {
    match message {
        WM_STYLECHANGING if wparam as i32 == GWL_STYLE => {
            let style = &mut (*(lparam as *mut STYLESTRUCT)).styleNew;
            *style = (*style & !NATIVE_FRAME) | WS_POPUP;
        }
        WM_NCCALCSIZE => return 0,
        WM_NCPAINT => return 0,
        WM_NCACTIVATE => return 1,
        WM_NCDESTROY => {
            RemoveWindowSubclass(hwnd, Some(frameless), id);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, message, wparam, lparam)
}

#[derive(Clone, Copy, Default)]
struct TrayAnchor {
    rect: Rect,
    click: PhysicalPosition<f64>,
}

impl TrayAnchor {
    fn monitor_point(self) -> POINT {
        let point = match self.rect.position {
            Position::Physical(position) => position,
            // The click identifies the monitor before we know how to scale a logical rect.
            Position::Logical(_) => self.click.cast(),
        };
        POINT {
            x: point.x,
            y: point.y,
        }
    }

    fn physical_rect(self, scale: f64) -> RECT {
        let origin = self.rect.position.to_physical::<i32>(scale);
        let size = self.rect.size.to_physical::<i32>(scale);
        RECT {
            left: origin.x,
            top: origin.y,
            right: origin.x + size.width.max(1),
            bottom: origin.y + size.height.max(1),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Edge {
    Bottom,
    Top,
    Left,
    Right,
}

impl Edge {
    fn at_icon(icon: RECT, work: RECT, full: RECT, center_x: i32, center_y: i32) -> Self {
        let edges = [
            (
                Self::Bottom,
                full.bottom > work.bottom,
                icon.bottom > work.bottom,
                full.bottom - center_y,
            ),
            (
                Self::Top,
                full.top < work.top,
                icon.top < work.top,
                center_y - full.top,
            ),
            (
                Self::Left,
                full.left < work.left,
                icon.left < work.left,
                center_x - full.left,
            ),
            (
                Self::Right,
                full.right > work.right,
                icon.right > work.right,
                full.right - center_x,
            ),
        ];
        // Icons from the overflow flyout can lie inside the work area. Prefer a reserved edge.
        edges
            .into_iter()
            .min_by_key(|&(_, reserved, overlaps, distance)| (!reserved, !overlaps, distance.abs()))
            .unwrap()
            .0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Layout {
    edge: Edge,
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
    max_height: u32,
}

#[derive(Clone, Copy, PartialEq)]
struct Placement {
    position: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    layout: Layout,
}

impl Placement {
    fn at_tray(anchor: TrayAnchor, width: u32, height: u32) -> io::Result<Self> {
        let monitor = unsafe { MonitorFromPoint(anchor.monitor_point(), MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut dpi = 96;
        let mut y_dpi = 96;
        unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut y_dpi) };
        let scale = f64::from(dpi.max(96)) / 96.0;
        Ok(Self::on_monitor(
            anchor.physical_rect(scale),
            info.rcWork,
            info.rcMonitor,
            scale,
            width,
            height,
        ))
    }

    fn on_monitor(icon: RECT, work: RECT, full: RECT, scale: f64, width: u32, height: u32) -> Self {
        let px = |dip: u32| (f64::from(dip) * scale).ceil() as i32;
        let dip = |pixels: i32| f64::from(pixels) / scale;
        let gap = px(TRAY_GAP);
        let max_height = dip((work.bottom - work.top - 2 * gap).max(1))
            .floor()
            .max(1.0) as u32;
        let surface_width = px(width);
        let surface_height = px(height.min(max_height));
        let center_x = icon.left + (icon.right - icon.left) / 2;
        let center_y = icon.top + (icon.bottom - icon.top) / 2;
        let edge = Edge::at_icon(icon, work, full, center_x, center_y);

        let (surface_x, surface_y) = match edge {
            Edge::Bottom => (
                center_x - surface_width / 2,
                work.bottom - surface_height - gap,
            ),
            Edge::Top => (center_x - surface_width / 2, work.top + gap),
            Edge::Left => (work.left + gap, center_y - surface_height / 2),
            Edge::Right => (
                work.right - surface_width - gap,
                center_y - surface_height / 2,
            ),
        };
        let surface_x = fit_axis(surface_x, work.left, work.right, surface_width, gap);
        let surface_y = fit_axis(surface_y, work.top, work.bottom, surface_height, gap);
        let envelope_width = surface_width + 2 * px(PAD_X);
        let envelope_height = surface_height + px(PAD_TOP) + px(PAD_BOTTOM);
        let x = fit_axis(
            surface_x - px(PAD_X),
            full.left,
            full.right,
            envelope_width,
            0,
        );
        let y = fit_axis(
            surface_y - px(PAD_TOP),
            full.top,
            full.bottom,
            envelope_height,
            0,
        );

        Self {
            position: PhysicalPosition::new(x, y),
            size: PhysicalSize::new(envelope_width as u32, envelope_height as u32),
            layout: Layout {
                edge,
                left: dip(surface_x - x),
                top: dip(surface_y - y),
                right: dip(x + envelope_width - surface_x - surface_width),
                bottom: dip(y + envelope_height - surface_y - surface_height),
                max_height,
            },
        }
    }

    fn apply(self, window: &WebviewWindow) -> tauri::Result<()> {
        // Move onto the target monitor first so Tao and WebView2 adopt its scale.
        if window.outer_position()? != self.position {
            window.set_position(self.position)?;
        }
        if window.inner_size()? != self.size {
            window.set_size(self.size)?;
        }
        // A monitor scale change can give Tao a different suggested position.
        if window.outer_position()? != self.position {
            window.set_position(self.position)?;
        }
        Ok(())
    }
}

fn fit_axis(target: i32, start: i32, end: i32, extent: i32, gap: i32) -> i32 {
    let slack = (end - start - extent).max(0);
    let gap = gap.min(slack / 2);
    target.clamp(start + gap, start + slack - gap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri::{LogicalPosition, LogicalSize};

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    fn surface(placement: Placement, scale: f64) -> (i32, i32, i32, i32) {
        let px = |dip: f64| (dip * scale).round() as i32;
        let Layout {
            left,
            top,
            right,
            bottom,
            ..
        } = placement.layout;
        let PhysicalPosition { x, y } = placement.position;
        (
            x + px(left),
            y + px(top),
            x + placement.size.width as i32 - px(right),
            y + placement.size.height as i32 - px(bottom),
        )
    }

    #[test]
    fn centers_the_bottom_menu_over_the_clicks_icon() {
        let first_icon = rect(540, 1044, 564, 1068);
        let moved_icon = rect(680, 1044, 704, 1068);
        let work = rect(0, 0, 1920, 1032);
        let full = rect(0, 0, 1920, 1080);

        let first = Placement::on_monitor(first_icon, work, full, 1.0, 190, 165);
        let moved = Placement::on_monitor(moved_icon, work, full, 1.0, 190, 165);
        assert_eq!(first.layout.edge, Edge::Bottom);
        assert_eq!(first.size, PhysicalSize::new(246, 209));
        assert_eq!(surface(first, 1.0), (457, 859, 647, 1024));
        assert_eq!(surface(moved, 1.0), (597, 859, 787, 1024));
    }

    #[test]
    fn aligns_with_top_and_side_taskbars() {
        let full = rect(0, 0, 1600, 900);
        for (edge, icon, work, expected) in [
            (
                Edge::Top,
                rect(480, 8, 504, 32),
                rect(0, 40, 1600, 900),
                (340, 48, 644, 288),
            ),
            (
                Edge::Left,
                rect(8, 480, 32, 504),
                rect(40, 0, 1600, 900),
                (48, 372, 352, 612),
            ),
            (
                Edge::Right,
                rect(1568, 480, 1592, 504),
                rect(0, 0, 1560, 900),
                (1248, 372, 1552, 612),
            ),
        ] {
            let placement = Placement::on_monitor(icon, work, full, 1.0, 304, 240);
            assert_eq!(placement.layout.edge, edge);
            assert_eq!(surface(placement, 1.0), expected);
        }
    }

    #[test]
    fn clamps_the_envelope_at_a_scaled_monitors_edge_without_cropping_the_card() {
        let work = rect(-1920, 0, 0, 1010);
        let full = rect(-1920, 0, 0, 1080);
        let icon = rect(-36, 1028, -6, 1058);
        for scale in [1.25, 1.5] {
            let placement = Placement::on_monitor(icon, work, full, scale, 304, 223);
            let (left, top, right, bottom) = surface(placement, scale);
            assert_eq!(
                placement.position.x + placement.size.width as i32,
                full.right
            );
            assert_eq!(right, -(8.0 * scale) as i32);
            assert_eq!(right - left, (304.0 * scale) as i32);
            assert_eq!(bottom, work.bottom - (8.0 * scale) as i32);
            assert_eq!(bottom - top, (223.0 * scale).ceil() as i32);
            assert_eq!(placement.layout.bottom, 16.0);
        }
    }

    #[test]
    fn converts_logical_tray_rects_at_the_target_scale() {
        let anchor = TrayAnchor {
            rect: Rect {
                position: LogicalPosition::new(-280.0, 680.0).into(),
                size: LogicalSize::new(20.0, 20.0).into(),
            },
            click: PhysicalPosition::new(-406.0, 1025.0),
        };
        let point = anchor.monitor_point();
        assert_eq!((point.x, point.y), (-406, 1025));
        let icon = anchor.physical_rect(1.5);
        assert_eq!(
            (icon.left, icon.top, icon.right, icon.bottom),
            (-420, 1020, -390, 1050)
        );

        let physical = TrayAnchor {
            rect: Rect {
                position: PhysicalPosition::new(-420, 1020).into(),
                size: PhysicalSize::new(30, 30).into(),
            },
            ..anchor
        };
        let icon = physical.physical_rect(1.5);
        assert_eq!(
            (icon.left, icon.top, icon.right, icon.bottom),
            (-420, 1020, -390, 1050)
        );
    }

    #[test]
    fn limits_tall_lists_to_the_available_work_area() {
        let full = rect(0, 0, 1600, 900);
        let work = rect(0, 0, 1600, 840);
        let placement = Placement::on_monitor(rect(480, 850, 504, 874), work, full, 1.5, 304, 1000);
        assert_eq!(placement.layout.max_height, 544);
        let (_, top, _, bottom) = surface(placement, 1.5);
        assert_eq!((top, bottom), (12, 828));
    }
}
