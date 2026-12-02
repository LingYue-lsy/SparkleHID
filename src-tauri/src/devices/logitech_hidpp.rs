use super::{
    hid::{self, Channel, LONG_REPORT, REPORT_LEN},
    Battery, DeviceAdapter, DeviceError, DeviceInfo, DpiRange, Kind, Result,
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    time::{Duration, Instant},
};

const SLOT: u8 = 0x01;
const WPID: u16 = 0x4074;
const DEVICE_INFO: u16 = 0x0003;
const DEVICE_NAME: u16 = 0x0005;
const WIRELESS_STATUS: u16 = 0x1d4b;
const ADJUSTABLE_DPI: u16 = 0x2201;
const UNIFIED_BATTERY: u16 = 0x1004;
const BATTERY_STATUS: u16 = 0x1000;
const BATTERY_VOLTAGE: u16 = 0x1001;
const BATTERY_FEATURES: [(u16, u8); 3] = [
    (UNIFIED_BATTERY, 1),
    (BATTERY_STATUS, 0),
    (BATTERY_VOLTAGE, 0),
];
const G304_DPI: DpiRange = DpiRange {
    min: 200,
    max: 12000,
    step: 50,
};
const IO_TIMEOUT: Duration = Duration::from_millis(500);
type Report = [u8; REPORT_LEN];
type Parameters = [u8; REPORT_LEN - 4];

#[derive(Default)]
pub struct Logitech {
    receivers: BTreeMap<String, Receiver>,
    rejected: HashSet<String>,
}

impl DeviceAdapter for Logitech {
    fn list(&mut self) -> Vec<DeviceInfo> {
        if let Ok(paths) = hid::receiver_interfaces() {
            self.receivers
                .retain(|path, receiver| !receiver.lost && paths.contains(path));
            self.rejected.retain(|path| paths.contains(path));
            for path in paths {
                if self.receivers.contains_key(&path) || self.rejected.contains(&path) {
                    continue;
                }
                match Channel::open(&path) {
                    Ok(Some(channel)) => {
                        self.receivers.insert(path, Receiver::new(channel));
                    }
                    Ok(None) => {
                        self.rejected.insert(path);
                    }
                    Err(_) => {}
                }
            }
        }
        self.receivers
            .iter_mut()
            .filter_map(|(path, receiver)| {
                if receiver.info.is_none() && !receiver.lost {
                    receiver.info = receiver.identify(path).ok();
                }
                receiver.info.clone()
            })
            .collect()
    }

    fn battery(&mut self, id: &str) -> Result<Battery> {
        let receiver = self.receiver(id)?;
        let result = receiver.battery();
        if result.is_err() {
            receiver.info = None;
            receiver.features.clear();
        }
        result
    }

    fn get_dpi(&mut self, id: &str) -> Result<u16> {
        self.receiver(id)?.get_dpi()
    }

    fn set_dpi(&mut self, id: &str, dpi: u16) -> Result<u16> {
        if !G304_DPI.contains(dpi) {
            return Err(DeviceError::InvalidDpi);
        }
        let receiver = self.receiver(id)?;
        let [high, low] = dpi.to_be_bytes();
        receiver.feature_request(ADJUSTABLE_DPI, 3, &[0, high, low])?;
        receiver.get_dpi()
    }

    fn link_changed(&mut self) -> bool {
        let mut changed = false;
        for receiver in self.receivers.values_mut() {
            changed |= receiver.drain_events();
        }
        changed
    }
}

impl Logitech {
    fn receiver(&mut self, id: &str) -> Result<&mut Receiver> {
        self.receivers
            .values_mut()
            .find(|receiver| {
                !receiver.lost && receiver.info.as_ref().is_some_and(|info| info.id == id)
            })
            .ok_or(DeviceError::Offline)
    }
}

struct Receiver {
    channel: Channel,
    info: Option<DeviceInfo>,
    features: HashMap<u16, u8>,
    software_id: u8,
    wireless_index: Option<u8>,
    link_event: bool,
    lost: bool,
}

impl Receiver {
    fn new(channel: Channel) -> Self {
        Self {
            channel,
            info: None,
            features: HashMap::new(),
            software_id: 0x0a,
            wireless_index: None,
            link_event: false,
            lost: false,
        }
    }

