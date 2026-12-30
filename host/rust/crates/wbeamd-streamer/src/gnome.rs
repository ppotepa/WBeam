//! The displays of a GNOME desktop, through Mutter's D-Bus interface.
//!
//! Used to find the display that the device shows, to make it the main screen
//! when the user wants that, to keep its place on the desktop where GNOME can't,
//! and to know where on the desktop it is.

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use ashpd::zbus::export::futures_util::StreamExt;
use ashpd::zbus::zvariant::{OwnedValue, Value};
use ashpd::zbus::{Connection, Proxy};

const SERVICE: &str = "org.gnome.Mutter.DisplayConfig";
const PATH: &str = "/org/gnome/Mutter/DisplayConfig";
/// Until the next change of displays, not saved for later.
const TEMPORARY: u32 = 1;
/// Another change can come in between, so one failure is not the end.
const MAIN_SCREEN_ATTEMPTS: u32 = 3;
const ANSWER_WITHIN: Duration = Duration::from_secs(3);
const ASK_AGAIN_AFTER: Duration = Duration::from_secs(2);
/// The vendor of the displays that GNOME itself adds for a screencast.
const VIRTUAL_VENDOR: &str = "MetaVendor";
/// Our EVDI displays, see the EDID.
const OUR_VENDOR: &str = "WAM";

type Properties = HashMap<String, OwnedValue>;
type Spec = (String, String, String, String);
type Mode = (String, i32, i32, f64, f64, Vec<f64>, Properties);
type State = (
    u32,
    Vec<(Spec, Vec<Mode>, Properties)>,
    Vec<(i32, i32, f64, u32, bool, Vec<Spec>, Properties)>,
    Properties,
);
type NewProperties<'a> = HashMap<&'a str, Value<'a>>;
type NewMonitor<'a> = (&'a str, &'a str, NewProperties<'a>);
type NewScreen<'a> = (i32, i32, f64, u32, bool, Vec<NewMonitor<'a>>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Monitor {
    /// Such as DP-1. Not known before the display appears.
    connector: Option<String>,
    /// Vendor, product and serial.
    pub name: [String; 3],
    /// Found by the connector alone: for input from GNOME's own session, which
    /// needs no tie to the display by name.
    by_connector: bool,
}

impl Monitor {
    /// The one that EVDI adds, named by our EDID.
    pub(crate) fn ours(display_id: u32) -> Self {
        let name = [OUR_VENDOR.to_string(), "WayBeam".to_string(), format!("0x{display_id:08x}")];
        Self { connector: None, name, by_connector: false }
    }

    /// Such as DP-1.
    pub(crate) fn connector(&self) -> Option<&str> {
        self.connector.as_deref()
    }

    fn exactly((connector, vendor, product, serial): &Spec) -> Self {
        let name = [vendor.clone(), product.clone(), serial.clone()];
        Self { connector: Some(connector.clone()), name, by_connector: true }
    }

    fn has_name(&self) -> bool {
        self.name.iter().all(|part| part.as_str() != UNKNOWN)
    }

    fn is(&self, (connector, vendor, product, serial): &Spec) -> bool {
        self.connector.as_ref().is_none_or(|wanted| wanted == connector)
            && self.name == [vendor.as_str(), product.as_str(), serial.as_str()]
    }
}

/// Where the display is now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Placement {
    /// A quiet corner of it, on a scale of 0 to 65535 across the whole desktop.
    /// `None` when there is no other display.
    pub corner: Option<(u16, u16)>,
    /// Its first and last pixel, as shares of the whole desktop.
    pub from: (f64, f64),
    pub to: (f64, f64),
    pub pixels: (u32, u32),
    /// Its size in the units of the desktop, which are pixels or those divided
    /// by the scale.
    pub size: (f64, f64),
    /// How the desktop turns it: 0 to 3 are quarter turns, 4 to 7 the same mirrored.
    pub turn: u32,
}

impl Placement {
    /// For input of GNOME's own session, which counts from the display's own
    /// corner and as the user sees the picture.
    pub(crate) fn within(self) -> Self {
        Self {
            corner: self.corner.map(|_| (65_400, 65_400)),
            from: (0.0, 0.0),
            to: (1.0, 1.0),
            turn: 0,
            ..self
        }
    }
}

/// `None` while the desktop does not show it.
pub(crate) type SharedPlacement = Arc<Mutex<Option<Placement>>>;

#[derive(Debug)]
struct Screen {
    position: (i32, i32),
    scale: f64,
    transform: u32,
    main: bool,
    monitors: Vec<Spec>,
    /// The current mode of each monitor.
    modes: Vec<String>,
    /// What each monitor would lose if a request did not repeat it.
    kept: Vec<Vec<(&'static str, Kept)>>,
    /// As shown, so already turned.
    pixels: (u32, u32),
    /// In the units of `position`.
    size: (f64, f64),
    /// The scales that GNOME offers for the current mode.
    scales: Vec<f64>,
}

impl Screen {
    fn shows(&self, monitor: &Monitor) -> bool {
        self.monitors.iter().any(|spec| monitor.is(spec))
    }

