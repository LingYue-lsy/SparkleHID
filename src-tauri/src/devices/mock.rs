use super::{Battery, DeviceAdapter, DeviceError, DeviceInfo, DpiRange, Kind, Result};

pub struct MockAdapter {
    devices: Vec<(DeviceInfo, Battery, Option<u16>)>,
}

impl MockAdapter {
    pub fn new() -> Self {
        let mouse = |id: &str, name: &str, can_charge, max| DeviceInfo {
            id: id.into(),
            name: name.into(),
            kind: Kind::Mouse,
            can_charge,
            dpi_range: Some(DpiRange {
                min: 200,
                max,
                step: 50,
            }),
        };
        Self {
            devices: vec![
                (
                    mouse("g304", "Logitech G304", false, 12000),
                    Battery {
                        percent: 82,
                        charging: false,
                    },
                    Some(1600),
                ),
                (
                    mouse("viper", "Razer Viper V3 Pro", true, 26000),
                    Battery {
                        percent: 64,
                        charging: true,
                    },
                    Some(1600),
                ),
                (
                    DeviceInfo {
                        id: "keychron".into(),
                        name: "Keychron Q1 Pro".into(),
                        kind: Kind::Keyboard,
                        can_charge: true,
                        dpi_range: None,
                    },
                    Battery {
                        percent: 76,
                        charging: false,
                    },
                    None,
                ),
            ],
        }
    }
}

impl DeviceAdapter for MockAdapter {
    fn list(&mut self) -> Vec<DeviceInfo> {
        self.devices
            .iter()
            .map(|(device, _, _)| device.clone())
            .collect()
    }

    fn battery(&mut self, id: &str) -> Result<Battery> {
        self.devices
            .iter()
            .find(|(device, _, _)| device.id == id)
            .map(|(_, battery, _)| *battery)
            .ok_or(DeviceError::Offline)
    }

    fn get_dpi(&mut self, id: &str) -> Result<u16> {
        self.devices
            .iter()
            .find(|(device, _, _)| device.id == id)
            .and_then(|(_, _, dpi)| *dpi)
            .ok_or(DeviceError::Unsupported)
    }

    fn set_dpi(&mut self, id: &str, value: u16) -> Result<u16> {
        let (device, _, dpi) = self
            .devices
            .iter_mut()
            .find(|(device, _, _)| device.id == id)
            .ok_or(DeviceError::Offline)?;
        if !device.dpi_range.is_some_and(|range| range.contains(value)) {
            return Err(DeviceError::InvalidDpi);
        }
        *dpi = Some(value);
        Ok(value)
    }
}