    fn identify(&mut self, path: &str) -> Result<DeviceInfo> {
        let info = self.feature_request(DEVICE_INFO, 0, &[])?;
        let transport = info[6];
        let offset = 7 + 2 * (transport & 0x03).count_ones() as usize;
        if transport & 0x04 == 0 || u16::from_be_bytes([info[offset], info[offset + 1]]) != WPID {
            return Err(DeviceError::Unsupported);
        }
        let unit = u32::from_be_bytes([info[1], info[2], info[3], info[4]]);
        let id = if unit == 0 {
            path.to_ascii_lowercase()
        } else {
            format!("logitech-{WPID:04x}-{unit:08x}")
        };
        let reported_name = self.device_name().unwrap_or_default();
        let name = if reported_name.to_ascii_uppercase().contains("G305") {
            "Logitech G305"
        } else {
            "Logitech G304"
        };
        self.wireless_index = self.feature(WIRELESS_STATUS).ok();
        let dpi_range = self.feature(ADJUSTABLE_DPI).ok().map(|_| G304_DPI);
        Ok(DeviceInfo {
            id,
            name: name.into(),
            kind: Kind::Mouse,
            can_charge: false,
            dpi_range,
        })
    }

    fn device_name(&mut self) -> Result<String> {
        let length = self.feature_request(DEVICE_NAME, 0, &[])?[0] as usize;
        let mut name = Vec::with_capacity(length);
        while name.len() < length {
            let fragment = self.feature_request(DEVICE_NAME, 1, &[name.len() as u8])?;
            let count = (length - name.len()).min(fragment.len());
            name.extend_from_slice(&fragment[..count]);
        }
        Ok(String::from_utf8_lossy(&name)
            .trim_end_matches('\0')
            .to_owned())
    }

    fn battery(&mut self) -> Result<Battery> {
        let mut last_error = DeviceError::Unsupported;
        for (feature, function) in BATTERY_FEATURES {
            match self.feature_request(feature, function, &[]) {
                Ok(parameters) => {
                    if let Some(mut battery) = decode_battery(feature, parameters) {
                        battery.charging = false; // G304/G305 uses one replaceable AA cell.
                        return Ok(battery);
                    }
                }
                Err(error @ DeviceError::Transport(_)) => return Err(error),
                Err(error) => last_error = error,
            }
        }
        Err(last_error)
    }

    fn get_dpi(&mut self) -> Result<u16> {
        let data = self.feature_request(ADJUSTABLE_DPI, 2, &[0])?;
        let dpi = u16::from_be_bytes([data[1], data[2]]);
        let dpi = if dpi == 0 {
            u16::from_be_bytes([data[3], data[4]])
        } else {
            dpi
        };
        (data[0] == 0 && dpi != 0)
            .then_some(dpi)
            .ok_or(DeviceError::Unsupported)
    }

    fn feature(&mut self, feature: u16) -> Result<u8> {
        let index = match self.features.get(&feature) {
            Some(&index) => index,
            None => {
                let index = self.request(0, 0, &feature.to_be_bytes())?[0];
                self.features.insert(feature, index);
                index
            }
        };
        (index != 0)
            .then_some(index)
            .ok_or(DeviceError::Unsupported)
    }

    fn feature_request(
        &mut self,
        feature: u16,
        function: u8,
        arguments: &[u8],
    ) -> Result<Parameters> {
        let index = self.feature(feature)?;
        self.request(index, function, arguments)
    }

    fn request(&mut self, index: u8, function: u8, arguments: &[u8]) -> Result<Parameters> {
        self.software_id = if self.software_id == 15 {
            8
        } else {
            self.software_id + 1
        };
        let address = (function << 4) | self.software_id;
        let mut report = [0; REPORT_LEN];
        report[..4].copy_from_slice(&[LONG_REPORT, SLOT, index, address]);
        report[4..4 + arguments.len()].copy_from_slice(arguments);
        let deadline = Instant::now() + IO_TIMEOUT;
        match self.channel.write(&report, IO_TIMEOUT) {
            Ok(true) => {}
            Ok(false) => return Err(DeviceError::Offline),
            Err(error) => {
                self.lost = true;
                return Err(DeviceError::Transport(error));
            }
        }

        while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            let Some(reply) = self.read(remaining)? else {
                break;
            };
            if let Some(result) = reply_for(reply, index, address) {
                return result;
            }
            self.observe_event(&reply);
        }
        Err(DeviceError::Offline)
    }

    fn read(&mut self, timeout: Duration) -> Result<Option<Report>> {
        self.channel.read(timeout).map_err(|error| {
            self.lost = true;
            DeviceError::Transport(error)
        })
    }

    fn observe_event(&mut self, report: &Report) {
        if report[1] != SLOT {
            return;
        }
        // Receiver connection reports can be short; feature calls and replies are long.
        let receiver_link = report[0] == 0x10 && matches!(report[2], 0x40 | 0x41);
        let wireless_status = matches!(report[0], 0x10 | LONG_REPORT)
            && Some(report[2]) == self.wireless_index
            && report[3] == 0;
        self.link_event |= receiver_link || wireless_status;
    }

    fn drain_events(&mut self) -> bool {
        if !self.lost {
            for _ in 0..8 {
                let Ok(Some(report)) = self.read(Duration::ZERO) else {
                    break;
                };
                self.observe_event(&report);
            }
        }
        std::mem::take(&mut self.link_event) || self.lost
    }
}

