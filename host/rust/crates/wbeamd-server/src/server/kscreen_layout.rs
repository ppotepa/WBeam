//! KDE's displays, through `kscreen-doctor`. A start changes the display that
//! it added and no other one: the rest is how the user arranged the desktop.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{info, warn};

/// kscreen-doctor answers at once, or it hangs.
const ANSWER_WITHIN: Duration = Duration::from_secs(3);
const ASK_AGAIN_AFTER: Duration = Duration::from_millis(200);
/// How KWin names the displays that the streamer asks for as `waybeam-<id>`.
const OWN_DISPLAY: &str = "Virtual-waybeam-";
/// How often the place of our own display is looked at.
const LOOK_EVERY: Duration = Duration::from_secs(3);
/// A turn of the device makes the display anew; this many looks without it mean
/// that it is gone.
const GONE_AFTER: u32 = 3;
/// KWin arranges a new display itself for a moment and undoes what it is told
/// meanwhile. So it is told again, until this many looks find it as wanted.
const SETTLE_EVERY: Duration = Duration::from_millis(500);
const SETTLED_AFTER: u32 = 3;
const TELL_AT_MOST: u32 = 8;

#[derive(Debug, Clone)]
pub(crate) struct KscreenOutput {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) enabled: bool,
    pub(crate) connected: bool,
    pub(crate) priority: i32,
    pub(crate) replication_source: i64,
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) width: i32,
    pub(crate) height: i32,
}

fn parse_outputs(json: &[u8]) -> Result<Vec<KscreenOutput>, String> {
    let root: Value = serde_json::from_slice(json)
        .map_err(|e| format!("failed to parse kscreen-doctor json: {e}"))?;
    let Some(outputs) = root.get("outputs").and_then(|v| v.as_array()) else {
        return Ok(Vec::new());
    };

    let mut parsed = Vec::new();
    for item in outputs {
        let Some(name) = item.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let id = item.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
        let priority = item
            .get("priority")
            .and_then(|v| v.as_i64())
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or(i32::MAX);
        let x = item
            .get("pos")
            .and_then(|v| v.get("x"))
            .and_then(|v| v.as_i64())
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or(0);
        let y = item
            .get("pos")
            .and_then(|v| v.get("y"))
            .and_then(|v| v.as_i64())
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or(0);
        // `pos` counts in units of the desktop, `size` in pixels of the mode,
        // which libkscreen has already turned for a rotated output.
        let scale = item
            .get("scale")
            .and_then(Value::as_f64)
            .filter(|scale| *scale > 0.0)
            .unwrap_or(1.0);
        let extent = |side: &str| {
            item.get("size")
                .and_then(|v| v.get(side))
                .and_then(|v| v.as_i64())
                .and_then(|v| i32::try_from(v).ok())
                .map_or(-1, |pixels| (f64::from(pixels) / scale).round() as i32)
        };
        let width = extent("width");
        let height = extent("height");
        let replication_source = item
            .get("replicationSource")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        parsed.push(KscreenOutput {
            id,
            name: name.to_string(),
            enabled: item
                .get("enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            connected: item
                .get("connected")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            priority,
            replication_source,
            x,
            y,
            width,
            height,
        });
    }
    Ok(parsed)
}

pub(crate) fn output_active(output: &KscreenOutput) -> bool {
    output.enabled && output.connected && output.width > 0 && output.height > 0
}

pub(crate) fn output_ready_for_layout(output: &KscreenOutput) -> bool {
    output_active(output) && output.replication_source == 0
}

pub(crate) fn output_name_looks_virtual(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.contains("virtual")
        || low.contains("wbeam")
        || low.contains("headless")
        || low.contains("dummy")
        || low.contains("evdi")
        || low.starts_with("dvi-")
}

pub(crate) fn build_virtual_replication_commands(
    outputs: &[KscreenOutput],
    preferred_targets: Option<&HashSet<String>>,
) -> Vec<String> {
    let source = outputs
        .iter()
        .filter(|o| output_ready_for_layout(o))
        .filter(|o| !output_name_looks_virtual(&o.name))
        .filter(|o| o.replication_source == 0)
        .min_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then_with(|| a.name.cmp(&b.name))
        });
    let Some(source) = source else {
        return Vec::new();
    };

    outputs
        .iter()
        .filter(|o| output_ready_for_layout(o))
        .filter(|o| output_name_looks_virtual(&o.name))
        .filter(|o| o.id != source.id)
        .filter(|o| o.replication_source != source.id)
        .filter(|o| {
            if let Some(preferred) = preferred_targets {
                if !preferred.is_empty() {
                    return preferred.contains(&o.name);
                }
            }
            true
        })
        .map(|o| format!("output.{}.replicationSource.{}", o.name, source.id))
        .collect()
}

