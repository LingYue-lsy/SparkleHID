use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, ErrorKind},
    path::PathBuf,
};
use winreg::{enums::HKEY_CURRENT_USER, RegKey};

pub const DEFAULT_PRESETS: [u16; 4] = [800, 1600, 2400, 3200];
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "SparkleHID";
const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Auto,
    Light,
    Dark,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SystemTheme {
    pub apps_dark: bool,
    pub taskbar_dark: bool,
}

impl SystemTheme {
    pub fn read() -> Self {
        let personalize = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(PERSONALIZE)
            .ok();
        let dark = |name| {
            personalize
                .as_ref()
                .and_then(|key| key.get_value::<u32, _>(name).ok())
                == Some(0)
        };
        Self {
            apps_dark: dark("AppsUseLightTheme"),
            taskbar_dark: dark("SystemUsesLightTheme"),
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub theme: Theme,
    pub auto_start: bool,
    pub presets: BTreeMap<String, [u16; 4]>,
    pub low_notified: BTreeSet<String>,
}

pub struct Config {
    path: PathBuf,
    pub settings: Settings,
    mock: bool,
}

impl Config {
    pub fn load(directory: PathBuf, mock: bool) -> Self {
        let path = directory.join(if mock {
            "mock-settings.json"
        } else {
            "settings.json"
        });
        let mut settings: Settings = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        if !mock {
            settings.auto_start = RegKey::predef(HKEY_CURRENT_USER)
                .open_subkey(RUN_KEY)
                .and_then(|key| key.get_value::<String, _>(RUN_VALUE))
                .is_ok();
        }
        Self {
            path,
            settings,
            mock,
        }
    }

    pub fn presets(&self, id: &str) -> [u16; 4] {
        self.settings
            .presets
            .get(id)
            .copied()
            .unwrap_or(DEFAULT_PRESETS)
    }

    pub fn update(&mut self, change: impl FnOnce(&mut Settings)) -> io::Result<()> {
        let mut next = self.settings.clone();
        change(&mut next);
        fs::create_dir_all(self.path.parent().unwrap())?;
        let staged = self.path.with_extension("json.tmp");
        fs::write(&staged, serde_json::to_vec_pretty(&next)?)?;
        fs::rename(staged, &self.path)?;
        self.settings = next;
        Ok(())
    }

    pub fn set_auto_start(&mut self, enabled: bool) -> io::Result<()> {
        let previous = self.settings.auto_start;
        if !self.mock {
            write_run_key(enabled)?;
        }
        let result = self.update(|settings| settings.auto_start = enabled);
        if result.is_err() && !self.mock {
            let _ = write_run_key(previous);
        }
        result
    }
}

fn write_run_key(enabled: bool) -> io::Result<()> {
    let (run, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY)?;
    if enabled {
        let exe = std::env::current_exe()?;
        run.set_value(RUN_VALUE, &format!("\"{}\"", exe.display()))
    } else {
        match run.delete_value(RUN_VALUE) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}
