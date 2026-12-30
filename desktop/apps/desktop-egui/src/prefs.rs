use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

impl Theme {
    pub fn apply(self, ctx: &eframe::egui::Context) {
        use eframe::egui::ThemePreference;
        ctx.set_theme(match self {
            Self::System => ThemePreference::System,
            Self::Light => ThemePreference::Light,
            Self::Dark => ThemePreference::Dark,
        });
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Profile {
    #[default]
    Default,
    Adaptive,
}

impl Profile {
    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Standard",
            Self::Adaptive => "Adaptive",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StreamOptions {
    pub profile: Profile,
    pub size: String,
    pub fps: u32,
    pub bitrate_kbps: u32,
}

impl Default for StreamOptions {
    fn default() -> Self {
        Self {
            profile: Profile::Default,
            size: "1280x720".into(),
            fps: 60,
            bitrate_kbps: 10_000,
        }
    }
}

impl StreamOptions {
    pub fn validate(&self) -> Result<(), &'static str> {
        let valid_size = self.size.split_once('x').is_some_and(|(width, height)| {
            width
                .parse::<u32>()
                .is_ok_and(|w| (640..=3840).contains(&w) && w % 2 == 0)
                && height
                    .parse::<u32>()
                    .is_ok_and(|h| (360..=2160).contains(&h) && h % 2 == 0)
        });
        if !valid_size {
            return Err("Use even dimensions between 640 × 360 and 3840 × 2160.");
        }
        if !(24..=120).contains(&self.fps) || !(1_000..=300_000).contains(&self.bitrate_kbps) {
            return Err("Use 24–120 FPS and 1,000–300,000 kbps.");
        }
        Ok(())
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub theme: Theme,
    pub devices: BTreeMap<String, StreamOptions>,
}

impl Preferences {
    pub fn load(path: &Path) -> Self {
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let folder = path.parent().expect("desktop settings directory");
        let temporary = folder.join(format!("desktop-{}.tmp", std::process::id()));
        let bytes = serde_json::to_vec_pretty(self).map_err(|error| error.to_string())?;
        fs::create_dir_all(folder)
            .and_then(|_| fs::write(&temporary, bytes))
            .and_then(|_| fs::rename(&temporary, path))
            .map_err(|error| format!("Could not save {}. {error}", path.display()))
    }
}

pub fn settings_path() -> Option<PathBuf> {
    #[cfg(windows)]
    let dir = {
        use std::path::{Component, Prefix};
        let root = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("AppData/Local"))
            })?;
        if !root.is_absolute()
            || !matches!(root.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        {
            return None;
        }
        root.join("WayBeam")
    };
    #[cfg(not(windows))]
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?
        .join("waybeam");
    let dir = if crate::preview() {
        dir.join("Preview")
    } else {
        dir
    };
    Some(dir.join("desktop-profiles.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_survive_edits_and_reject_invalid_geometry() {
        let dir = std::env::temp_dir().join(format!("waybeam-settings-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("prefs.json");
        let mut prefs = Preferences::default();
        prefs.devices.insert("one".into(), StreamOptions::default());
        prefs.save(&file).unwrap();
        prefs.devices.insert(
            "two".into(),
            StreamOptions {
                profile: Profile::Adaptive,
                size: "1920x1080".into(),
                fps: 30,
                bitrate_kbps: 8000,
            },
        );
        prefs.save(&file).unwrap();
        let restored = Preferences::load(&file);
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(dir).unwrap();
        assert_eq!(restored.devices["one"].fps, 60);
        let mut two = restored.devices["two"].clone();
        assert!(two.profile == Profile::Adaptive && two.size == "1920x1080");
        assert_eq!((two.fps, two.bitrate_kbps), (30, 8000));
        two.validate().unwrap();
        two.size = "1919x1080".into();
        assert!(two.validate().is_err());
    }
}