    /// Its name in the file of `Layout::places`.
    fn key(&self, ours: &Monitor) -> &str {
        match self.monitors.first() {
            Some(spec) if !self.shows(ours) => &spec.0,
            _ => "self",
        }
    }
}

/// What GNOME says about a display that does not name itself, as in some virtual
/// machines and behind some adapters. It never ties a touch screen to one.
const UNKNOWN: &str = "unknown";

fn has_name((_, vendor, product, serial): &Spec) -> bool {
    [vendor, product, serial].iter().all(|part| *part != UNKNOWN)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kept {
    Flag(bool),
    Number(u32),
}

impl Kept {
    fn value(self) -> Value<'static> {
        match self {
            Kept::Flag(flag) => Value::from(flag),
            Kept::Number(number) => Value::from(number),
        }
    }
}

fn kept_properties(known: &Properties) -> Vec<(&'static str, Kept)> {
    let number = |name: &str| known.get(name).and_then(|value| u32::try_from(value).ok());
    let mut kept = Vec::new();
    if is_set(known, "is-underscanning") {
        kept.push(("underscanning", Kept::Flag(true)));
    }
    // HDR and the range of colours, on newer versions.
    for name in ["color-mode", "rgb-range"] {
        kept.extend(number(name).map(|value| (name, Kept::Number(value))));
    }
    kept
}

fn is_set(properties: &Properties, name: &str) -> bool {
    properties.get(name).and_then(|value| bool::try_from(value).ok()) == Some(true)
}

/// A line of the file of `Layout::places`.
#[derive(Clone, Copy)]
struct Saved {
    position: (i32, i32),
    scale: f64,
    transform: u32,
    size_of_text: Option<SizeOfText>,
}

/// How the saved scale of our display came to be.
#[derive(Clone, Copy)]
enum SizeOfText {
    /// Chosen by us from the device's own size of text.
    Automatic,
    /// Another one, chosen by the user while the device's was this.
    Beside(f64),
}

fn parse_places(places: &str) -> HashMap<&str, Saved> {
    let line = |line| {
        let mut parts = str::split(line, ' ');
        let key = parts.next()?;
        let position = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
        let scale = parts.next()?.parse().ok()?;
        let transform = parts.next()?.parse().ok()?;
        let size_of_text = match parts.next() {
            Some("auto") => Some(SizeOfText::Automatic),
            other => other.and_then(|part| part.parse().ok()).map(SizeOfText::Beside),
        };
        Some((key, Saved { position, scale, transform, size_of_text }))
    };
    places.lines().filter_map(line).collect()
}

/// The offered scale for text about as large as `wanted` makes it: the largest
/// that does not enlarge more. Where that leaves the text much smaller, as with
/// a GNOME that offers only 1 and 2, the next one if it is not much too large.
fn best_scale(scales: &[f64], wanted: f64) -> Option<f64> {
    // GNOME's scales are a little off the round numbers.
    let offered = || scales.iter().copied().filter(|scale| *scale >= 0.99);
    let below = offered().filter(|scale| *scale <= wanted + 0.01).reduce(f64::max);
    let above = offered().filter(|scale| *scale > wanted + 0.01).reduce(f64::min);
    let much_smaller = below.is_none_or(|scale| scale < wanted * 0.67);
    above.filter(|scale| much_smaller && *scale <= wanted * 1.25).or(below)
}

/// The offered scale closest to `wanted`, or `wanted` if none are told.
fn nearest(scales: &[f64], wanted: f64) -> f64 {
    let off = |scale: &f64| (scale - wanted).abs();
    let offered = scales.iter().filter(|scale| **scale >= 0.99);
    offered.copied().min_by(|a, b| off(a).total_cmp(&off(b))).unwrap_or(wanted)
}

/// The scale for our display. `wanted` makes its text as large as the device's
/// own; a scale that the user chose instead keeps its proportion to that.
fn scale_for(screen: &Screen, saved: Option<&Saved>, wanted: Option<f64>) -> f64 {
    let automatic = || wanted.and_then(|wanted| best_scale(&screen.scales, wanted));
    let Some(saved) = saved else {
        return automatic().unwrap_or(screen.scale);
    };
    match saved.size_of_text {
        Some(SizeOfText::Automatic) => automatic(),
        Some(SizeOfText::Beside(then)) => {
            let grown = wanted.map_or(1.0, |now| now / then);
            Some(nearest(&screen.scales, saved.scale * grown))
        }
        // Kept by a version that left every display at 1: nobody's choice.
        None if saved.scale == 1.0 => automatic(),
        None => None,
    }
    .unwrap_or_else(|| nearest(&screen.scales, saved.scale))
}

#[derive(Debug)]
struct Layout {
    serial: u32,
    screens: Vec<Screen>,
    /// Positions count pixels, whatever the scale.
    in_pixels: bool,
    /// False if there is a screen that we could not read. A request without it
    /// would switch it off.
    complete: bool,
    /// Only when a request may name it.
    mode: Option<u32>,
    /// Such as VR headsets, which are not part of the desktop.
    leased: Vec<String>,
    /// Every display that is there, switched on or not.
    plugged_in: Vec<Spec>,
    switched_on: Vec<Spec>,
}

impl Layout {
    fn from_state((serial, monitors, screens, properties): State) -> Self {
        let mode_of = |spec: &Spec| {
            let (_, modes, _) = monitors.iter().find(|(known, _, _)| known == spec)?;
            modes.iter().find(|mode| is_set(&mode.6, "is-current"))
        };
        let kept_of = |spec: &Spec| {
            let known = monitors.iter().find(|(known, _, _)| known == spec);
            known.map(|(_, _, properties)| kept_properties(properties)).unwrap_or_default()
        };
        // 2: positions count pixels, whatever the scale.
        let mode = properties.get("layout-mode").and_then(|value| u32::try_from(value).ok());
        let in_pixels = mode == Some(2);
        let count = screens.len();
        let mut switched_on: Vec<Spec> = screens.iter().flat_map(|screen| screen.5.clone()).collect();
        switched_on.sort();
        let screens: Vec<Screen> = screens
            .into_iter()
            .filter_map(|(x, y, scale, transform, main, specs, _)| {
                let modes: Vec<&Mode> = specs.iter().map(mode_of).collect::<Option<_>>()?;
                let first = modes.first()?;
                let (width, height) = (u32::try_from(first.1).ok()?, u32::try_from(first.2).ok()?);
                // Odd numbers are turned by 90 or 270 degrees.
                let pixels = if transform % 2 == 1 { (height, width) } else { (width, height) };
                let unit = if in_pixels || scale <= 0.0 { 1.0 } else { scale };
                Some(Screen {
                    position: (x, y),
                    scale,
                    transform,
                    main,
                    modes: modes.iter().map(|mode| mode.0.clone()).collect(),
                    kept: specs.iter().map(kept_of).collect(),
                    monitors: specs,
                    pixels,
                    size: (f64::from(pixels.0) / unit, f64::from(pixels.1) / unit),
                    scales: first.5.clone(),
                })
            })
            .collect();
        Self {
            switched_on,
            serial,
            complete: screens.len() == count,
            screens,
            in_pixels,
            mode: mode.filter(|_| is_set(&properties, "supports-changing-layout-mode")),
            plugged_in: {
                let mut specs: Vec<Spec> = monitors.iter().map(|(spec, _, _)| spec.clone()).collect();
                specs.sort();
                specs
            },
            leased: monitors
                .iter()
                .filter(|(_, _, properties)| is_set(properties, "is-for-lease"))
                .map(|(spec, _, _)| spec.0.clone())
                .collect(),
        }
    }