pub(crate) fn build_virtual_unmirror_commands(
    outputs: &[KscreenOutput],
    preferred_targets: Option<&HashSet<String>>,
) -> Vec<String> {
    outputs
        .iter()
        .filter(|o| output_active(o))
        .filter(|o| output_name_looks_virtual(&o.name))
        .filter(|o| o.replication_source != 0)
        .filter(|o| {
            if let Some(preferred) = preferred_targets {
                if !preferred.is_empty() {
                    return preferred.contains(&o.name);
                }
            }
            true
        })
        .map(|o| format!("output.{}.mirror.none", o.name))
        .collect()
}

pub(crate) fn build_virtual_extend_commands(
    outputs: &[KscreenOutput],
    preferred_targets: Option<&HashSet<String>>,
) -> Vec<String> {
    let mut managed = outputs
        .iter()
        .filter(|o| output_ready_for_layout(o))
        .filter(|o| output_name_looks_virtual(&o.name))
        .filter(|o| {
            if let Some(preferred) = preferred_targets {
                if !preferred.is_empty() {
                    return preferred.contains(&o.name);
                }
            }
            true
        })
        .cloned()
        .collect::<Vec<_>>();
    if managed.is_empty() {
        return Vec::new();
    }

    let managed_names: HashSet<String> = managed.iter().map(|o| o.name.clone()).collect();
    let mut anchor_x = outputs
        .iter()
        .filter(|o| output_active(o))
        .filter(|o| !managed_names.contains(&o.name))
        .map(|o| o.x.saturating_add(o.width.max(320)))
        .max()
        .unwrap_or(0);
    if anchor_x < 0 {
        anchor_x = 0;
    }

    managed.sort_by(|a, b| {
        a.x.cmp(&b.x)
            .then_with(|| a.y.cmp(&b.y))
            .then_with(|| a.name.cmp(&b.name))
    });

    let mut commands = Vec::new();
    let mut x = anchor_x;
    for output in managed {
        if output.x != x || output.y != 0 {
            commands.push(format!("output.{}.position.{},{}", output.name, x, 0));
        }
        x = x.saturating_add(output.width.max(320));
    }
    commands
}

fn rects_overlap(a: &KscreenOutput, b: &KscreenOutput) -> bool {
    let aw = a.width.max(1);
    let ah = a.height.max(1);
    let bw = b.width.max(1);
    let bh = b.height.max(1);
    let ax2 = a.x.saturating_add(aw);
    let ay2 = a.y.saturating_add(ah);
    let bx2 = b.x.saturating_add(bw);
    let by2 = b.y.saturating_add(bh);
    a.x < bx2 && ax2 > b.x && a.y < by2 && ay2 > b.y
}

pub(crate) struct Kscreen {
    /// The program and what goes before its arguments.
    command: Vec<OsString>,
    time_limit: Duration,
    /// Starts take turns: a display that appears can only be told to be one's
    /// own while no other start adds one.
    turn: Arc<Mutex<()>>,
    /// The task that looks after each of our own displays.
    keepers: std::sync::Mutex<HashMap<String, JoinHandle<()>>>,
    look_every: Duration,
    settle_every: Duration,
}

impl Default for Kscreen {
    fn default() -> Self {
        Self {
            command: vec!["kscreen-doctor".into()],
            time_limit: ANSWER_WITHIN,
            turn: Arc::default(),
            keepers: Default::default(),
            look_every: LOOK_EVERY,
            settle_every: SETTLE_EVERY,
        }
    }
}

/// The displays that KDE has before a start, to tell the new one apart.
pub(crate) struct Before {
    pub(crate) outputs: HashSet<String>,
    /// Kept until the new display is found, or given up on.
    _turn: OwnedMutexGuard<()>,
}

