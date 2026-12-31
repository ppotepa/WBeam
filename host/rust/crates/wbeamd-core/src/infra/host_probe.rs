//! Host environment probing used to select or validate streaming mode.
//!
//! This module centralizes host, session, and desktop detection for startup
//! checks and backend selection.

use std::env;
use std::fs;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
#[cfg(not(windows))]
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

#[cfg(not(windows))]
use super::session_env::SessionEnv;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostOs {
    Linux,
    Windows,
    MacOs,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKind {
    Wayland,
    X11,
    WindowsDesktop,
    Tty,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopFlavor {
    Kde,
    Gnome,
    Sway,
    Hyprland,
    Xfce,
    Cinnamon,
    Mate,
    Lxde,
    Lxqt,
    Windows,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureMode {
    WaylandPortal,
    Windows,
    UnsupportedHost,
}

/// Raw host characteristics detected from environment and runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostFacts {
    pub os: HostOs,
    pub session: SessionKind,
    pub desktop: DesktopFlavor,
    pub is_remote: bool,
    pub display: Option<String>,
    pub wayland_display: Option<String>,
    /// GNOME can add a display itself and take input for it.
    pub gnome_display: bool,
    /// KWin lets the streamer do the same.
    pub kde_display: bool,
    /// Sway takes the commands to add a display.
    pub sway_display: bool,
}

const LOOK_AGAIN_AFTER: Duration = Duration::from_secs(5);

/// The computer as the daemon knows it. The daemon can start before the
/// desktop, so it looks again until it knows which desktop this is, and when
/// another one takes its place.
pub struct KnownHost {
    probe: Mutex<HostProbe>,
    #[cfg(unix)]
    /// The desktop's socket at the last look.
    socket: Mutex<Option<SocketId>>,
    /// `None` when the answer is given and never changes.
    looked_at: Mutex<Option<Instant>>,
    looking: AtomicBool,
    detect: Box<dyn Fn() -> HostProbe + Send + Sync>,
}

impl KnownHost {
    fn new(probe: HostProbe, looked_at: Option<Instant>) -> Self {
        Self {
            #[cfg(unix)]
            socket: Mutex::new(socket_id(&probe)),
            probe: Mutex::new(probe),
            looked_at: Mutex::new(looked_at),
            looking: AtomicBool::new(false),
            detect: Box::new(HostProbe::detect),
        }
    }

    /// The same for all sessions of the daemon.
    #[cfg(not(windows))]
    pub fn shared() -> Arc<Self> {
        static SHARED: OnceLock<Arc<KnownHost>> = OnceLock::new();
        let first = || Arc::new(Self::new(HostProbe::detect(), Some(Instant::now())));
        Arc::clone(SHARED.get_or_init(first))
    }

    #[cfg(windows)]
    pub fn shared(
        root: std::path::PathBuf,
        configured_streamer: Option<std::path::PathBuf>,
    ) -> Arc<Self> {
        static SHARED: OnceLock<Arc<KnownHost>> = OnceLock::new();
        Arc::clone(SHARED.get_or_init(|| {
            let detect = move || {
                let mut probe = HostProbe::detect();
                if probe.capture_mode == CaptureMode::Windows {
                    let streamer =
                        super::process::windows_streamer_bin(&root, configured_streamer.as_deref());
                    if !super::process::probe_windows_streamer(&streamer) {
                        probe.capture_mode = CaptureMode::UnsupportedHost;
                    }
                }
                probe
            };
            let mut probe = HostProbe::detect();
            probe.capture_mode = CaptureMode::UnsupportedHost;
            let host = Arc::new(Self {
                detect: Box::new(detect),
                ..Self::new(probe, Some(Instant::now()))
            });
            // GStreamer can take time to populate its registry on first run.
            host.refresh();
            host
        }))
    }

    pub fn fixed(probe: HostProbe) -> Arc<Self> {
        Arc::new(Self::new(probe, None))
    }

    /// Never waits: a new look happens in the background and counts next time.
    pub fn get(self: &Arc<Self>) -> HostProbe {
        let probe = lock(&self.probe).clone();
        if self.is_due(&probe) {
            self.refresh();
        }
        #[cfg(windows)]
        let probe = if probe.capture_mode == CaptureMode::Windows && !windows_desktop::is_usable() {
            HostProbe { capture_mode: CaptureMode::UnsupportedHost, ..probe }
        } else {
            probe
        };
        probe
    }

    fn refresh(self: &Arc<Self>) {
        if self.looking.swap(true, Ordering::AcqRel) {
            return;
        }
        let host = Arc::clone(self);
        std::thread::spawn(move || {
            host.update((host.detect)());
            host.looking.store(false, Ordering::Release);
        });
    }

    fn is_due(&self, probe: &HostProbe) -> bool {
        let Some(at) = *lock(&self.looked_at) else {
            return false;
        };
        if probe.capture_mode == CaptureMode::Windows {
            return at.elapsed() >= Duration::from_secs(30);
        }
        if at.elapsed() < LOOK_AGAIN_AFTER {
            return false;
        }
        #[cfg(unix)]
        if socket_id(probe) != *lock(&self.socket) {
            return true;
        }
        probe.is_incomplete()
    }

    fn update(&self, probe: HostProbe) {
        #[cfg(unix)]
        {
            *lock(&self.socket) = socket_id(&probe);
        }
        *lock(&self.probe) = probe;
        *lock(&self.looked_at) = Some(Instant::now());
    }
}

#[cfg(unix)]
/// Each desktop makes its socket anew, also under the same name.
type SocketId = (u64, i64, i64);

#[cfg(unix)]
fn socket_id(probe: &HostProbe) -> Option<SocketId> {
    use std::os::unix::fs::MetadataExt;
    // The name can also be a whole path.
    let dir = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").unwrap_or_default());
    let socket = fs::metadata(dir.join(probe.wayland_display.as_ref()?)).ok()?;
    Some((socket.ino(), socket.ctime(), socket.ctime_nsec()))
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Policy interface mapping host facts to streaming backend.
pub trait HostBackendResolver: Send + Sync {
    fn resolve_capture_mode(&self, facts: &HostFacts) -> CaptureMode;
}

/// Release default capture policy:
/// - Wayland -> Wayland Portal
/// - Local Windows desktop -> Windows capture
/// - X11 / tty / unknown -> no automatic capture backend
/// EVDI is independently advertised when a real kernel DRM card is present.
#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultHostBackendResolver;

impl HostBackendResolver for DefaultHostBackendResolver {
    fn resolve_capture_mode(&self, facts: &HostFacts) -> CaptureMode {
        match (facts.os, facts.session) {
            (HostOs::Linux, SessionKind::Wayland) => CaptureMode::WaylandPortal,
            (HostOs::Windows, SessionKind::WindowsDesktop) if !facts.is_remote => CaptureMode::Windows,
            _ => CaptureMode::UnsupportedHost,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostProbe {
    pub os: HostOs,
    pub session: SessionKind,
    pub desktop: DesktopFlavor,
    pub capture_mode: CaptureMode,
    pub is_remote: bool,
    pub display: Option<String>,
    pub wayland_display: Option<String>,
    pub gnome_display: bool,
    pub kde_display: bool,
    pub sway_display: bool,
}

impl HostProbe {
    /// Whether the desktop was not there yet, or is one that we don't know.
    fn is_incomplete(&self) -> bool {
        self.desktop == DesktopFlavor::Unknown
            // GNOME's services can come up after the daemon.
            || (self.desktop == DesktopFlavor::Gnome && !self.gnome_display)
            || (self.desktop == DesktopFlavor::Kde && !self.kde_display)
            || (self.desktop == DesktopFlavor::Sway && !self.sway_display)
            || (self.os == HostOs::Windows && self.capture_mode == CaptureMode::UnsupportedHost)
            || matches!(self.session, SessionKind::Tty | SessionKind::Unknown)
    }

    pub fn detect() -> Self {
        let facts = HostFacts::detect();
        Self::from_facts(&facts, &DefaultHostBackendResolver)
    }

    pub fn detect_with_resolver(resolver: &dyn HostBackendResolver) -> Self {
        let facts = HostFacts::detect();
        Self::from_facts(&facts, resolver)
    }

    pub fn from_facts(facts: &HostFacts, resolver: &dyn HostBackendResolver) -> Self {
        Self {
            os: facts.os,
            session: facts.session,
            desktop: facts.desktop,
            capture_mode: resolver.resolve_capture_mode(facts),
            is_remote: facts.is_remote,
            display: facts.display.clone(),
            wayland_display: facts.wayland_display.clone(),
            gnome_display: facts.gnome_display,
            kde_display: facts.kde_display,
            sway_display: facts.sway_display,
        }
    }

    pub fn supports_streaming(&self) -> bool {
        !self.available_backends().is_empty()
    }

    pub fn supports_capture_backend(&self, backend: &str) -> bool {
        self.available_backends().contains(&backend)
    }

    /// Why no capture backend can be used here, for the user.
    pub fn unsupported_reason(&self) -> String {
        if self.os == HostOs::Windows {
            return "Windows capture requires a local interactive desktop, an active display, and a Windows streamer with H.264 support".to_string();
        }
        if self.session == SessionKind::X11 {
            return "WayBeam needs a Wayland session. Log out, choose a Wayland session on the login screen and try again.".to_string();
        }
        format!(
            "unsupported host environment: os={} session={} desktop={}",
            self.os_name(),
            self.session_name(),
            self.desktop_name()
        )
    }

    pub fn os_name(&self) -> &'static str {
        match self.os {
            HostOs::Linux => "linux",
            HostOs::Windows => "windows",
            HostOs::MacOs => "macos",
            HostOs::Unknown => "unknown",
        }
    }

    pub fn session_name(&self) -> &'static str {
        match self.session {
            SessionKind::Wayland => "wayland",
            SessionKind::X11 => "x11",
            SessionKind::WindowsDesktop => "windows_desktop",
            SessionKind::Tty => "tty",
            SessionKind::Unknown => "unknown",
        }
    }

    pub fn desktop_name(&self) -> &'static str {
        match self.desktop {
            DesktopFlavor::Kde => "kde",
            DesktopFlavor::Gnome => "gnome",
            DesktopFlavor::Sway => "sway",
            DesktopFlavor::Hyprland => "hyprland",
            DesktopFlavor::Xfce => "xfce",
            DesktopFlavor::Cinnamon => "cinnamon",
            DesktopFlavor::Mate => "mate",
            DesktopFlavor::Lxde => "lxde",
            DesktopFlavor::Lxqt => "lxqt",
            DesktopFlavor::Windows => "windows",
            DesktopFlavor::Unknown => "unknown",
        }
    }

    pub fn capture_mode_name(&self) -> &'static str {
        match self.capture_mode {
            CaptureMode::WaylandPortal => "wayland_portal",
            CaptureMode::Windows => "windows",
            CaptureMode::UnsupportedHost => "unsupported_host",
        }
    }

    /// The capture backends that a start can use.
    pub fn available_backends(&self) -> Vec<&'static str> {
        release_backends(
            self.session,
            self.capture_mode,
            self.gnome_display,
            self.kde_display,
            self.sway_display,
            self.os == HostOs::Linux && Self::evdi_device_available(),
        )
    }

    /// Reports usable EVDI capability only after a DRM card node exists.
    pub fn evdi_device_available() -> bool {
        // EVDI reuses /dev/dri/cardN, not /dev/dri/evdiN. Merely exposing
        // /sys/devices/evdi/add does not imply a non-root app can create one.
        evdi_card_exists(Path::new("/sys/bus/platform/devices"), Path::new("/dev/dri"))
    }
}


// Pure release policy: keep backend advertisement independent of the
// process environment so it can be tested without a DRM device.
fn release_backends(
    session: SessionKind,
    default: CaptureMode,
    gnome_display: bool,
    kde_display: bool,
    sway_display: bool,
    evdi_available: bool,
) -> Vec<&'static str> {
    let mut backends = Vec::new();
    if default == CaptureMode::Windows {
        return vec!["windows"];
    }
    if session == SessionKind::X11 {
        return backends;
    }
    if gnome_display {
        backends.push("gnome");
    }
    if kde_display {
        backends.push("kde");
    }
    if sway_display {
        backends.push("wlroots");
    }
    if default == CaptureMode::WaylandPortal {
        backends.push("wayland_portal");
    }
    if evdi_available {
        backends.push("evdi");
    }
    backends
}