    fn find(&self, monitor: &Monitor) -> Option<&Screen> {
        if monitor.by_connector {
            return self.screens.iter().find(|screen| screen.shows(monitor));
        }
        // GNOME ties a touch screen to a display by the name alone.
        let same = Monitor { connector: None, name: monitor.name.clone(), by_connector: false };
        if self.screens.iter().filter(|screen| screen.shows(&same)).count() > 1 {
            return None;
        }
        // Touches of an untied screen cover the whole desktop. That is right
        // only if there is nothing else on it.
        if !monitor.has_name() && self.screens.len() > 1 {
            return None;
        }
        self.screens.iter().find(|screen| screen.shows(monitor))
    }

    fn placement(&self, screen: &Screen) -> Placement {
        let tied = screen.monitors.iter().all(has_name);
        let end = |of: fn(&Screen) -> f64| self.screens.iter().map(of).fold(1.0, f64::max);
        let right = end(|s| f64::from(s.position.0) + s.size.0);
        let bottom = end(|s| f64::from(s.position.1) + s.size.1);
        // A little inside, so that rounding does not end on the next display.
        let share = |start: i32, length: f64, whole: f64| {
            ((f64::from(start) + length - 3.0) / whole * 65_536.0).clamp(0.0, 65_535.0) as u16
        };
        let corner = (
            share(screen.position.0, screen.size.0, right),
            share(screen.position.1, screen.size.1, bottom),
        );
        let left = (f64::from(screen.position.0), f64::from(screen.position.1));
        Placement {
            corner: (self.screens.len() > 1).then_some(corner),
            from: (left.0 / right, left.1 / bottom),
            to: (
                (left.0 + screen.size.0 - 1.0) / right,
                (left.1 + screen.size.1 - 1.0) / bottom,
            ),
            pixels: screen.pixels,
            size: screen.size,
            // GNOME turns the touches only for the display that they are tied to.
            turn: if tied { screen.transform } else { 0 },
        }
    }

    /// The same displays, but this one has the top bar and the app menu.
    fn with_main(&self, wanted: &Monitor) -> Vec<NewScreen<'_>> {
        self.request(|screen| {
            let (x, y) = screen.position;
            (x, y, screen.scale, screen.transform, screen.shows(wanted))
        })
    }

    /// The same monitors, with each screen placed as `place` says.
    fn request(
        &self,
        place: impl Fn(&Screen) -> (i32, i32, f64, u32, bool),
    ) -> Vec<NewScreen<'_>> {
        self.screens
            .iter()
            .map(|screen| {
                let monitors = screen
                    .monitors
                    .iter()
                    .zip(&screen.modes)
                    .zip(&screen.kept)
                    .map(|((spec, mode), kept)| {
                        let kept = kept.iter().map(|(name, value)| (*name, value.value())).collect();
                        (spec.0.as_str(), mode.as_str(), kept)
                    })
                    .collect();
                let (x, y, scale, transform, main) = place(screen);
                (x, y, scale, transform, main, monitors)
            })
            .collect()
    }

    /// Where every screen is, to restore it at the next start. Ours is `self`,
    /// as its connector changes with every start.
    fn places(&self, monitor: &Monitor, wanted: Option<f64>) -> Option<String> {
        self.find(monitor)?;
        let lines = self.screens.iter().map(|screen| {
            let key = screen.key(monitor);
            let (x, y) = screen.position;
            let ours = |scale: f64| (scale - screen.scale).abs() < 0.001;
            let text = match wanted.filter(|_| screen.shows(monitor)) {
                Some(wanted) if best_scale(&screen.scales, wanted).is_some_and(ours) => {
                    " auto".to_string()
                }
                Some(wanted) => format!(" {wanted}"),
                None => String::new(),
            };
            format!("{key} {x} {y} {} {}{text}\n", screen.scale, screen.transform)
        });
        Some(lines.collect())
    }

    /// Our display as `places` found it and the device wants it, and as the main
    /// screen if `main`, in one change. Its place and turn come back only with
    /// the same other screens, and if `place` asks for them. None if nothing
    /// differs.
    fn arranged(
        &self, monitor: &Monitor, places: &str, wanted: Option<f64>, main: bool, place: bool,
    ) -> Option<Vec<NewScreen<'_>>> {
        let ours = self.find(monitor)?;
        let saved = parse_places(places);
        let same = place
            && saved.len() == self.screens.len()
            && self.screens.iter().all(|screen| saved.contains_key(screen.key(monitor)));
        let back = |screen: &Screen| saved.get(screen.key(monitor)).filter(|_| same);
        let scale = scale_for(ours, saved.get("self"), wanted);
        let transform = back(ours).map_or(ours.transform, |saved| saved.transform);
        let at = back(ours).map_or(ours.position, |saved| saved.position);
        // As large as it will be on the desktop.
        let (mut width, mut height) = ours.pixels;
        if transform % 2 != ours.transform % 2 {
            std::mem::swap(&mut width, &mut height);
        }
        let unit = if self.in_pixels { 1.0 } else { scale };
        let logical = |pixels: u32| (f64::from(pixels) / unit).round() as i32;
        let size = (logical(width), logical(height));
        // Screens right of ours, or below it, stay against it.
        let others: Vec<(&Screen, (i32, i32))> = self
            .screens
            .iter()
            .filter(|screen| !screen.shows(monitor))
            .map(|screen| (screen, back(screen).map_or(screen.position, |saved| saved.position)))
            .collect();
        let right = others.iter().map(|(_, other)| other.0).min().filter(|left| *left > at.0);
        let right = right.filter(|_| others.iter().all(|(_, other)| other.1 < at.1 + size.1));
        let below = others.iter().map(|(_, other)| other.1).min().filter(|top| *top > at.1);
        let below = below.filter(|_| others.iter().all(|(_, other)| other.0 < at.0 + size.0));
        let shift = (
            right.map_or(0, |left| at.0 + size.0 - left),
            below.map_or(0, |top| at.1 + size.1 - top),
        );
        let placed = |screen: &Screen| {
            let (x, y) = back(screen).map_or(screen.position, |saved| saved.position);
            let main = if main { screen.shows(monitor) } else { screen.main };
            if screen.shows(monitor) {
                (x, y, scale, transform, main)
            } else {
                (x + shift.0, y + shift.1, screen.scale, screen.transform, main)
            }
        };
        let differs = |screen: &Screen| {
            let (x, y, scale, transform, main) = placed(screen);
            screen.position != (x, y)
                || (screen.scale - scale).abs() > 0.001
                || (screen.transform, screen.main) != (transform, main)
        };
        self.screens.iter().any(differs).then(|| self.request(placed))
    }

    /// The display that GNOME added for our stream: it was not there `before`.
    fn new_display(&self, before: &[String], size: (u32, u32)) -> Option<Monitor> {
        self.screens
            .iter()
            .filter(|screen| screen.pixels == size)
            .flat_map(|screen| &screen.monitors)
            .find(|spec| spec.1 == VIRTUAL_VENDOR && !before.contains(&spec.0))
            .map(|spec| Monitor::exactly(spec))
    }

    fn at_connector(&self, connector: &str) -> Option<Monitor> {
        let mut specs = self.screens.iter().flat_map(|screen| &screen.monitors);
        specs.find(|spec| spec.0 == connector).map(Monitor::exactly)
    }

    /// The main screen, or another real one if that is a display of a device.
    fn main_monitor(&self) -> Option<Monitor> {
        let real = |screen: &&Screen| {
            screen.monitors.iter().all(|spec| spec.1 != VIRTUAL_VENDOR && spec.1 != OUR_VENDOR)
        };
        let screen = self
            .screens
            .iter()
            .filter(real)
            .max_by_key(|screen| screen.main)
            .or_else(|| self.screens.iter().find(|screen| screen.main))?;
        screen.monitors.first().map(Monitor::exactly)
    }

    fn global_properties(&self) -> NewProperties<'_> {
        let mut properties = HashMap::new();
        if let Some(mode) = self.mode {
            properties.insert("layout-mode", Value::from(mode));
        }
        if !self.leased.is_empty() {
            properties.insert("monitors-for-lease", Value::from(self.leased.clone()));
        }
        properties
    }

    fn monitor_at(&self, position: (i32, i32)) -> Result<Monitor> {
        let screen = self
            .screens
            .iter()
            .find(|screen| screen.position == position)
            .context("the shared screen is not among the desktop's displays")?;
        let (connector, vendor, product, serial) =
            screen.monitors.first().context("the shared screen has no monitor")?.clone();
        let name = [vendor, product, serial];
        let monitor = Monitor { connector: Some(connector), name, by_connector: false };
        if self.find(&monitor).is_none() {
            bail!("GNOME can't tell this display from the others by name, so touch could reach the wrong one");
        }
        Ok(monitor)
    }
}