fn reply_for(report: Report, index: u8, address: u8) -> Option<Result<Parameters>> {
    if report[1] != SLOT {
        return None;
    }
    if report[0] == LONG_REPORT && report[2..4] == [index, address] {
        let mut parameters = [0; REPORT_LEN - 4];
        parameters.copy_from_slice(&report[4..]);
        Some(Ok(parameters))
    } else if ((report[0] == LONG_REPORT && report[2] == 0xff)
        || (matches!(report[0], 0x10 | LONG_REPORT) && report[2] == 0x8f))
        && report[3..5] == [index, address]
    {
        Some(Err(DeviceError::Protocol(report[5])))
    } else {
        None
    }
}

fn decode_battery(feature: u16, data: Parameters) -> Option<Battery> {
    let (percent, charging) = match feature {
        UNIFIED_BATTERY => {
            let percent = if (1..=100).contains(&data[0]) {
                data[0]
            } else {
                match data[1] {
                    8 => 90,
                    4 => 50,
                    2 => 20,
                    1 => 5,
                    _ => 0,
                }
            };
            (percent, matches!(data[2], 1 | 2 | 4))
        }
        BATTERY_STATUS if data[0] <= 100 && data[2] < 5 => (data[0], matches!(data[2], 1 | 2 | 4)),
        BATTERY_VOLTAGE => {
            let voltage = u16::from_be_bytes([data[0], data[1]]);
            if voltage == 0 {
                return None;
            }
            let charging = data[2] & 0x80 != 0 && data[2] & 0x03 == 0;
            (voltage_percent(voltage), charging)
        }
        _ => return None,
    };
    Some(Battery { percent, charging })
}

fn voltage_percent(millivolts: u16) -> u8 {
    // The AA receiver normally reports 0x1000 directly. Voltage is a fallback.
    let curve: &[(u16, u16)] = if millivolts < 2200 {
        &[(900, 0), (1100, 10), (1200, 35), (1300, 65), (1500, 100)]
    } else {
        &[
            (3500, 0),
            (3671, 10),
            (3717, 20),
            (3811, 50),
            (3989, 80),
            (4186, 100),
        ]
    };
    for pair in curve.windows(2) {
        let [(low, below), (high, above)] = pair else {
            unreachable!()
        };
        if millivolts <= *high {
            let width = high - low;
            return (below + ((above - below) * millivolts.saturating_sub(*low) + width / 2) / width)
                as u8;
        }
    }
    100
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_replies_match_the_slot_function_and_software_id() {
        let mut report = [0; REPORT_LEN];
        report[..7].copy_from_slice(&[0x11, 1, 26, 0x2b, 0, 0x19, 0]);
        assert_eq!(
            reply_for(report, 26, 0x2b).unwrap().unwrap()[..3],
            [0, 0x19, 0]
        );
        assert!(reply_for(report, 26, 0x2c).is_none());
        report[..6].copy_from_slice(&[0x11, 1, 0xff, 26, 0x3b, 2]);
        assert!(matches!(
            reply_for(report, 26, 0x3b),
            Some(Err(DeviceError::Protocol(2)))
        ));
    }

    #[test]
    fn battery_reports_decode_their_own_status_bytes() {
        let mut data = [0; REPORT_LEN - 4];
        data[..3].copy_from_slice(&[10, 5, 0]);
        assert_eq!(
            decode_battery(BATTERY_STATUS, data),
            Some(Battery {
                percent: 10,
                charging: false
            })
        );
        data[..3].copy_from_slice(&[64, 4, 1]);
        assert_eq!(
            decode_battery(UNIFIED_BATTERY, data),
            Some(Battery {
                percent: 64,
                charging: true
            })
        );
        data[..3].copy_from_slice(&[0x0e, 0x57, 0x80]);
        assert_eq!(
            decode_battery(BATTERY_VOLTAGE, data),
            Some(Battery {
                percent: 10,
                charging: true
            })
        );
    }
}
