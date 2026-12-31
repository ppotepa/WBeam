//! Where the settings of the user and of a session are, and how they are read.

use super::*;

#[cfg(windows)]
fn user_wbeam_config_path() -> Option<PathBuf> {
    Some(windows_user_data_dir().join("wbeam.conf"))
}

#[cfg(not(windows))]
fn user_wbeam_config_path() -> Option<PathBuf> {
    let base = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(|home| PathBuf::from(home).join(".config"))
        })?;
    Some(base.join("wbeam/wbeam.conf"))
}

fn user_wbeam_dir() -> Option<PathBuf> {
    user_wbeam_config_path().and_then(|p| p.parent().map(PathBuf::from))
}

fn normalize_session_label(label: &str) -> String {
    label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
}

// NOSONAR S3776 - Config parsing needs explicit validation branches
pub(crate) fn load_wbeam_config(root: &Path) -> HashMap<String, String> {
    load_settings(user_wbeam_config_path(), root)
}

/// The user's file goes before the defaults. It is only read: a copy of the
/// defaults in it would hide the newer ones of a later version.
fn load_settings(user: Option<PathBuf>, root: &Path) -> HashMap<String, String> {
    let files = user.into_iter().chain([root.join("config/wbeam.conf")]);

    let mut map = HashMap::new();
    for file in files {
        let Ok(raw) = std::fs::read_to_string(file) else {
            continue;
        };
        for line in raw.lines() {
            let Some((key, value)) = parse_wbeam_config_line(line) else {
                continue;
            };
            if map.contains_key(key) {
                continue;
            }
            map.insert(key.to_string(), value);
        }
    }
    map
}

fn parse_wbeam_config_line(line: &str) -> Option<(&str, String)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (k, v) = line.split_once('=')?;
    let key = k.trim();
    if !key.starts_with("WBEAM_") {
        return None;
    }
    Some((key, strip_matching_quotes(v.trim())))
}

fn strip_matching_quotes(value: &str) -> String {
    let bytes = value.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        return value[1..value.len() - 1].to_string();
    }
    value.to_string()
}

pub(crate) fn wbeam_setting(settings: &HashMap<String, String>, key: &str) -> Option<String> {
    if let Ok(value) = std::env::var(key) {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    settings
        .get(key)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

pub(crate) fn wbeam_setting_u64(settings: &HashMap<String, String>, key: &str, default: u64) -> u64 {
    wbeam_setting(settings, key)
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(default)
}

/// `$XDG_RUNTIME_DIR`, which only this user can read.
#[cfg(not(windows))]
pub(crate) fn user_runtime_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute() && dir.is_dir())
}

/// Where WayBeam keeps what has to survive a logout.
#[cfg(not(windows))]
pub(crate) fn user_state_dir() -> Option<PathBuf> {
    let absolute = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
    };
    absolute("XDG_STATE_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".local/state")))
        .map(|dir| dir.join("wbeam"))
}

/// Create the token file so that only this user can read what the streamer
/// writes into it: whoever has the token can record the screen unasked. An
/// empty file counts as no token; `forget` drops a stored one.
#[cfg(not(windows))]
pub(crate) fn prepare_restore_token_file(path: &Path, forget: bool) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if forget {
        match std::fs::remove_file(path) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(path)?;
    #[cfg(unix)]
    file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    drop(file);
    Ok(())
}

pub(crate) fn runtime_config_path_for_session(root: &Path, session_label: Option<&str>) -> PathBuf {
    let config_dir = user_wbeam_dir().unwrap_or_else(|| root.join("host/rust/config"));
    if let Some(label) = session_label {
        let normalized = normalize_session_label(label);
        if !normalized.is_empty() {
            if let Some(serial) = normalized.strip_prefix("serial-") {
                return config_dir.join("devices").join(format!("{serial}.json"));
            }
            return config_dir.join(format!("runtime_state.{normalized}.json"));
        }
    }
    config_dir.join("runtime_state.json")
}

/// Whether `a` asks for what `b` already runs with. "Automatic" sets its own
/// data rate, so that does not count there.
pub(crate) fn same_settings(a: &ActiveConfig, b: &ActiveConfig) -> bool {
    let mut a = a.clone();
    if a.profile == ADAPTIVE_PROFILE {
        a.bitrate_kbps = b.bitrate_kbps;
    }
    a == *b
}

pub(crate) fn default_config_from_presets(presets: &BTreeMap<String, ActiveConfig>) -> ActiveConfig {
    for key in [ADAPTIVE_PROFILE, DEFAULT_PROFILE] {
        if let Some(cfg) = presets.get(key) {
            return cfg.clone();
        }
    }
    if let Some((_name, cfg)) = presets.iter().next() {
        return cfg.clone();
    }
    ActiveConfig::balanced_default()
}

#[cfg(test)]
mod user_settings_tests {
    use super::load_settings;

    #[test]
    fn the_users_settings_go_before_the_defaults_and_stay_as_written() {
        let home = std::env::temp_dir().join(format!("wbeam-settings-{}", std::process::id()));
        std::fs::create_dir_all(home.join("config")).unwrap();
        let defaults = "WBEAM_CONTROL_PORT=5001\nWBEAM_STREAM_PORT=5000\n";
        std::fs::write(home.join("config/wbeam.conf"), defaults).unwrap();
        let user = home.join("mine.conf");

        let settings = load_settings(Some(user.clone()), &home);
        assert_eq!(settings["WBEAM_CONTROL_PORT"], "5001");
        assert!(!user.exists(), "nothing was asked for, so nothing is written");

        std::fs::write(&user, "WBEAM_CONTROL_PORT=5101\n").unwrap();
        let settings = load_settings(Some(user), &home);
        assert_eq!(settings["WBEAM_CONTROL_PORT"], "5101");
        assert_eq!(settings["WBEAM_STREAM_PORT"], "5000");
        std::fs::remove_dir_all(home).unwrap();
    }
}