async fn display_config(connection: &Connection) -> Result<Proxy<'static>> {
    Proxy::new(connection, SERVICE, PATH, SERVICE).await.context("cannot reach GNOME's displays")
}

async fn read_layout(proxy: &Proxy<'_>) -> Result<Layout> {
    let state: State =
        proxy.call("GetCurrentState", &()).await.context("cannot read GNOME's displays")?;
    Ok(Layout::from_state(state))
}

async fn current_layout() -> Result<Layout> {
    let ask = async {
        let connection = Connection::session().await?;
        read_layout(&display_config(&connection).await?).await
    };
    tokio::time::timeout(ANSWER_WITHIN, ask).await.context("GNOME does not answer")?
}

/// Fails on other desktops. Asks GNOME itself: a service that started before
/// the desktop does not have its environment variables.
pub(crate) async fn check() -> Result<()> {
    current_layout().await.map(|_| ())
}

/// The display whose left upper corner is here.
pub(crate) async fn monitor_at(position: (i32, i32)) -> Result<Monitor> {
    current_layout().await?.monitor_at(position)
}

/// Every connector with a monitor, switched on or not.
pub(crate) async fn connectors() -> Result<Vec<String>> {
    Ok(current_layout().await?.plugged_in.into_iter().map(|spec| spec.0).collect())
}

/// The screen at this connector, or else the main one.
pub(crate) async fn mirrored_monitor(connector: Option<&str>) -> Result<Monitor> {
    let layout = current_layout().await?;
    match connector {
        Some(connector) => layout.at_connector(connector).with_context(|| {
            format!("There is no screen {connector}. Choose one that GNOME's settings show.")
        }),
        None => layout.main_monitor().context("GNOME shows no screen that could be mirrored"),
    }
}

/// The display that `follow` looks for.
pub(crate) enum Target {
    Known(Monitor),
    /// The one that GNOME adds for our stream. `lock` keeps another streamer
    /// from adding one of the same size until this one is known.
    New { before: Vec<String>, size: (u32, u32), lock: Option<File> },
}

/// Called once, as soon as the display is there.
type Found = Box<dyn FnOnce(Placement, &Monitor) + Send>;

pub(crate) struct Follow {
    pub target: Target,
    /// Moves the top bar there, once: later the user may move it back, and then
    /// this is called.
    pub main_screen: Option<Box<dyn FnMut() + Send>>,
    /// Where to keep the place of a display that GNOME can't remember.
    pub memory: Option<PathBuf>,
    /// The scale at which its text is as large as the device's own.
    pub scale: Option<f64>,
    pub found: Option<Found>,
}

/// Keeps the placement of the display up to date until the program ends.
pub(crate) fn follow(mut job: Follow) -> SharedPlacement {
    let placement = SharedPlacement::default();
    let shared = Arc::clone(&placement);
    thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(runtime) => runtime,
            Err(err) => return eprintln!("[wbeam-display] cannot start a runtime: {err}"),
        };
        let mut attempts = if job.main_screen.is_some() { MAIN_SCREEN_ATTEMPTS } else { 0 };
        let mut last_error = String::new();
        loop {
            let result = runtime.block_on(watch(&mut job, &mut attempts, &shared));
            // Touches wait until GNOME answers again.
            set(&shared, None);
            let error = result.err().map(|err| format!("{err:#}")).unwrap_or_default();
            if error != last_error {
                eprintln!("[wbeam-display] {error}");
                last_error = error;
            }
            thread::sleep(ASK_AGAIN_AFTER);
        }
    });
    placement
}