#[cfg(test)]
mod known_host_tests {
    use super::*;

    fn probe(session: SessionKind, desktop: DesktopFlavor) -> HostProbe {
        let facts = HostFacts {
            os: HostOs::Linux,
            session,
            desktop,
            is_remote: false,
            display: None,
            wayland_display: None,
            gnome_display: false,
            kde_display: false,
            sway_display: false,
        };
        HostProbe::from_facts(&facts, &DefaultHostBackendResolver)
    }

    fn is_due(probe: &HostProbe, seconds: u64) -> bool {
        let at = Instant::now().checked_sub(Duration::from_secs(seconds)).unwrap();
        KnownHost::new(probe.clone(), Some(at)).is_due(probe)
    }

    #[test]
    fn a_desktop_that_starts_after_the_daemon_is_noticed() {
        for early in [
            probe(SessionKind::Tty, DesktopFlavor::Unknown),
            probe(SessionKind::Wayland, DesktopFlavor::Unknown),
        ] {
            assert!(!is_due(&early, 2));
            assert!(is_due(&early, 6));
            assert!(!KnownHost::fixed(early.clone()).is_due(&early));
        }
        // GNOME without its display services may still be starting.
        assert!(is_due(&probe(SessionKind::Wayland, DesktopFlavor::Gnome), 6));
        // So may KWin, without its own way. With it, or elsewhere, the answer stays.
        let mut kde = probe(SessionKind::Wayland, DesktopFlavor::Kde);
        assert!(is_due(&kde, 6));
        kde.kde_display = true;
        assert!(!is_due(&kde, 600));
        let host = KnownHost::fixed(probe(SessionKind::Tty, DesktopFlavor::Unknown));
        host.update(kde.clone());
        assert_eq!(host.get(), kde);
    }

