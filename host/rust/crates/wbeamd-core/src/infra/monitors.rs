//! The screens of this computer that GNOME or KDE can mirror without asking,
//! for the panel to offer. Our own displays are not among them.

use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use wbeamd_api::Monitor;

const ANSWER_WITHIN: Duration = Duration::from_secs(3);
const MUTTER: &str = "org.gnome.Mutter.DisplayConfig";

pub async fn of_gnome() -> Vec<Monitor> {
    let state = ask(
        "busctl",
        &[
            "--user",
            "--timeout=3",
            "--json=short",
            "call",
            MUTTER,
            "/org/gnome/Mutter/DisplayConfig",
            MUTTER,
            "GetCurrentState",
        ],
    )
    .await;
    state.map(|state| from_mutter(&state)).unwrap_or_default()
}

/// `ours` are the connectors of our own driver, which KDE names like any other.
pub async fn of_kde(ours: &[String]) -> Vec<Monitor> {
    let answer = ask("kscreen-doctor", &["-j"]).await;
    answer.map(|state| from_kscreen(&state, ours)).unwrap_or_default()
}

async fn ask(program: &str, args: &[&str]) -> Option<Value> {
    let mut command = tokio::process::Command::new(program);
    command.args(args).stderr(Stdio::null()).kill_on_drop(true);
    let output = tokio::time::timeout(ANSWER_WITHIN, command.output()).await.ok()?.ok()?;
    let answer = output.status.success().then_some(output.stdout)?;
    serde_json::from_slice(&answer).ok()
}

/// Mutter's GetCurrentState: serial, monitors, logical monitors, properties.
fn from_mutter(state: &Value) -> Vec<Monitor> {
    let (Some(monitors), Some(screens)) = (state["data"][1].as_array(), state["data"][2].as_array())
    else {
        return Vec::new();
    };
    let monitor = |monitor: &Value| {
        let spec = &monitor[0];
        let (connector, vendor) = (spec[0].as_str()?, spec[1].as_str()?);
        // Ours: the EVDI driver's, and those that a screencast adds.
        if vendor == "WAM" || (vendor == "MetaVendor" && spec[2] == "Virtual remote monitor") {
            return None;
        }
        // One that is switched off is on no screen.
        let screen = screens.iter().find(|screen| {
            screen[5].as_array().is_some_and(|shown| shown.iter().any(|spec| spec[0] == connector))
        })?;
        let modes = monitor[1].as_array()?;
        let mode = modes.iter().find(|mode| mode[6]["is-current"]["data"] == true)?;
        let side = |at: usize| u32::try_from(mode[at].as_u64()?).ok();
        let (mut width, mut height) = (side(1)?, side(2)?);
        // Odd numbers are turned by 90 or 270 degrees.
        if screen[3].as_u64()? % 2 == 1 {
            std::mem::swap(&mut width, &mut height);
        }
        Some(Monitor {
            connector: connector.to_string(),
            name: monitor[2]["display-name"]["data"].as_str().unwrap_or(connector).to_string(),
            width,
            height,
            primary: screen[4] == true,
        })
    };
    monitors.iter().filter_map(monitor).collect()
}

/// `kscreen-doctor -j`. Its sizes are pixels, already turned.
fn from_kscreen(state: &Value, ours: &[String]) -> Vec<Monitor> {
    let monitor = |output: &Value| {
        let connector = output["name"].as_str()?;
        if output["enabled"] != true
            || output["connected"] != true
            || connector.starts_with("Virtual-waybeam-")
            || ours.iter().any(|name| name == connector)
        {
            return None;
        }
        let side = |side: &str| u32::try_from(output["size"][side].as_u64()?).ok();
        let model = output["model"].as_str().filter(|model| !model.trim().is_empty());
        Some(Monitor {
            connector: connector.to_string(),
            name: model.unwrap_or(connector).to_string(),
            width: side("width")?,
            height: side("height")?,
            primary: output["priority"] == 1 || output["primary"] == true,
        })
    };
    let outputs = state["outputs"].as_array();
    outputs.map(|outputs| outputs.iter().filter_map(monitor).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn listed(monitors: &[Monitor]) -> Vec<(&str, &str, u32, u32, bool)> {
        monitors
            .iter()
            .map(|m| (m.connector.as_str(), m.name.as_str(), m.width, m.height, m.primary))
            .collect()
    }

    #[test]
    fn gnome_offers_the_screens_that_are_on_and_not_our_own() {
        let monitor = |connector: &str, vendor: &str, product: &str| {
            json!([
                [connector, vendor, product, "1"],
                [
                    ["other", 800, 600, 60.0, 1.0, [1.0], {}],
                    ["now", 2560, 1440, 60.0, 1.0, [1.0], {"is-current": {"type": "b", "data": true}}]
                ],
                {"display-name": {"type": "s", "data": format!("{product} screen")}}
            ])
        };
        let screen = |connector: &str, turn: u32, primary: bool| {
            json!([0, 0, 1.0, turn, primary, [[connector, "", "", ""]], {}])
        };
        let state = json!({"data": [
            1,
            [
                monitor("eDP-1", "AUO", "Laptop"),
                monitor("DP-1", "DEL", "Desk"),
                monitor("HDMI-1", "SAM", "Off"),
                monitor("Meta-0", "MetaVendor", "Virtual remote monitor"),
                monitor("DVI-I-1", "WAM", "WayBeam"),
            ],
            [
                screen("eDP-1", 0, true),
                screen("DP-1", 1, false),
                screen("Meta-0", 0, false),
                screen("DVI-I-1", 0, false),
            ],
            {}
        ]});
        assert_eq!(
            listed(&from_mutter(&state)),
            [
                ("eDP-1", "Laptop screen", 2560, 1440, true),
                ("DP-1", "Desk screen", 1440, 2560, false),
            ]
        );
    }

    #[test]
    fn kde_offers_the_screens_that_are_on_and_not_our_own() {
        let output = |name: &str, enabled: bool, priority: u32| {
            json!({
                "name": name, "enabled": enabled, "connected": true, "priority": priority,
                "size": {"width": 1920, "height": 1080},
            })
        };
        let state = json!({"outputs": [
            output("eDP-1", true, 1),
            output("DP-1", false, 0),
            output("Virtual-waybeam-7", true, 2),
            output("DVI-I-1", true, 3),
            output("HDMI-A-1", true, 4),
        ]});
        assert_eq!(
            listed(&from_kscreen(&state, &["DVI-I-1".to_string()])),
            [
                ("eDP-1", "eDP-1", 1920, 1080, true),
                ("HDMI-A-1", "HDMI-A-1", 1920, 1080, false),
            ]
        );
    }
}