fn set(shared: &SharedPlacement, value: Option<Placement>) {
    *shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = value;
}

/// Notices that the user took the main screen away from our display.
#[derive(Default)]
struct MainScreen {
    /// The displays plugged in, and those switched on, when ours was last seen
    /// as the main one.
    ours_among: Option<(Vec<Spec>, Vec<Spec>)>,
}

impl MainScreen {
    /// True once, when ours was the main screen and no longer is. A desktop also
    /// moves it when a display comes or goes, ours included, or is switched off
    /// or on, as with a laptop's lid: that is no choice of the user.
    fn moved_away(&mut self, layout: &Layout, monitor: &Monitor) -> bool {
        match layout.find(monitor) {
            Some(screen) if screen.main => {
                self.ours_among = Some((layout.plugged_in.clone(), layout.switched_on.clone()));
                false
            }
            Some(_) => self.ours_among.take().is_some_and(|(plugged_in, switched_on)| {
                plugged_in == layout.plugged_in && switched_on == layout.switched_on
            }),
            None => {
                self.ours_among = None;
                false
            }
        }
    }
}

/// `attempts` to make it the main screen are left.
async fn watch(job: &mut Follow, attempts: &mut u32, shared: &SharedPlacement) -> Result<()> {
    let connection = Connection::session().await?;
    let proxy = display_config(&connection).await?;
    // Before the first look, so that no change is missed.
    let mut changes = proxy.receive_signal("MonitorsChanged").await?;
    // Starts anew with each connection: a desktop that restarted may have moved it.
    let mut main_screen = MainScreen::default();
    // The size at which its place was last restored.
    let mut restored = None;
    loop {
        let layout = read_layout(&proxy).await?;
        if let Target::New { before, size, lock } = &mut job.target {
            if let Some(monitor) = layout.new_display(before, *size) {
                drop(lock.take());
                job.target = Target::Known(monitor);
            }
        }
        if let Target::Known(monitor) = &job.target {
            let screen = layout.find(monitor);
            let placement = screen.map(|screen| layout.placement(screen));
            set(shared, placement);
            if let Some(found) = placement.and_then(|placement| Some((job.found.take()?, placement))) {
                (found.0)(found.1, monitor);
            }
            if main_screen.moved_away(&layout, monitor) {
                if let Some(moved) = &mut job.main_screen {
                    moved();
                }
            }
            if let Some(screen) = screen.filter(|_| layout.complete) {
                if let Some(memory) = &job.memory {
                    if restored != Some(screen.pixels) {
                        restored = Some(screen.pixels);
                        let places = std::fs::read_to_string(memory).unwrap_or_default();
                        let main = *attempts > 0 && !screen.main;
                        if arrange(&proxy, &layout, monitor, &places, job.scale, main).await {
                            if main {
                                *attempts = 0;
                                println!("[wbeam-display] this is the main screen now");
                            }
                            // The next change shows the result.
                            if changes.next().await.is_none() {
                                return Ok(());
                            }
                            continue;
                        }
                    }
                    remember(&layout, monitor, memory, job.scale);
                }
                if *attempts > 0 {
                    *attempts -= 1;
                    if screen.main {
                        *attempts = 0;
                    } else {
                        match apply(&proxy, &layout, layout.with_main(monitor)).await {
                            Ok(()) => {
                                *attempts = 0;
                                println!("[wbeam-display] this is the main screen now");
                            }
                            Err(err) => {
                                eprintln!("[wbeam-display] cannot make it the main screen: {err}")
                            }
                        }
                    }
                }
            }
        }
        if changes.next().await.is_none() {
            return Ok(());
        }
    }
}

async fn apply(
    proxy: &Proxy<'_>,
    layout: &Layout,
    screens: Vec<NewScreen<'_>>,
) -> ashpd::zbus::Result<()> {
    let request = (layout.serial, TEMPORARY, screens, layout.global_properties());
    proxy.call("ApplyMonitorsConfig", &request).await
}

/// True when a new layout was asked for, see `Layout::arranged`.
async fn arrange(
    proxy: &Proxy<'_>, layout: &Layout, monitor: &Monitor, places: &str, wanted: Option<f64>,
    main: bool,
) -> bool {
    // The remembered places may no longer fit, as after a change of the other
    // screens' sizes: then the size and the main screen come on their own.
    for place in [true, false] {
        let Some(screens) = layout.arranged(monitor, places, wanted, main, place) else {
            break;
        };
        match apply(proxy, layout, screens).await {
            Ok(()) => return true,
            Err(err) => eprintln!("[wbeam-display] cannot put the display back where it was: {err}"),
        }
    }
    false
}

fn remember(layout: &Layout, monitor: &Monitor, memory: &Path, wanted: Option<f64>) {
    let Some(places) = layout.places(monitor, wanted) else {
        return;
    };
    if std::fs::read_to_string(memory).is_ok_and(|old| old == places) {
        return;
    }
    let written = memory
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(memory, places));
    if let Err(err) = written {
        eprintln!("[wbeam-display] cannot keep the place of the display: {err}");
    }
}

/// Where the place and the size of a device's display are kept.
pub(crate) fn memory_file(display_id: u32) -> Option<PathBuf> {
    state_file(&format!("display-{display_id}"))
}