    #[cfg(unix)]
    #[test]
    fn another_desktop_in_the_place_of_the_first_is_noticed() {
        let socket = env::temp_dir().join(format!("wbeam-desktop-{}", std::process::id()));
        fs::write(&socket, "").unwrap();
        let mut gnome = probe(SessionKind::Wayland, DesktopFlavor::Gnome);
        gnome.gnome_display = true;
        gnome.wayland_display = Some(socket.to_str().unwrap().to_string());
        let long_ago = Instant::now().checked_sub(Duration::from_secs(60)).unwrap();
        let host = KnownHost::new(gnome.clone(), Some(long_ago));
        assert!(!host.is_due(&gnome));
        // Kept aside, so that the new file can't get the same number.
        let gone = socket.with_extension("gone");
        fs::rename(&socket, &gone).unwrap();
        assert!(host.is_due(&gnome));
        // The next desktop uses the same name.
        fs::write(&socket, "").unwrap();
        assert!(host.is_due(&gnome));
        host.update(gnome.clone());
        *lock(&host.looked_at) = Some(long_ago);
        assert!(!host.is_due(&gnome));
        fs::remove_file(&socket).unwrap();
        fs::remove_file(&gone).unwrap();
    }
}

#[cfg(test)]
mod release_capture_policy_tests {
    use super::*;

