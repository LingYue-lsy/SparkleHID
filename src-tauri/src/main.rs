#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod devices;
mod monitor;
mod popup;

use config::{Config, SystemTheme, Theme};
use devices::{DeviceAdapter, OnlineDevice};
use monitor::{MonitorCommand, TrayAppearance};
use popup::{Popup, Presentation};
use serde::Serialize;
use std::sync::{mpsc, Mutex};
use tauri::{
    image::Image,
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, State,
};
use tokio::sync::oneshot;

const TRAY: &str = "sparklehid";

struct AppState {
    live: Mutex<LiveState>,
    popup: Mutex<Popup>,
    monitor: mpsc::Sender<MonitorCommand>,
}

struct LiveState {
    config: Config,
    system: SystemTheme,
    devices: Vec<OnlineDevice>,
    revision: u32,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    devices: Vec<OnlineDevice>,
    theme: Theme,
    app_dark: bool,
    system_dark: bool,
    auto_start: bool,
    revision: u32,
}

impl LiveState {
    fn snapshot(&self) -> Snapshot {
        let mut devices = self.devices.clone();
        for device in &mut devices {
            device.presets = self.config.presets(&device.info.id);
        }
        Snapshot {
            devices,
            theme: self.config.settings.theme,
            app_dark: match self.config.settings.theme {
                Theme::Auto => self.system.apps_dark,
                Theme::Light => false,
                Theme::Dark => true,
            },
            system_dark: self.system.taskbar_dark,
            auto_start: self.config.settings.auto_start,
            revision: self.revision,
        }
    }

    fn emit(&mut self, app: &AppHandle) -> Snapshot {
        self.revision = self.revision.wrapping_add(1);
        let snapshot = self.snapshot();
        let _ = app.emit_to(popup::LABEL, "snapshot", &snapshot);
        snapshot
    }
}

#[derive(Serialize)]
struct Bootstrap {
    snapshot: Snapshot,
    presentation: Presentation,
}

#[tauri::command]
fn bootstrap(state: State<'_, AppState>) -> Bootstrap {
    Bootstrap {
        snapshot: state.live.lock().unwrap().snapshot(),
        presentation: state.popup.lock().unwrap().presentation,
    }
}

#[tauri::command]
fn set_theme(app: AppHandle, state: State<'_, AppState>, theme: Theme) -> Result<Snapshot, String> {
    let mut live = state.live.lock().unwrap();
    live.config
        .update(|settings| settings.theme = theme)
        .map_err(|error| error.to_string())?;
    Ok(live.emit(&app))
}

#[tauri::command]
fn set_auto_start(
    app: AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<Snapshot, String> {
    let mut live = state.live.lock().unwrap();
    live.config
        .set_auto_start(enabled)
        .map_err(|error| error.to_string())?;
    Ok(live.emit(&app))
}

#[tauri::command]
fn save_preset(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    index: usize,
    dpi: u16,
) -> Result<Snapshot, String> {
    let mut live = state.live.lock().unwrap();
    let valid = live.devices.iter().any(|device| {
        device.info.id == id
            && device
                .info
                .dpi_range
                .is_some_and(|range| range.contains(dpi))
    });
    if index >= config::DEFAULT_PRESETS.len() || !valid {
        return Err("无效的 DPI 档位".into());
    }
    let mut presets = live.config.presets(&id);
    presets[index] = dpi;
    live.config
        .update(|settings| {
            settings.presets.insert(id, presets);
        })
        .map_err(|error| error.to_string())?;
    Ok(live.emit(&app))
}

#[tauri::command]
async fn set_dpi(state: State<'_, AppState>, id: String, dpi: u16) -> Result<Snapshot, String> {
    let (reply, result) = oneshot::channel();
    state
        .monitor
        .send(MonitorCommand::SetDpi { id, dpi, reply })
        .map_err(|error| error.to_string())?;
    result.await.map_err(|error| error.to_string())??;
    Ok(state.live.lock().unwrap().snapshot())
}

#[tauri::command]
fn quit(app: AppHandle) {
    app.exit(0);
}

fn tray_icon(appearance: TrayAppearance) -> tauri::Result<Image<'static>> {
    let bytes: &'static [u8] = match appearance {
        TrayAppearance::Light => include_bytes!("../icons/tray-light.png"),
        TrayAppearance::Dark => include_bytes!("../icons/tray-dark.png"),
        TrayAppearance::Low => include_bytes!("../icons/tray-low.png"),
    };
    Image::from_bytes(bytes)
}

fn main() {
    std::env::set_var("WEBVIEW2_DEFAULT_BACKGROUND_COLOR", "00000000");
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|_, _, _| {}))
        .plugin(tauri_plugin_notification::init())
        .invoke_handler(tauri::generate_handler![
            bootstrap,
            popup::resize_popup,
            popup::show_popup,
            popup::dismiss_popup,
            popup::hide_popup,
            popup::refresh_from_menu,
            set_theme,
            set_auto_start,
            save_preset,
            set_dpi,
            quit,
        ])
        .setup(|app| {
            #[cfg(debug_assertions)]
            let mock = std::env::args().any(|arg| arg == "--mock");
            #[cfg(not(debug_assertions))]
            let mock = false;
            let directory = app.path().app_config_dir()?;
            let config = Config::load(directory, mock);
            let system = SystemTheme::read();
            let appearance = TrayAppearance::for_state(system.taskbar_dark, false);
            let (commands, receiver) = mpsc::channel();
            app.manage(AppState {
                live: Mutex::new(LiveState {
                    config,
                    system,
                    devices: Vec::new(),
                    revision: 0,
                }),
                popup: Mutex::new(Popup::default()),
                monitor: commands,
            });

            TrayIconBuilder::with_id(TRAY)
                .icon(tray_icon(appearance)?)
                .tooltip("SparkleHID")
                .show_menu_on_left_click(false)
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button,
                        button_state: MouseButtonState::Up,
                        rect,
                        position,
                        ..
                    } = event
                    {
                        let kind = match button {
                            MouseButton::Left => popup::Kind::Card,
                            MouseButton::Right => popup::Kind::Menu,
                            _ => return,
                        };
                        popup::toggle(tray.app_handle(), kind, rect, position);
                    }
                })
                .build(app)?;

            let adapter: Box<dyn DeviceAdapter> = {
                #[cfg(debug_assertions)]
                if mock {
                    Box::new(devices::mock::MockAdapter::new())
                } else {
                    Box::new(devices::logitech_hidpp::Logitech::default())
                }
                #[cfg(not(debug_assertions))]
                Box::new(devices::logitech_hidpp::Logitech::default())
            };
            monitor::start(app.handle().clone(), receiver, adapter, appearance)?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("启动 SparkleHID");
}