/// `$XDG_STATE_HOME/wbeam/<name>`, or in `~/.local/state`.
pub(crate) fn state_file(name: &str) -> Option<PathBuf> {
    let absolute = |name: &str| {
        std::env::var_os(name).map(PathBuf::from).filter(|dir| dir.is_absolute())
    };
    let state = absolute("XDG_STATE_HOME").or_else(|| Some(absolute("HOME")?.join(".local/state")))?;
    Some(state.join("wbeam").join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(connector: &str, serial: &str) -> Spec {
        (connector.into(), "WAM".into(), "WayBeam".into(), serial.into())
    }

    fn mode(id: &str, width: i32, height: i32, current: bool) -> Mode {
        let properties = if current {
            HashMap::from([("is-current".to_string(), OwnedValue::from(true))])
        } else {
            HashMap::new()
        };
        (id.into(), width, height, 60.0, 1.0, vec![1.0, 1.25, 1.5, 1.75, 2.0], properties)
    }

    /// A laptop at 200 % on the left, the device on the right.
    fn state(layout_mode: u32, device_x: i32, device_serial: &str) -> State {
        let modes = |id: &str, w, h| vec![mode("other", 800, 600, false), mode(id, w, h, true)];
        (
            9,
            vec![
                (spec("eDP-1", "0x1"), modes("big", 2880, 1800), HashMap::new()),
                (spec("DVI-I-1", device_serial), modes("full", 1920, 1080), HashMap::new()),
            ],
            vec![
                (0, 0, 2.0, 0, true, vec![spec("eDP-1", "0x1")], HashMap::new()),
                (device_x, 0, 1.0, 0, false, vec![spec("DVI-I-1", device_serial)], HashMap::new()),
            ],
            HashMap::from([("layout-mode".to_string(), OwnedValue::from(layout_mode))]),
        )
    }

    #[test]
    fn the_corner_is_on_the_display_of_the_device() {
        let device = Monitor::ours(2);
        for (layout_mode, x, whole) in [(1, 1440, (3360.0, 1080.0)), (2, 2880, (4800.0, 1800.0))] {
            let layout = Layout::from_state(state(layout_mode, x, "0x00000002"));
            let placement = layout.placement(layout.find(&device).unwrap());
            assert_eq!(placement.pixels, (1920, 1080));
            let corner = placement.corner.unwrap();
            let px = f64::from(corner.0) / 65_536.0 * whole.0;
            let py = f64::from(corner.1) / 65_536.0 * whole.1;
            assert!(px > f64::from(x) + 1900.0 && px < f64::from(x) + 1920.0, "{px}");
            assert!(py > 1060.0 && py < 1080.0, "{py}");
        }
    }

    #[test]
    fn the_main_screen_moves_and_nothing_else_changes() {
        let layout = Layout::from_state(state(1, 1440, "0x00000002"));
        let request = layout.with_main(&Monitor::ours(2));
        let short: Vec<_> = request
            .iter()
            .map(|(x, y, scale, turn, main, monitors)| {
                (*x, *y, *scale, *turn, *main, monitors[0].0, monitors[0].1)
            })
            .collect();
        assert_eq!(short, [
            (0, 0, 2.0, 0, false, "eDP-1", "big"),
            (1440, 0, 1.0, 0, true, "DVI-I-1", "full"),
        ]);
    }

    /// The layout with the main screen on the laptop or on the device, and
    /// which of the displays are plugged in.
    fn main_on(device: bool, third: bool) -> Layout {
        let mut desktop = state(1, 1440, "0x00000002");
        desktop.2[0].4 = !device;
        desktop.2[1].4 = device;
        if third {
            desktop.1.push((spec("DP-9", "0x9"), Vec::new(), HashMap::new()));
        }
        Layout::from_state(desktop)
    }

    fn without_the_device() -> Layout {
        let mut desktop = state(1, 1440, "0x00000002");
        desktop.1.truncate(1);
        desktop.2.truncate(1);
        Layout::from_state(desktop)
    }

    fn moves(layouts: &[Layout]) -> Vec<bool> {
        let mut main = MainScreen::default();
        layouts.iter().map(|layout| main.moved_away(layout, &Monitor::ours(2))).collect()
    }

    #[test]
    fn a_main_screen_moved_elsewhere_is_noticed_once() {
        let seen = [main_on(false, false), main_on(true, false), main_on(true, false)];
        assert_eq!(moves(&seen), [false, false, false]);
        let moved = [main_on(true, false), main_on(false, false), main_on(false, false)];
        assert_eq!(moves(&moved), [false, true, false]);
    }

    #[test]
    fn a_display_that_was_never_the_main_one_loses_nothing() {
        assert_eq!(moves(&[main_on(false, false), main_on(false, false)]), [false, false]);
    }

    #[test]
    fn displays_that_come_and_go_are_not_the_user_moving_the_bar() {
        // The end of the stream, and the display plugged in again.
        let gone = [main_on(true, false), without_the_device(), main_on(false, false)];
        assert_eq!(moves(&gone), [false, false, false]);
        // Another monitor is plugged in and the desktop loads another layout.
        let docked = [main_on(true, false), main_on(false, true), main_on(false, true)];
        assert_eq!(moves(&docked), [false, false, false]);
    }

    /// Three displays stay plugged in. `on` are switched on, `main` has the top bar.
    fn switched(on: &[&str], main: &str) -> Layout {
        let mut desktop = state(1, 1440, "0x00000002");
        let third = spec("DP-9", "0x9");
        desktop.1.push((third.clone(), vec![mode("wide", 2560, 1440, true)], HashMap::new()));
        desktop.2.push((3360, 0, 1.0, 0, false, vec![third], HashMap::new()));
        desktop.2.retain(|screen| on.contains(&screen.5[0].0.as_str()));
        for screen in &mut desktop.2 {
            screen.4 = screen.5[0].0 == main;
        }
        Layout::from_state(desktop)
    }

    #[test]
    fn a_lid_that_closes_or_opens_is_not_the_user_moving_the_bar() {
        // The desktop loads the layout that it has stored for the new set.
        let open = ["eDP-1", "DVI-I-1", "DP-9"];
        let closed = ["DVI-I-1", "DP-9"];
        let lid = [switched(&open, "DVI-I-1"), switched(&closed, "DP-9")];
        assert_eq!(moves(&lid), [false, false]);
        let lid = [switched(&closed, "DVI-I-1"), switched(&open, "eDP-1")];
        assert_eq!(moves(&lid), [false, false]);
        // With the lid left as it is, the same move is the user's.
        let user = [switched(&closed, "DVI-I-1"), switched(&closed, "DP-9")];
        assert_eq!(moves(&user), [false, true]);
    }

    #[test]
    fn a_shared_screen_is_found_by_its_position() {
        let layout = Layout::from_state(state(1, 1440, "0x2"));
        let found = layout.monitor_at((0, 0)).unwrap();
        assert_eq!(found.connector.as_deref(), Some("eDP-1"));
        assert_eq!(found.name[2], "0x1");
        assert!(layout.monitor_at((5, 5)).is_err());
        // The same name twice, as with two monitors without a serial number.
        assert!(Layout::from_state(state(1, 1440, "0x1")).monitor_at((0, 0)).is_err());
    }

    /// The laptop and the display that GNOME added for the stream.
    fn virtual_state(device_x: i32, device_scale: f64, serial: &str) -> State {
        let mut desktop = state(1, device_x, serial);
        let laptop: Spec = ("eDP-1".into(), "BOE".into(), "panel".into(), "0x1".into());
        desktop.1[0].0 = laptop.clone();
        desktop.2[0].5 = vec![laptop];
        let spec: Spec =
            ("Meta-0".into(), VIRTUAL_VENDOR.into(), "Virtual remote monitor".into(), serial.into());
        desktop.1[1].0 = spec.clone();
        desktop.2[1].2 = device_scale;
        desktop.2[1].5 = vec![spec];
        desktop
    }

    #[test]
    fn the_added_display_is_the_new_one_of_that_size() {
        let layout = Layout::from_state(virtual_state(1440, 1.0, "0x000001"));
        let new = |before: &[&str], size| {
            let before: Vec<String> = before.iter().map(|name| name.to_string()).collect();
            layout.new_display(&before, size).map(|monitor| monitor.connector)
        };
        assert_eq!(new(&["eDP-1"], (1920, 1080)), Some(Some("Meta-0".into())));
        assert_eq!(new(&["eDP-1", "Meta-0"], (1920, 1080)), None, "there before");
        assert_eq!(new(&["eDP-1"], (1280, 800)), None, "of another device");
        assert_eq!(new(&[], (2880, 1800)), None, "a real screen");
    }

    #[test]
    fn the_display_returns_to_its_place_and_size() {
        // Put on the left of the laptop, at twice the size.
        let mut moved = virtual_state(0, 2.0, "0x000001");
        moved.2[0].0 = 960;
        let layout = Layout::from_state(moved);
        let ours = layout.new_display(&["eDP-1".into()], (1920, 1080)).unwrap();
        let places = layout.places(&ours, None).unwrap();

        // The next start: a new serial, and GNOME puts it on the right again.
        let next = Layout::from_state(virtual_state(1440, 1.0, "0x000002"));
        let ours = next.new_display(&["eDP-1".into()], (1920, 1080)).unwrap();
        let request = next.arranged(&ours, &places, None, false, true).unwrap();
        let short: Vec<_> = request
            .iter()
            .map(|(x, y, scale, _, main, monitors)| (*x, *y, *scale, *main, monitors[0].0))
            .collect();
        assert_eq!(short, [(960, 0, 2.0, true, "eDP-1"), (0, 0, 2.0, false, "Meta-0")]);

        // In place already: nothing to do.
        assert!(layout.arranged(&ours, &places, None, false, true).is_none());
        assert!(next.arranged(&ours, "nonsense", None, false, true).is_none());
        // Other screens now: the place stays GNOME's, the size is still the user's.
        let other = places.replace("eDP-1", "DP-1");
        assert_eq!(ours_in(next.arranged(&ours, &other, None, false, true)), Some((1440, 2.0)));
    }

    /// Where our display goes and at which scale, if anything changes.
    fn ours_in(request: Option<Vec<NewScreen<'_>>>) -> Option<(i32, f64)> {
        let ours = |screen: &&NewScreen<'_>| screen.5[0].0 == "Meta-0";
        request?.iter().find(ours).map(|screen| (screen.0, screen.2))
    }

    /// GNOME's new display, right of the laptop, offering these scales.
    fn added(scales: &[f64]) -> (Layout, Monitor) {
        let mut desktop = virtual_state(1440, 1.0, "0x000001");
        desktop.1[1].1[1].5 = scales.to_vec();
        let layout = Layout::from_state(desktop);
        let ours = layout.new_display(&["eDP-1".into()], (1920, 1080)).unwrap();
        (layout, ours)
    }

    #[test]
    fn text_on_a_new_display_is_as_large_as_on_the_device() {
        let fractions = [1.0, 1.25, 1.5, 1.7518248558044434, 2.0, 2.5, 3.0];
        let whole = [1.0, 2.0];
        // The picture's pixels per inch on the device, and the scales chosen.
        let cases = [
            ("a tablet of 320 dpi, a picture of nine tenths", 288, 1.7518248558044434, 2.0),
            ("a tablet of 240 dpi, at 2 only two thirds would fit", 240, 1.5, 1.0),
            ("a phone of 420 dpi", 420, 2.5, 2.0),
            ("an old tablet of 160 dpi", 160, 1.0, 1.0),
            ("a tablet of 320 dpi, a picture of half its size", 160, 1.0, 1.0),
            ("a screen of 120 dpi, never smaller than 1", 120, 1.0, 1.0),
        ];
        for (device, dpi, fine, coarse) in cases {
            let wanted = Some((f64::from(dpi) / 160.0).max(1.0));
            for (offered, expected) in [(&fractions[..], fine), (&whole[..], coarse)] {
                let (layout, ours) = added(offered);
                let chosen = ours_in(layout.arranged(&ours, "", wanted, false, true));
                assert_eq!(chosen.map_or(1.0, |ours| ours.1), expected, "{device}");
            }
        }
        // Not known: as GNOME likes it.
        let (layout, ours) = added(&fractions);
        assert!(layout.arranged(&ours, "", None, false, true).is_none());
    }

    #[test]
    fn one_change_sizes_the_display_and_makes_it_the_main_screen() {
        let (layout, ours) = added(&[1.0, 1.5, 2.0]);
        let request = layout.arranged(&ours, "", Some(1.8), true, true).unwrap();
        let short: Vec<_> =
            request.iter().map(|screen| (screen.0, screen.2, screen.4)).collect();
        assert_eq!(short, [(0, 2.0, false), (1440, 1.5, true)]);
    }

    #[test]
    fn a_scale_that_the_user_chose_wins_and_keeps_its_proportion() {
        let scales = [1.0, 1.25, 1.5, 1.75, 2.0];
        let (layout, ours) = added(&scales);
        let kept = |own: &str, wanted| {
            let places = format!("eDP-1 0 0 2 0\nself 1440 0 {own}\n");
            ours_in(layout.arranged(&ours, &places, Some(wanted), false, true)).map_or(1.0, |ours| ours.1)
        };
        assert_eq!(kept("1.25 0 1.8", 1.8), 1.25);
        assert_eq!(kept("1 0 1.8", 1.8), 1.0, "1 too is a choice");
        // A larger picture, or the device now set to larger text.
        assert_eq!(kept("1.25 0 1.25", 1.8), 1.75);
        // What we chose ourselves follows the device instead.
        assert_eq!(kept("1.25 0 auto", 1.8), 1.75);
        // Kept by a version that did not look after the size.
        assert_eq!(kept("1 0", 1.8), 1.75);
        assert_eq!(kept("2 0", 1.8), 2.0);
    }

    #[test]
    fn what_is_remembered_tells_our_scale_from_the_users() {
        let remembered = |scale| {
            let mut desktop = virtual_state(1440, scale, "0x000001");
            desktop.1[1].1[1].5 = vec![1.0, 1.25, 1.75, 2.0];
            let layout = Layout::from_state(desktop);
            let ours = layout.new_display(&["eDP-1".into()], (1920, 1080)).unwrap();
            layout.places(&ours, Some(1.8)).unwrap()
        };
        assert_eq!(remembered(1.75), "eDP-1 0 0 2 0\nself 1440 0 1.75 0 auto\n");
        assert_eq!(remembered(1.25), "eDP-1 0 0 2 0\nself 1440 0 1.25 0 1.8\n");
    }

    #[test]
    fn a_screen_right_of_our_display_moves_up_against_its_new_size() {
        // The device left of the laptop, which the user turned that way.
        let mut desktop = virtual_state(0, 1.0, "0x000001");
        desktop.2[0].0 = 1920;
        desktop.1[1].1[1].5 = vec![1.0, 1.5];
        let layout = Layout::from_state(desktop);
        let ours = layout.new_display(&["eDP-1".into()], (1920, 1080)).unwrap();
        let places = "eDP-1 1920 0 2 0\nself 0 0 1.5 0 auto\n";
        let request = layout.arranged(&ours, places, Some(1.5), false, true).unwrap();
        let at: Vec<_> = request.iter().map(|screen| (screen.0, screen.1, screen.2)).collect();
        assert_eq!(at, [(1280, 0, 2.0), (0, 0, 1.5)]);
    }

    #[test]
    fn mirroring_takes_a_real_screen() {
        let connector = |state: State| Layout::from_state(state).main_monitor().unwrap().connector;
        assert_eq!(connector(virtual_state(1440, 1.0, "0x000001")), Some("eDP-1".into()));
        // The top bar is on a device: the laptop's screen all the same.
        let mut on_device = virtual_state(1440, 1.0, "0x000001");
        on_device.2[0].4 = false;
        on_device.2[1].4 = true;
        assert_eq!(connector(on_device), Some("eDP-1".into()));
    }

    #[test]
    fn a_turned_display_is_tall() {
        let mut turned = state(1, 1440, "0x00000002");
        turned.2[1].3 = 1;
        let layout = Layout::from_state(turned);
        let placement = layout.placement(layout.find(&Monitor::ours(2)).unwrap());
        assert_eq!((placement.pixels, placement.turn), ((1080, 1920), 1));
    }

    #[test]
    fn a_display_without_a_name_works_only_alone() {
        let nameless: Spec =
            ("Virtual-1".into(), "unknown".into(), "unknown".into(), "unknown".into());
        let with_others = |others: bool| {
            let mut desktop = state(1, 1440, "0x00000002");
            desktop.1[0].0 = nameless.clone();
            desktop.2[0].5 = vec![nameless.clone()];
            desktop.2[0].3 = 1;
            desktop.2.truncate(if others { 2 } else { 1 });
            Layout::from_state(desktop)
        };
        assert!(with_others(true).monitor_at((0, 0)).is_err());

        let layout = with_others(false);
        let monitor = layout.monitor_at((0, 0)).unwrap();
        let placement = layout.placement(layout.find(&monitor).unwrap());
        assert_eq!((placement.turn, placement.corner), (0, None));
    }

    #[test]
    fn the_only_display_needs_no_pointer_move() {
        let mut alone = state(1, 0, "0x00000002");
        alone.2.remove(0);
        let layout = Layout::from_state(alone);
        assert_eq!(layout.placement(layout.find(&Monitor::ours(2)).unwrap()).corner, None);
    }

    #[test]
    fn settings_of_the_other_displays_are_repeated() {
        let mut rich = state(1, 1440, "0x00000002");
        let flag = |name: &str, on: bool| (name.to_string(), OwnedValue::from(on));
        let number = |name: &str, value: u32| (name.to_string(), OwnedValue::from(value));
        rich.1[0].2 = HashMap::from([flag("is-underscanning", true), number("color-mode", 1)]);
        rich.1[1].2 = HashMap::from([flag("is-underscanning", false)]);
        rich.1.push((spec("DP-9", "0x9"), Vec::new(), HashMap::from([flag("is-for-lease", true)])));
        rich.3.extend([flag("supports-changing-layout-mode", true)]);
        let layout = Layout::from_state(rich);
        let request = layout.with_main(&Monitor::ours(2));
        let expected = HashMap::from([("underscanning", Value::from(true)), ("color-mode", Value::from(1u32))]);
        assert_eq!(request[0].5[0].2, expected);
        assert!(request[1].5[0].2.is_empty());
        let global = layout.global_properties();
        assert_eq!(global["layout-mode"], Value::from(1u32));
        assert_eq!(global["monitors-for-lease"], Value::from(vec!["DP-9".to_string()]));
        assert!(layout.complete);

        assert!(Layout::from_state(state(1, 1440, "0x2")).global_properties().is_empty());
        // Without a current mode we could not repeat it, so nothing is asked for.
        let mut unread = state(1, 1440, "0x00000002");
        unread.1[0].1.clear();
        assert!(!Layout::from_state(unread).complete);
    }
}