    fn facts(session: SessionKind) -> HostFacts {
        HostFacts {
            os: HostOs::Linux,
            session,
            desktop: DesktopFlavor::Gnome,
            is_remote: false,
            display: None,
            wayland_display: None,
            gnome_display: false,
            kde_display: false,
            sway_display: false,
        }
    }

    #[test]
    fn wayland_default_is_portal() {
        let probe = HostProbe::from_facts(&facts(SessionKind::Wayland), &DefaultHostBackendResolver);
        assert_eq!(probe.capture_mode, CaptureMode::WaylandPortal);
        assert_eq!(
            release_backends(probe.session, probe.capture_mode, false, false, false, false),
            vec!["wayland_portal"]
        );
    }

    #[test]
    fn the_desktops_own_display_is_offered_before_screen_sharing() {
        let wayland = CaptureMode::WaylandPortal;
        assert_eq!(
            release_backends(SessionKind::Wayland, wayland, false, true, false, true),
            vec!["kde", "wayland_portal", "evdi"]
        );
        // Only the streamer's plain yes counts.
        assert!(says_kde(b"kde=yes\n"));
        assert!(!says_kde(b"kde=no\n") && !says_kde(b""));
    }

    #[test]
    fn an_x11_session_offers_nothing_and_asks_for_wayland() {
        let probe = HostProbe::from_facts(&facts(SessionKind::X11), &DefaultHostBackendResolver);
        assert!(release_backends(probe.session, probe.capture_mode, true, true, true, true).is_empty());
        assert!(probe.unsupported_reason().contains("needs a Wayland session"));
    }