/// What to do with the display that a start added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Arrange {
    /// A screen of its own, to the right of the others.
    Extend,
    /// The picture of the primary display.
    Mirror,
    /// Move it only if it covers another one.
    Uncover,
}

impl Kscreen {
    async fn run(&self, args: &[String]) -> io::Result<Vec<u8>> {
        let mut command = tokio::process::Command::new(&self.command[0]);
        command
            .args(&self.command[1..])
            .args(args)
            .kill_on_drop(true);
        let output = tokio::time::timeout(self.time_limit, command.output())
            .await
            .map_err(|_| {
                io::Error::new(ErrorKind::TimedOut, "kscreen-doctor did not answer in time")
            })??;
        if output.status.success() {
            return Ok(output.stdout);
        }
        Err(io::Error::other(format!(
            "kscreen-doctor failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }

    /// A stand-in for kscreen-doctor.
    #[cfg(all(test, unix))]
    pub(crate) fn running(command: Vec<OsString>) -> Self {
        Self {
            command,
            time_limit: Duration::from_secs(5),
            turn: Arc::default(),
            keepers: Default::default(),
            look_every: LOOK_EVERY,
            settle_every: SETTLE_EVERY,
        }
    }

    /// None where kscreen-doctor does not answer, as on other desktops, which
    /// arrange their displays themselves.
    pub(crate) async fn before_start(&self) -> Option<Before> {
        // Asked first without the turn: elsewhere nothing has to wait for it.
        self.connected_names().await?;
        let turn = self.turn.clone().lock_owned().await;
        let outputs = self.connected_names().await?;
        Some(Before {
            outputs,
            _turn: turn,
        })
    }

    async fn connected_names(&self) -> Option<HashSet<String>> {
        match self.outputs().await {
            Ok(outputs) => Some(
                outputs
                    .into_iter()
                    .filter(|output| output.connected)
                    .map(|output| output.name)
                    .collect(),
            ),
            // Not KDE.
            Err(err) if err.kind() == ErrorKind::NotFound => None,
            Err(err) => {
                warn!(error = %err, "cannot read the displays; their layout is left as it is");
                None
            }
        }
    }

    pub(crate) async fn outputs(&self) -> io::Result<Vec<KscreenOutput>> {
        let json = self.run(&["-j".to_string()]).await?;
        parse_outputs(&json).map_err(io::Error::other)
    }

    async fn apply(&self, commands: &[String]) -> io::Result<()> {
        if commands.is_empty() {
            return Ok(());
        }
        self.run(commands).await?;
        info!(?commands, "changed the KDE display layout");
        Ok(())
    }

    /// The name of the one virtual display that is on now and was not there
    /// `before`. None if there are several, or if none appears within `wait`.
    pub(crate) async fn wait_for_new_output(
        &self,
        before: &HashSet<String>,
        wait: Duration,
    ) -> Option<String> {
        let deadline = Instant::now() + wait;
        loop {
            let outputs = self.outputs().await.unwrap_or_default();
            let new: Vec<&KscreenOutput> = outputs
                .iter()
                .filter(|o| o.connected && !before.contains(&o.name))
                .filter(|o| output_name_looks_virtual(&o.name))
                // KDE's own way makes these, and they have their keeper.
                .filter(|o| !o.name.starts_with(OWN_DISPLAY))
                .collect();
            match new.as_slice() {
                [one] if output_active(one) => return Some(one.name.clone()),
                [_, _, ..] => return None,
                _ if Instant::now() >= deadline => return None,
                _ => tokio::time::sleep(ASK_AGAIN_AFTER).await,
            }
        }
    }

    pub(crate) async fn arrange(&self, name: &str, arrange: Arrange) -> io::Result<()> {
        let only = HashSet::from([name.to_string()]);
        let mut outputs = self.outputs().await?;
        if arrange == Arrange::Mirror {
            let commands = build_virtual_replication_commands(&outputs, Some(&only));
            return self.apply(&commands).await;
        }
        let unmirror = build_virtual_unmirror_commands(&outputs, Some(&only));
        if !unmirror.is_empty() {
            self.apply(&unmirror).await?;
            outputs = self.outputs().await?;
        }
        if arrange == Arrange::Uncover && !covers_another(&outputs, name) {
            return Ok(());
        }
        self.apply(&build_virtual_extend_commands(&outputs, Some(&only)))
            .await
    }
}

/// KWin's name of the display of the device with this number.
pub(crate) fn own_display_name(display_id: u32) -> String {
    format!("{OWN_DISPLAY}{display_id}")
}

/// Where the place of a device's display is kept: `$XDG_STATE_HOME/wbeam`, or in
/// `~/.local/state`, next to what GNOME's way keeps.
pub(crate) fn place_file(display_id: u32) -> Option<PathBuf> {
    let absolute = |name: &str| {
        std::env::var_os(name).map(PathBuf::from).filter(|dir| dir.is_absolute())
    };
    let state = absolute("XDG_STATE_HOME").or_else(|| Some(absolute("HOME")?.join(".local/state")))?;
    Some(state.join("wbeam").join(format!("kde-display-{display_id}")))
}

impl Kscreen {
    /// Look after our own display from now on. Whoever did so before stops.
    pub(crate) fn keep(self: &Arc<Self>, display_id: u32, main_screen: bool, wait: Duration) {
        let name = own_display_name(display_id);
        let (kscreen, kept) = (Arc::clone(self), name.clone());
        let keeper = tokio::spawn(async move {
            let memory = place_file(display_id);
            kscreen
                .keep_own_display(&kept, main_screen, memory.as_deref(), wait)
                .await;
        });
        if let Some(old) = self.keepers().insert(name, keeper) {
            old.abort();
        }
    }

    /// Before a start: what the last one left must not take the new display, at
    /// the place where KWin first puts it, for one that the user chose.
    pub(crate) fn stop_keeping(&self, display_id: u32) {
        if let Some(keeper) = self.keepers().remove(&own_display_name(display_id)) {
            keeper.abort();
        }
    }

    fn keepers(&self) -> std::sync::MutexGuard<'_, HashMap<String, JoinHandle<()>>> {
        self.keepers.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// For as long as our display `name` is there: back to where the user had
    /// it, the main screen if wanted, and remember where the user moves it.
    /// Never changes how the other displays are placed to each other.
    pub(crate) async fn keep_own_display(
        &self,
        name: &str,
        main_screen: bool,
        memory: Option<&Path>,
        wait: Duration,
    ) {
        let deadline = Instant::now() + wait;
        while !self.shows(name).await {
            if Instant::now() >= deadline {
                return;
            }
            tokio::time::sleep(ASK_AGAIN_AFTER).await;
        }
        let mut main_screen = main_screen;
        self.settle(name, main_screen, memory).await;
        let Some(memory) = memory else {
            return;
        };
        // Only a move from here on is the user's choice.
        let mut last = offset_of(&self.outputs().await.unwrap_or_default(), name);
        let mut missing = 0;
        while missing < GONE_AFTER {
            tokio::time::sleep(self.look_every).await;
            let outputs = self.outputs().await.unwrap_or_default();
            if !outputs.iter().any(|o| o.name == name && output_active(o)) {
                missing += 1;
                continue;
            }
            if std::mem::take(&mut missing) > 0 {
                // Made anew, for example because the device was turned.
                self.settle(name, main_screen, Some(memory)).await;
                last = offset_of(&self.outputs().await.unwrap_or_default(), name);
                continue;
            }
            // The user may have made another display the main screen.
            main_screen &= outputs.iter().any(|o| o.name == name && o.priority == 1);
            let now = offset_of(&outputs, name);
            if now != last {
                if let Some(offset) = now {
                    if let Err(err) = write_place(memory, offset) {
                        warn!(error = %err, "cannot remember where the display is");
                    }
                }
            }
            last = now;
        }
    }

    async fn shows(&self, name: &str) -> bool {
        let outputs = self.outputs().await.unwrap_or_default();
        outputs.iter().any(|o| o.name == name && output_active(o))
    }

    /// Our display to where the user had it, and to the main screen if wanted.
    async fn settle(&self, name: &str, main_screen: bool, memory: Option<&Path>) {
        let remembered = memory.and_then(read_place);
        let (mut told, mut right) = (0, 0);
        while right < SETTLED_AFTER && told < TELL_AT_MOST {
            let outputs = self.outputs().await.unwrap_or_default();
            let Some(ours) = outputs.iter().find(|o| o.name == name && output_active(o)) else {
                return;
            };
            let mut commands = Vec::new();
            if let Some(place) = remembered.and_then(|offset| back_to(&outputs, name, offset)) {
                commands = moves(&outputs, name, place);
            }
            if main_screen && ours.priority != 1 {
                commands.push(format!("output.{name}.priority.1"));
            }
            if commands.is_empty() {
                right += 1;
            } else {
                (told, right) = (told + 1, 0);
                if let Err(err) = self.apply(&commands).await {
                    warn!(error = %err, output = name, "cannot arrange the new display");
                }
            }
            tokio::time::sleep(self.settle_every).await;
        }
    }
}

/// The screen that places count from: the desktop's first real one.
fn anchor(outputs: &[KscreenOutput]) -> Option<&KscreenOutput> {
    outputs
        .iter()
        .filter(|o| output_ready_for_layout(o) && !o.name.starts_with(OWN_DISPLAY))
        .min_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.name.cmp(&b.name)))
}

fn offset_of(outputs: &[KscreenOutput], name: &str) -> Option<(i32, i32)> {
    let ours = outputs.iter().find(|o| o.name == name)?;
    let anchor = anchor(outputs)?;
    Some((ours.x.saturating_sub(anchor.x), ours.y.saturating_sub(anchor.y)))
}

/// Where to move our display to have it at `offset` again. None if it is there,
/// or would now cover another screen.
fn back_to(outputs: &[KscreenOutput], name: &str, offset: (i32, i32)) -> Option<(i32, i32)> {
    let anchor = anchor(outputs)?;
    let mut ours = outputs.iter().find(|o| o.name == name)?.clone();
    let place = (anchor.x.saturating_add(offset.0), anchor.y.saturating_add(offset.1));
    if (ours.x, ours.y) == place {
        return None;
    }
    (ours.x, ours.y) = place;
    let covers = outputs
        .iter()
        .filter(|o| o.name != name && output_ready_for_layout(o))
        .any(|other| rects_overlap(&ours, other));
    (!covers).then_some(place)
}

/// The commands that put our display at `place`. KWin refuses a negative
/// position, so there all screens move together and stay as they are to each other.
fn moves(outputs: &[KscreenOutput], name: &str, (x, y): (i32, i32)) -> Vec<String> {
    let shift = (x.saturating_neg().max(0), y.saturating_neg().max(0));
    outputs
        .iter()
        .filter(|o| o.name == name || (shift != (0, 0) && output_ready_for_layout(o)))
        .map(|o| {
            let (at_x, at_y) = if o.name == name { (x, y) } else { (o.x, o.y) };
            let (to_x, to_y) = (at_x.saturating_add(shift.0), at_y.saturating_add(shift.1));
            format!("output.{}.position.{to_x},{to_y}", o.name)
        })
        .collect()
}

fn read_place(memory: &Path) -> Option<(i32, i32)> {
    let text = std::fs::read_to_string(memory).ok()?;
    let (x, y) = text.trim().split_once(',')?;
    Some((x.parse().ok()?, y.parse().ok()?))
}

fn write_place(memory: &Path, (x, y): (i32, i32)) -> io::Result<()> {
    if let Some(dir) = memory.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(memory, format!("{x},{y}\n"))
}

fn covers_another(outputs: &[KscreenOutput], name: &str) -> bool {
    let Some(ours) = outputs.iter().find(|o| o.name == name) else {
        return false;
    };
    outputs
        .iter()
        .filter(|o| o.name != name && output_ready_for_layout(o))
        .any(|other| rects_overlap(ours, other))
}

#[cfg(all(test, unix))]
mod tests {
    use std::path::PathBuf;
    use std::time::Instant;

    use serde_json::{json, Value};

    use super::*;

    /// Answers `-j` with the list in `before`, from the call named in `appears`
    /// on with `after`, and once something was unmirrored with `unmirrored`.
    /// Notes down what it is asked to change.
    const STUB: &str = r#"
dir=$(dirname "$0")
if [ "$1" != "-j" ]; then echo "$@" >> "$dir/applied"; exit 0; fi
echo >> "$dir/calls"
if grep -q mirror.none "$dir/applied" 2>/dev/null; then cat "$dir/unmirrored"
elif [ "$(wc -l < "$dir/calls")" -ge "$(cat "$dir/appears")" ]; then cat "$dir/after"
else cat "$dir/before"
fi
"#;

    /// Name, left edge and the output it mirrors, each 1920x1080 and on.
    type Shown = (&'static str, i32, i64);
    const LAPTOP: Shown = ("eDP-1", 0, 0);
    /// A real monitor whose name looks like one of ours.
    const MONITOR: Shown = ("DVI-D-1", 0, 0);
    const OURS: Shown = ("DVI-I-1", 0, 0);

    fn listing(shown: &[Shown]) -> String {
        let outputs: Vec<_> = (1..)
            .zip(shown)
            .map(|(id, (name, x, mirrors))| {
                json!({
                    "id": id, "name": name, "enabled": true, "connected": true,
                    "priority": id, "replicationSource": mirrors,
                    "pos": {"x": x, "y": 0}, "size": {"width": 1920, "height": 1080},
                })
            })
            .collect();
        json!({ "outputs": outputs }).to_string()
    }

    struct Desktop {
        dir: PathBuf,
        kscreen: Kscreen,
        before: HashSet<String>,
    }

    impl Desktop {
        /// The new list is shown from the third question on.
        fn new(name: &str, before: &[Shown], after: &[Shown]) -> Self {
            let dir =
                std::env::temp_dir().join(format!("wbeam-kscreen-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let unmirrored: Vec<Shown> = after.iter().map(|(n, x, _)| (*n, *x, 0)).collect();
            for (file, text) in [
                ("kscreen-doctor", STUB.to_string()),
                ("before", listing(before)),
                ("after", listing(after)),
                ("unmirrored", listing(&unmirrored)),
                ("appears", "3".to_string()),
            ] {
                std::fs::write(dir.join(file), text).unwrap();
            }
            // Through sh: a file written a moment ago may not start by itself.
            let kscreen = Kscreen {
                command: vec!["sh".into(), dir.join("kscreen-doctor").into()],
                time_limit: Duration::from_secs(5),
                turn: Arc::default(),
                keepers: Default::default(),
                look_every: Duration::from_millis(100),
                settle_every: Duration::from_millis(30),
            };
            let before = before.iter().map(|(name, ..)| name.to_string()).collect();
            Self {
                dir,
                kscreen,
                before,
            }
        }

        /// What a start does, and what it changed.
        async fn start(&self, arrange: Arrange) -> (Option<String>, Vec<String>) {
            let wait = Duration::from_millis(1_500);
            let new = self.kscreen.wait_for_new_output(&self.before, wait).await;
            if let Some(name) = &new {
                self.kscreen.arrange(name, arrange).await.unwrap();
            }
            let applied = std::fs::read_to_string(self.dir.join("applied")).unwrap_or_default();
            std::fs::remove_dir_all(&self.dir).unwrap();
            (new, applied.lines().map(str::to_string).collect())
        }
    }

    /// Keeps our display until the list no longer has it, and says what it
    /// changed. After a moment the user has it where `moved` says, then it is gone.
    async fn kept(
        desktop: Desktop,
        main_screen: bool,
        memory: &std::path::Path,
        moved: &[Shown],
    ) -> Vec<String> {
        std::fs::write(desktop.dir.join("appears"), "1").unwrap();
        let after = desktop.dir.join("after");
        let (later, gone) = (listing(moved), listing(&[LAPTOP]));
        let user = tokio::spawn(async move {
            // Long after the display is arranged, also on a busy computer: each look
            // at the desktop starts a program.
            tokio::time::sleep(Duration::from_millis(1_500)).await;
            std::fs::write(&after, later).unwrap();
            tokio::time::sleep(Duration::from_millis(600)).await;
            std::fs::write(&after, gone).unwrap();
        });
        let keeping = desktop.kscreen.keep_own_display(
            "Virtual-waybeam-7",
            main_screen,
            Some(memory),
            Duration::from_secs(1),
        );
        tokio::time::timeout(Duration::from_secs(10), keeping)
            .await
            .expect("still keeping a display that is gone");
        user.await.unwrap();
        let applied = std::fs::read_to_string(desktop.dir.join("applied")).unwrap_or_default();
        std::fs::remove_dir_all(&desktop.dir).unwrap();
        applied.lines().map(str::to_string).collect()
    }

    #[tokio::test]
    async fn the_kde_display_returns_to_where_the_user_had_it() {
        let right = ("Virtual-waybeam-7", 1920, 0);
        let left = ("Virtual-waybeam-7", -1920, 0);
        let memory = std::env::temp_dir().join(format!("wbeam-kde-place-{}", std::process::id()));
        let _ = std::fs::remove_file(&memory);

        // Nothing to return to; the user moves it to the left.
        let desktop = Desktop::new("keep-first", &[LAPTOP], &[LAPTOP, right]);
        assert_eq!(kept(desktop, false, &memory, &[LAPTOP, left]).await, [""; 0]);
        assert_eq!(std::fs::read_to_string(&memory).unwrap(), "-1920,0\n");

        // The next start puts it back there and makes it the main screen. This
        // desktop never does it, so it is told again, but not for ever.
        let desktop = Desktop::new("keep-again", &[LAPTOP], &[LAPTOP, right]);
        let mut applied = kept(desktop, true, &memory, &[LAPTOP, left]).await;
        assert!((2..=TELL_AT_MOST as usize).contains(&applied.len()), "{applied:?}");
        applied.dedup();
        // KWin refuses a place left of zero, so the laptop's screen moves over.
        assert_eq!(
            applied,
            ["output.eDP-1.position.1920,0 output.Virtual-waybeam-7.position.0,0 \
              output.Virtual-waybeam-7.priority.1"]
        );
        std::fs::remove_file(&memory).unwrap();
    }

    #[tokio::test]
    async fn kwin_is_told_again_until_the_main_screen_stays() {
        let ours = ("Virtual-waybeam-7", 1920, 0);
        let desktop = Desktop::new("undone", &[LAPTOP], &[LAPTOP, ours]);
        // KWin undoes the first command and keeps the second.
        std::fs::write(
            desktop.dir.join("kscreen-doctor"),
            r#"
dir=$(dirname "$0")
if [ "$1" != "-j" ]; then echo "$@" >> "$dir/applied"; exit 0; fi
if [ "$(cat "$dir/applied" 2>/dev/null | wc -l)" -ge 2 ]; then cat "$dir/main"; else cat "$dir/after"; fi
"#,
        )
        .unwrap();
        // The first in the list has priority 1.
        std::fs::write(desktop.dir.join("main"), listing(&[ours, LAPTOP])).unwrap();
        desktop.kscreen.settle("Virtual-waybeam-7", true, None).await;
        let applied = std::fs::read_to_string(desktop.dir.join("applied")).unwrap();
        std::fs::remove_dir_all(&desktop.dir).unwrap();
        assert_eq!(applied, "output.Virtual-waybeam-7.priority.1\n".repeat(2));
    }

    #[test]
    fn a_remembered_place_never_covers_another_screen() {
        let ours = ("Virtual-waybeam-7", 3840, 0);
        let monitor = ("DVI-D-1", 1920, 0);
        let outputs = parse_outputs(listing(&[LAPTOP, monitor, ours]).as_bytes()).unwrap();
        assert_eq!(back_to(&outputs, "Virtual-waybeam-7", (1920, 0)), None);
        assert_eq!(back_to(&outputs, "Virtual-waybeam-7", (0, 1080)), Some((0, 1080)));
    }

    #[tokio::test]
    async fn another_start_does_not_take_the_kde_display_for_its_own() {
        let desktop = Desktop::new("not-theirs", &[LAPTOP], &[LAPTOP, ("Virtual-waybeam-7", 0, 0)]);
        assert_eq!(desktop.start(Arrange::Mirror).await, (None, Vec::new()));
    }

    #[test]
    fn a_scaled_display_takes_up_its_scaled_size() {
        // A 2560x1600 panel at 160 % ends at 1600, where the new display is.
        for (scale, edge) in [(json!(1.6), 1600), (json!(1.5), 1707), (json!(0), 2560)] {
            let output = |id: i64, name: &str, x: i32, scale: &Value| {
                json!({
                    "id": id, "name": name, "enabled": true, "connected": true,
                    "priority": id, "replicationSource": 0, "scale": scale,
                    "pos": {"x": x, "y": 0}, "size": {"width": 2560, "height": 1600},
                })
            };
            let listing = json!({"outputs": [
                output(1, "eDP-1", 0, &scale),
                output(2, "DVI-I-1", edge, &json!(1)),
            ]});
            let outputs = parse_outputs(listing.to_string().as_bytes()).unwrap();
            assert_eq!((outputs[0].width, outputs[0].height > 0), (edge, true), "{scale}");
            assert!(!covers_another(&outputs, "DVI-I-1"), "{scale}");
            assert!(build_virtual_extend_commands(&outputs, None).is_empty(), "{scale}");
        }
    }

    #[tokio::test]
    async fn without_kde_nothing_waits_for_the_turn() {
        let desktop = Desktop::new("no-kde", &[LAPTOP], &[LAPTOP]);
        let turn = desktop.kscreen.before_start().await;
        assert!(turn.is_some());
        std::fs::write(desktop.dir.join("kscreen-doctor"), "exit 1\n").unwrap();
        let asked = tokio::time::timeout(Duration::from_secs(2), desktop.kscreen.before_start());
        assert!(asked.await.expect("waited for the turn").is_none());
        std::fs::remove_dir_all(&desktop.dir).unwrap();
    }

    #[tokio::test]
    async fn only_the_new_display_is_unmirrored_and_placed() {
        let monitor = ("DVI-D-1", 1920, 0);
        let desktop = Desktop::new(
            "new",
            &[LAPTOP, monitor],
            &[LAPTOP, monitor, ("DVI-I-1", 0, 1)],
        );
        let (new, applied) = desktop.start(Arrange::Extend).await;
        assert_eq!(new.as_deref(), Some("DVI-I-1"));
        assert_eq!(
            applied,
            [
                "output.DVI-I-1.mirror.none",
                "output.DVI-I-1.position.3840,0"
            ]
        );
    }

    #[tokio::test]
    async fn a_mirror_is_asked_for_the_new_display_only() {
        let desktop = Desktop::new("mirror", &[LAPTOP, MONITOR], &[LAPTOP, MONITOR, OURS]);
        let (_, applied) = desktop.start(Arrange::Mirror).await;
        assert_eq!(applied, ["output.DVI-I-1.replicationSource.1"]);
    }

    #[tokio::test]
    async fn a_shared_screen_moves_only_when_it_covers_another() {
        let apart = ("Virtual-wbeam", 1920, 0);
        let desktop = Desktop::new("apart", &[LAPTOP], &[LAPTOP, apart]);
        assert_eq!(desktop.start(Arrange::Uncover).await.1, [""; 0]);

        let covering = ("Virtual-wbeam", 100, 0);
        let desktop = Desktop::new("covering", &[LAPTOP], &[LAPTOP, covering]);
        assert_eq!(
            desktop.start(Arrange::Uncover).await.1,
            ["output.Virtual-wbeam.position.1920,0"]
        );
    }

    #[tokio::test]
    async fn nothing_changes_when_it_is_unclear_which_display_is_new() {
        for (name, before, after) in [
            ("none", &[LAPTOP, MONITOR][..], &[LAPTOP, MONITOR][..]),
            ("two", &[LAPTOP], &[LAPTOP, OURS, ("DVI-I-2", 0, 0)]),
            // Plugged in by the user while the stream starts.
            ("hdmi", &[LAPTOP], &[LAPTOP, ("HDMI-A-1", 0, 0)]),
        ] {
            let desktop = Desktop::new(name, before, after);
            let (new, applied) = desktop.start(Arrange::Extend).await;
            assert_eq!((new, applied), (None, Vec::new()), "{name}");
        }
    }

    #[tokio::test]
    async fn a_kscreen_doctor_that_hangs_is_stopped() {
        let mut desktop = Desktop::new("hangs", &[], &[]);
        std::fs::write(
            desktop.dir.join("kscreen-doctor"),
            "echo $$ > \"$(dirname \"$0\")/pid\"\nexec sleep 20\n",
        )
        .unwrap();
        desktop.kscreen.time_limit = Duration::from_millis(500);
        let asked = Instant::now();
        let error = desktop.kscreen.outputs().await.unwrap_err();
        assert!(asked.elapsed() < Duration::from_secs(5));
        assert_eq!(error.kind(), ErrorKind::TimedOut);

        let pid = std::fs::read_to_string(desktop.dir.join("pid")).unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let state = std::fs::read_to_string(format!("/proc/{}/stat", pid.trim()));
        // Gone, or dead and not yet collected.
        assert!(
            state.map_or(true, |stat| stat.contains(") Z ")),
            "still running"
        );
        std::fs::remove_dir_all(&desktop.dir).unwrap();
    }
}
