use serde::Serialize;
use std::{fmt, io};

mod hid;
pub mod logitech_hidpp;
#[cfg(debug_assertions)]
pub mod mock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Mouse,
    #[cfg(debug_assertions)]
    Keyboard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct DpiRange {
    pub min: u16,
    pub max: u16,
    pub step: u16,
}

impl DpiRange {
    pub fn contains(self, dpi: u16) -> bool {
        (self.min..=self.max).contains(&dpi) && (dpi - self.min).is_multiple_of(self.step)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub can_charge: bool,
    pub dpi_range: Option<DpiRange>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Battery {
    pub percent: u8,
    pub charging: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OnlineDevice {
    #[serde(flatten)]
    pub info: DeviceInfo,
    pub battery: Battery,
    pub dpi: Option<u16>,
    pub presets: [u16; 4],
}

#[derive(Debug)]
pub enum DeviceError {
    Offline,
    Unsupported,
    InvalidDpi,
    Protocol(u8),
    Transport(io::Error),
}

impl fmt::Display for DeviceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Offline => write!(f, "设备离线"),
            Self::Unsupported => write!(f, "设备不支持此功能"),
            Self::InvalidDpi => write!(f, "无效的 DPI"),
            Self::Protocol(code) => write!(f, "HID++ 错误 0x{code:02X}"),
            Self::Transport(error) => write!(f, "{error}"),
        }
    }
}

pub type Result<T> = std::result::Result<T, DeviceError>;

pub trait DeviceAdapter: Send {
    fn list(&mut self) -> Vec<DeviceInfo>;
    fn battery(&mut self, id: &str) -> Result<Battery>;
    fn get_dpi(&mut self, id: &str) -> Result<u16>;
    fn set_dpi(&mut self, id: &str, dpi: u16) -> Result<u16>;

    fn link_changed(&mut self) -> bool {
        false
    }
}
