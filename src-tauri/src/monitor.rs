use crate::{
    config::{SystemTheme, DEFAULT_PRESETS},
    devices::{Battery, DeviceAdapter, OnlineDevice},
    tray_icon, AppState, TRAY,
};
use std::{
    io,
    sync::mpsc::{Receiver, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::oneshot;

const LINK_INTERVAL: Duration = Duration::from_millis(450);
const POLL_INTERVAL: Duration = Duration::from_secs(3);
const LOW_BATTERY: u8 = 10;
const RESET_BATTERY: u8 = 15;

pub enum MonitorCommand {
    Refresh,
    SetDpi {
        id: String,
        dpi: u16,
        reply: oneshot::Sender<Result<u16, String>>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TrayAppearance {
    Light,
    Dark,
    Low,
}

impl TrayAppearance {
    pub fn for_state(dark: bool, low: bool) -> Self {
        if low {
            Self::Low
        } else if dark {
            Self::Dark
        } else {
            Self::Light
        }
    }
}

pub fn start(
    app: AppHandle,
    commands: Receiver<MonitorCommand>,
    mut adapter: Box<dyn DeviceAdapter>,
    mut appearance: TrayAppearance,
) -> io::Result<()> {
    thread::Builder::new()
        .name("hidpp-monitor".into())
        .spawn(move || {
            let mut next_poll = Instant::now();
            let mut next_theme = next_poll;
            loop {
                let now = Instant::now();
                let timeout = next_poll.saturating_duration_since(now).min(LINK_INTERVAL);
                let refresh = match commands.recv_timeout(timeout) {
                    Ok(MonitorCommand::Refresh) => true,
                    Ok(MonitorCommand::SetDpi { id, dpi, reply }) => {
                        let result = adapter.set_dpi(&id, dpi).map_err(|error| error.to_string());
                        if let Ok(dpi) = result {
                            let state = app.state::<AppState>();
                            let mut live = state.live.lock().unwrap();
                            if let Some(device) =
                                live.devices.iter_mut().find(|item| item.info.id == id)
                            {
                                device.dpi = Some(dpi);
                                live.emit(&app);
                            }
                        }
                        let failed = result.is_err();
                        let _ = reply.send(result);
                        failed
                    }
                    Err(RecvTimeoutError::Timeout) => false,
                    Err(RecvTimeoutError::Disconnected) => return,
                };
                let link_changed = adapter.link_changed();
                let readings = if refresh || link_changed || Instant::now() >= next_poll {
                    let values = poll(adapter.as_mut());
                    next_poll = Instant::now() + POLL_INTERVAL;
                    Some(values)
                } else {
                    None
                };
                let system = if Instant::now() >= next_theme {
                    next_theme = Instant::now() + Duration::from_secs(1);
                    Some(SystemTheme::read())
                } else {
                    None
                };
                if readings.is_some() || system.is_some() {
                    publish(&app, readings, system, &mut appearance);
                }
            }
        })?;
    Ok(())
}

fn poll(adapter: &mut dyn DeviceAdapter) -> Vec<OnlineDevice> {
    adapter
        .list()
        .into_iter()
        .filter_map(|info| {
            let battery = adapter.battery(&info.id).ok()?;
            let dpi = info.dpi_range.and_then(|_| adapter.get_dpi(&info.id).ok());
            Some(OnlineDevice {
                info,
                battery,
                dpi,
                presets: DEFAULT_PRESETS,
            })
        })
        .collect()
}

fn notification_state(battery: Battery, previous: bool) -> (bool, bool) {
    if battery.charging || battery.percent > RESET_BATTERY {
        (false, false)
    } else if battery.percent <= LOW_BATTERY {
        (true, !previous)
    } else {
        (previous, false)
    }
}

fn publish(
    app: &AppHandle,
    readings: Option<Vec<OnlineDevice>>,
    system: Option<SystemTheme>,
    appearance: &mut TrayAppearance,
) {
    let state = app.state::<AppState>();
    let mut live = state.live.lock().unwrap();
    let mut changed = false;
    if let Some(system) = system {
        changed |= live.system != system;
        live.system = system;
    }

    let mut notifications = Vec::new();
    if let Some(readings) = readings {
        let mut notified_ids = live.config.settings.low_notified.clone();
        for device in &readings {
            let id = &device.info.id;
            let (notified, send) = notification_state(device.battery, notified_ids.contains(id));
            if notified {
                notified_ids.insert(id.clone());
            } else {
                notified_ids.remove(id);
            }
            if send {
                let action = if device.info.can_charge {
                    "请及时充电"
                } else {
                    "请及时更换电池"
                };
                notifications.push(format!(
                    "{} 电量仅剩 {}%，{action}。",
                    device.info.name, device.battery.percent
                ));
            }
        }
        if notified_ids != live.config.settings.low_notified
            && live
                .config
                .update(|settings| settings.low_notified = notified_ids.clone())
                .is_err()
        {
            live.config.settings.low_notified = notified_ids;
        }
        changed |= live.devices != readings;
        live.devices = readings;
    }

    let any_low = live
        .devices
        .iter()
        .any(|device| device.battery.percent <= LOW_BATTERY);
    let next_icon = TrayAppearance::for_state(live.system.taskbar_dark, any_low);
    if changed {
        live.emit(app);
    }
    drop(live);

    if *appearance != next_icon {
        if let (Some(tray), Ok(icon)) = (app.tray_by_id(TRAY), tray_icon(next_icon)) {
            if tray.set_icon(Some(icon)).is_ok() {
                *appearance = next_icon;
            }
        }
    }
    for message in notifications {
        let _ = app
            .notification()
            .builder()
            .title("SparkleHID")
            .body(message)
            .show();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_battery_is_a_single_alert_until_recovery_or_charging() {
        let discharge = |percent, previous| {
            notification_state(
                Battery {
                    percent,
                    charging: false,
                },
                previous,
            )
        };
        assert_eq!(discharge(10, false), (true, true));
        assert_eq!(discharge(5, true), (true, false));
        assert_eq!(discharge(15, true), (true, false));
        assert_eq!(discharge(16, true), (false, false));
        assert_eq!(
            notification_state(
                Battery {
                    percent: 3,
                    charging: true
                },
                true
            ),
            (false, false)
        );
    }
}