    #[test]
    fn windows_release_policy_requires_a_local_interactive_desktop() {
        let mut facts = facts(SessionKind::WindowsDesktop);
        facts.os = HostOs::Windows;
        let resolve = |facts: &HostFacts| DefaultHostBackendResolver.resolve_capture_mode(facts);
        assert_eq!(resolve(&facts), CaptureMode::Windows);
        assert_eq!(release_backends(facts.session, resolve(&facts), false, false, false, false), ["windows"]);
        facts.is_remote = true;
        assert_eq!(resolve(&facts), CaptureMode::UnsupportedHost);
        facts.is_remote = false;
        facts.session = SessionKind::Unknown;
        assert_eq!(resolve(&facts), CaptureMode::UnsupportedHost);
    }
}

/// The names of the connectors that the EVDI driver adds, such as DVI-I-1.
pub(crate) fn evdi_connectors() -> Vec<String> {
    let entries = |dir: &Path| fs::read_dir(dir).into_iter().flatten().flatten();
    entries(Path::new("/sys/bus/platform/devices"))
        .filter(|device| device.file_name().to_string_lossy().starts_with("evdi"))
        .flat_map(|device| entries(&device.path().join("drm")))
        .flat_map(|card| entries(&card.path()))
        // A connector is `card1-DVI-I-1`.
        .filter_map(|connector| {
            let name = connector.file_name().into_string().ok()?;
            let (card, connector) = name.split_once('-')?;
            card.starts_with("card").then(|| connector.to_string())
        })
        .collect()
}

