//! KDE's own screen casting and input, through KWin's Wayland protocols.
//!
//! KWin offers them only to a program that an installed desktop file names, see
//! `config/waybeam-streamer.desktop`.

use anyhow::Result;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, QueueHandle};

const SCREENCAST: &str = "zkde_screencast_unstable_v1";
const FAKE_INPUT: &str = "org_kde_kwin_fake_input";
/// The first version of the screencast that can add a display with a name.
const SCREENCAST_VERSION: u32 = 4;
/// The first version of the fake input with keys.
const FAKE_INPUT_VERSION: u32 = 4;

/// Whether KWin offers both interfaces to this program. Binds nothing.
pub(crate) fn available() -> bool {
    globals().is_ok_and(|globals| offers(&globals))
}

fn offers(globals: &[(String, u32)]) -> bool {
    let has = |name: &str, least: u32| {
        globals.iter().any(|(interface, version)| interface == name && *version >= least)
    };
    has(SCREENCAST, SCREENCAST_VERSION) && has(FAKE_INPUT, FAKE_INPUT_VERSION)
}

fn globals() -> Result<Vec<(String, u32)>> {
    struct Probe;
    impl Dispatch<WlRegistry, GlobalListContents> for Probe {
        fn event(
            _: &mut Self, _: &WlRegistry, _: wl_registry::Event, _: &GlobalListContents,
            _: &Connection, _: &QueueHandle<Self>,
        ) {
        }
    }
    let connection = Connection::connect_to_env()?;
    let (globals, _queue) = registry_queue_init::<Probe>(&connection)?;
    let list = globals.contents().clone_list();
    Ok(list.into_iter().map(|global| (global.interface, global.version)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kde_is_only_offered_with_screencast_and_input() {
        let globals = |list: &[(&str, u32)]| {
            list.iter().map(|(name, version)| (name.to_string(), *version)).collect::<Vec<_>>()
        };
        assert!(offers(&globals(&[(SCREENCAST, 6), (FAKE_INPUT, 6)])));
        // What a program without the desktop file, or an old KDE, gets.
        assert!(!offers(&globals(&[("wl_compositor", 6)])));
        assert!(!offers(&globals(&[(SCREENCAST, 6)])));
        assert!(!offers(&globals(&[(SCREENCAST, 3), (FAKE_INPUT, 6)])));
    }
}
