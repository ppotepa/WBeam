//! Variables of the desktop session.
//!
//! The daemon can start at login before the desktop, and then its own
//! environment lacks them for good. Desktops hand them to the user's service
//! manager when they are up, so that is the second place to look.

use std::collections::HashMap;
use std::env;
use std::process::Command;

const NAMES: [&str; 5] =
    ["XDG_CURRENT_DESKTOP", "XDG_SESSION_TYPE", "WAYLAND_DISPLAY", "DISPLAY", "SWAYSOCK"];

pub struct SessionEnv(HashMap<String, String>);

impl SessionEnv {
    pub fn read() -> Self {
        let own: HashMap<String, String> = NAMES
            .iter()
            .filter_map(|name| Some((name.to_string(), env::var(name).ok()?)))
            .filter(|(_, value)| !value.is_empty())
            .collect();
        let manager = if own.len() < NAMES.len() { from_manager() } else { None };
        Self::merge(own, manager.as_deref().unwrap_or_default())
    }

    fn merge(own: HashMap<String, String>, manager: &str) -> Self {
        let mut values: HashMap<String, String> = manager
            .lines()
            .filter_map(|line| line.split_once('='))
            .filter(|(name, value)| NAMES.contains(name) && !value.is_empty())
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        values.extend(own);
        Self(values)
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }
}

fn from_manager() -> Option<String> {
    let output = Command::new("timeout")
        .args(["2", "systemctl", "--user", "show-environment"])
        .output()
        .ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_service_manager_fills_in_what_the_daemon_lacks() {
        let own = HashMap::from([("DISPLAY".to_string(), ":5".to_string())]);
        let env = SessionEnv::merge(own, "DISPLAY=:0\nXDG_CURRENT_DESKTOP=ubuntu:GNOME\nWAYLAND_DISPLAY=\nHOME=/x\n");
        assert_eq!(env.get("DISPLAY"), Some(":5"));
        assert_eq!(env.get("XDG_CURRENT_DESKTOP"), Some("ubuntu:GNOME"));
        assert_eq!(env.get("WAYLAND_DISPLAY"), None);
        assert_eq!(env.get("HOME"), None);
    }
}