fn evdi_card_exists(platform_devices: &Path, dev_dri: &Path) -> bool {
    let Ok(platform) = fs::read_dir(platform_devices) else {
        return false;
    };
    for device in platform.flatten() {
        if !device.file_name().to_string_lossy().starts_with("evdi") {
            continue;
        }
        let Ok(cards) = fs::read_dir(device.path().join("drm")) else {
            continue;
        };
        for card in cards.flatten() {
            let name = card.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("card")
                && name.len() > 4
                && name[4..].chars().all(|ch| ch.is_ascii_digit())
                && dev_dri.join(name.as_ref()).exists()
            {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod evdi_detection_tests {
    use super::evdi_card_exists;
    use std::{fs, path::Path};

    #[test]
    fn evdi_card_names_are_regular_drm_card_nodes() {
        let root = std::env::temp_dir()
            .join(format!("wbeam-evdi-check-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let sysfs = root.join("platform");
        let dri = root.join("dev/dri");
        fs::create_dir_all(sysfs.join("evdi.0/drm")).unwrap();
        fs::create_dir_all(&dri).unwrap();
        fs::write(sysfs.join("evdi.0/drm/card7"), "").unwrap();
        fs::write(dri.join("card7"), "").unwrap();
        assert!(evdi_card_exists(&sysfs, &dri));
        fs::remove_file(dri.join("card7")).unwrap();
        assert!(!evdi_card_exists(&sysfs, &dri));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_generic_gpu_card_is_not_evdi() {
        let root = std::env::temp_dir()
            .join(format!("wbeam-non-evdi-check-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let sysfs = root.join("platform");
        let dri = root.join("dev/dri");
        fs::create_dir_all(sysfs.join("gpu.0/drm")).unwrap();
        fs::create_dir_all(&dri).unwrap();
        fs::write(sysfs.join("gpu.0/drm/card0"), "").unwrap();
        fs::write(dri.join("card0"), "").unwrap();
        assert!(!evdi_card_exists(Path::new(&sysfs), &dri));
        fs::remove_dir_all(&root).unwrap();
    }
}

impl HostFacts {
    pub fn detect() -> Self {
        let os = detect_os();
        #[cfg(windows)]
        return Self {
            os,
            session: if windows_desktop::is_usable() { SessionKind::WindowsDesktop } else { SessionKind::Unknown },
            desktop: DesktopFlavor::Windows,
            is_remote: windows_desktop::is_remote(),
            display: None,
            wayland_display: None,
            gnome_display: false,
            kde_display: false,
            sway_display: false,
        };

        #[cfg(not(windows))]
        Self::detect_unix(os)
    }

    #[cfg(not(windows))]
    fn detect_unix(os: HostOs) -> Self {
        let env = SessionEnv::read();
        let session = detect_session(os, &env);
        let desktop = detect_desktop(&env);
        let display = detect_x11_display(&env);
        let wayland_display = env.get("WAYLAND_DISPLAY").map(str::to_string);
        // SSH by itself is not enough to mark the session as remote: developers often run
        // commands over SSH while targeting the local :0 Xorg session (no forwarding).
        let ssh = env::var_os("SSH_CONNECTION").is_some();
        let forwarded_x11 = display
            .as_deref()
            .map(|d| {
                let low = d.to_ascii_lowercase();
                low.starts_with("localhost:")
                    || low.starts_with("127.0.0.1:")
                    || low.starts_with("::1:")
            })
            .unwrap_or(false);
        let is_remote = env::var_os("XRDP_SESSION").is_some()
            || env::var_os("RDP_SESSION").is_some()
            || (ssh && forwarded_x11);

        Self {
            os,
            session,
            desktop,
            is_remote,
            display,
            wayland_display,
            gnome_display: session == SessionKind::Wayland && gnome_display_available(),
            kde_display: session == SessionKind::Wayland
                && desktop == DesktopFlavor::Kde
                && kde_display_available(&env),
            // The socket of an earlier Sway can linger in the environment.
            sway_display: session == SessionKind::Wayland
                && desktop == DesktopFlavor::Sway
                && env.get("SWAYSOCK").is_some_and(|socket| Path::new(socket).exists()),
        }
    }
}

/// Whether the session bus has Mutter's ScreenCast, new enough to add a
/// display, and its RemoteDesktop.
#[cfg(not(windows))]
fn gnome_display_available() -> bool {
    mutter_version("ScreenCast").is_some_and(|version| version >= 4)
        && mutter_version("RemoteDesktop").is_some()
}

/// Whether KWin offers its screencast and input to the streamer, which only it
/// can see: KWin decides by the program that asks.
#[cfg(not(windows))]
fn kde_display_available(env: &SessionEnv) -> bool {
    // The streamer is built and installed next to this program.
    let Ok(streamer) = env::current_exe().map(|path| path.with_file_name("wbeamd-streamer")) else {
        return false;
    };
    // A compositor that hangs must not hang the probe.
    let mut probe = Command::new("timeout");
    probe.arg("3").arg(streamer).arg("--probe-kde");
    env.hand_to(&mut probe);
    probe
        .output()
        .is_ok_and(|output| says_kde(&output.stdout))
}

#[cfg(any(not(windows), test))]
fn says_kde(output: &[u8]) -> bool {
    String::from_utf8_lossy(output).lines().any(|line| line.trim() == "kde=yes")
}

#[cfg(not(windows))]
fn mutter_version(part: &str) -> Option<u32> {
    let name = format!("org.gnome.Mutter.{part}");
    let path = format!("/org/gnome/Mutter/{part}");
    let output = Command::new("busctl")
        .args(["--user", "--timeout=3", "get-property", &name, &path, &name, "Version"])
        .output()
        .ok()?;
    // busctl prints the D-Bus type and the value: "i 4".
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .strip_prefix("i ")?
        .parse()
        .ok()
}

fn detect_os() -> HostOs {
    match env::consts::OS {
        "linux" => HostOs::Linux,
        "windows" => HostOs::Windows,
        "macos" => HostOs::MacOs,
        _ => HostOs::Unknown,
    }
}

#[cfg(windows)]
mod windows_desktop {
    use std::{ffi::c_void, ptr};

    const DESKTOP_READOBJECTS: u32 = 0x0001;
    const SM_CMONITORS: i32 = 80;
    const SM_REMOTESESSION: i32 = 0x1000;
    const UOI_FLAGS: i32 = 1;
    const UOI_NAME: i32 = 2;
    const WSF_VISIBLE: u32 = 1;

    #[repr(C)]
    #[derive(Default)]
    struct UserObjectFlags {
        inherit: i32,
        reserved: i32,
        flags: u32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetSystemMetrics(index: i32) -> i32;
        fn GetProcessWindowStation() -> *mut c_void;
        fn OpenInputDesktop(flags: u32, inherit: i32, access: u32) -> *mut c_void;
        fn CloseDesktop(desktop: *mut c_void) -> i32;
        fn GetUserObjectInformationW(
            object: *mut c_void,
            index: i32,
            buffer: *mut c_void,
            length: u32,
            written: *mut u32,
        ) -> i32;
    }

    pub(super) fn is_remote() -> bool {
        // SAFETY: this API takes a numeric metric and uses no caller memory.
        unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
    }

    pub(super) fn is_usable() -> bool {
        // SAFETY: the buffers passed to User32 have the declared sizes and
        // the input desktop handle is closed exactly once on success.
        unsafe {
            if is_remote() || GetSystemMetrics(SM_CMONITORS) < 1 {
                return false;
            }
            let station = GetProcessWindowStation();
            let mut flags = UserObjectFlags::default();
            let mut required_size = 0;
            if station.is_null()
                || GetUserObjectInformationW(
                    station,
                    UOI_FLAGS,
                    ptr::from_mut(&mut flags).cast(),
                    std::mem::size_of_val(&flags) as u32,
                    &mut required_size,
                ) == 0
                || flags.flags & WSF_VISIBLE == 0
            {
                return false;
            }
            let desktop = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
            if desktop.is_null() {
                return false;
            }
            let mut name = [0u16; 64];
            let read = GetUserObjectInformationW(
                desktop,
                UOI_NAME,
                name.as_mut_ptr().cast(),
                std::mem::size_of_val(&name) as u32,
                &mut required_size,
            );
            CloseDesktop(desktop);
            let len = name.iter().position(|ch| *ch == 0).unwrap_or(name.len());
            read != 0 && String::from_utf16_lossy(&name[..len]).eq_ignore_ascii_case("default")
        }
    }
}

#[cfg(not(windows))]
fn detect_session(os: HostOs, env: &SessionEnv) -> SessionKind {
    if os != HostOs::Linux {
        return SessionKind::Unknown;
    }

    let mut session = env.get("XDG_SESSION_TYPE").unwrap_or_default().to_ascii_lowercase();
    if session.is_empty() {
        if env.get("WAYLAND_DISPLAY").is_some() {
            session = "wayland".to_string();
        } else if env.get("DISPLAY").is_some() {
            session = "x11".to_string();
        } else if has_wayland_socket() {
            session = "wayland".to_string();
        } else if has_x11_socket() {
            session = "x11".to_string();
        }
    }

    // In some remote launch paths (sudo/systemd user service), XDG_SESSION_TYPE can
    // be leaked as "tty" even when DISPLAY/WAYLAND_DISPLAY is correctly set.
    if session == "tty" {
        if env.get("WAYLAND_DISPLAY").is_some() || has_wayland_socket() {
            session = "wayland".to_string();
        } else if env.get("DISPLAY").is_some() || has_x11_socket() {
            session = "x11".to_string();
        }
    }

    match session.as_str() {
        "wayland" => SessionKind::Wayland,
        "x11" => SessionKind::X11,
        "tty" => SessionKind::Tty,
        _ => SessionKind::Unknown,
    }
}

#[cfg(not(windows))]
fn has_wayland_socket() -> bool {
    let Some(uid) = current_uid() else {
        return false;
    };
    if uid == 0 {
        return false;
    }
    let dir = format!("/run/user/{uid}");
    let entries = match fs::read_dir(&dir) {
        Ok(v) => v,
        Err(_) => return false,
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if let Some(name) = name.to_str() {
            if name.starts_with("wayland-") && Path::new(&entry.path()).exists() {
                return true;
            }
        }
    }
    false
}

#[cfg(not(windows))]
fn current_uid() -> Option<u32> {
    if let Some(uid) = env::var("UID").ok().and_then(|raw| raw.parse::<u32>().ok()) {
        return Some(uid);
    }
    let out = Command::new("id").arg("-u").output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<u32>()
        .ok()
}

#[cfg(not(windows))]
fn has_x11_socket() -> bool {
    let entries = match fs::read_dir("/tmp/.X11-unix") {
        Ok(v) => v,
        Err(_) => return false,
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if let Some(name) = name.to_str() {
            if name.starts_with('X') {
                return true;
            }
        }
    }
    false
}

#[cfg(not(windows))]
fn detect_x11_display(env: &SessionEnv) -> Option<String> {
    if let Some(value) = env.get("DISPLAY") {
        return Some(value.to_string());
    }

    let entries = fs::read_dir("/tmp/.X11-unix").ok()?;
    let mut best: Option<u32> = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with('X') {
            continue;
        }
        let Ok(num) = name[1..].parse::<u32>() else {
            continue;
        };
        best = Some(best.map(|cur| cur.max(num)).unwrap_or(num));
    }
    best.map(|n| format!(":{n}"))
}

#[cfg(not(windows))]
fn detect_desktop(env: &SessionEnv) -> DesktopFlavor {
    let desktop = env
        .get("XDG_CURRENT_DESKTOP")
        .map(str::to_string)
        .or_else(|| env::var("DESKTOP_SESSION").ok())
        .unwrap_or_default()
        .to_ascii_lowercase();

    if desktop.contains("kde") || desktop.contains("plasma") {
        DesktopFlavor::Kde
    } else if desktop.contains("gnome") {
        DesktopFlavor::Gnome
    } else if desktop.contains("sway") {
        DesktopFlavor::Sway
    } else if desktop.contains("hypr") {
        DesktopFlavor::Hyprland
    } else if desktop.contains("xfce") {
        DesktopFlavor::Xfce
    } else if desktop.contains("cinnamon") {
        DesktopFlavor::Cinnamon
    } else if desktop.contains("mate") {
        DesktopFlavor::Mate
    } else if desktop.contains("lxde") {
        DesktopFlavor::Lxde
    } else if desktop.contains("lxqt") {
        DesktopFlavor::Lxqt
    } else {
        DesktopFlavor::Unknown
    }
}
