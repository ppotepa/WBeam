use crate::{
    adb::{self, Device},
    device_name::device_of,
    host::{self, DisplayMode, Host, HostClient, Session},
    prefs::{self, Preferences, Profile, StreamOptions, Theme},
    touch::{SessionKey, TouchSessions},
};
use eframe::egui::{self, vec2, Button, Color32, Frame, RichText, Ui};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

const DISCOVERY_INTERVAL: Duration = Duration::from_secs(8);
const ACTIVE_INTERVAL: Duration = Duration::from_secs(1);

struct Task<T>(Option<Receiver<Result<T, String>>>);

impl<T> Default for Task<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T: Send + 'static> Task<T> {
    fn busy(&self) -> bool {
        self.0.is_some()
    }

    fn run(
        &mut self,
        ctx: &egui::Context,
        job: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) {
        if self.busy() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.0 = Some(rx);
        let worker_ctx = ctx.clone();
        let spawned = std::thread::Builder::new().spawn(move || {
            if tx.send(job()).is_ok() {
                worker_ctx.request_repaint();
            }
        });
        if spawned.is_err() {
            crate::diagnostics::record("could not create background thread");
            // receive() handles a disconnected worker as a recoverable error.
            ctx.request_repaint();
        }
    }

    fn receive(&mut self) -> Option<Result<T, String>> {
        let result = match self.0.as_ref()?.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => {
                Err("The background task ended unexpectedly.".into())
            }
        };
        self.0 = None;
        Some(result)
    }
}

struct StreamPoll {
    revision: u64,
    results: Vec<(String, Result<Option<Session>, String>)>,
}

enum ActionResult {
    Stream(Session),
    Installed,
}

#[derive(Default)]
struct Wireless {
    open: bool,
    pairing_address: String,
    pairing_code: String,
    connect_address: String,
    task: Task<&'static str>,
    result: Option<Result<&'static str, String>>,
}

struct Options {
    title: String,
    serial: String,
    value: StreamOptions,
}

pub struct Panel {
    api: HostClient,
    host: Option<Result<Host, String>>,
    devices: Vec<Device>,
    scan_error: Option<String>,
    scanned: bool,
    sessions: BTreeMap<String, Session>,
    stale_stats: BTreeSet<String>,
    host_task: Task<Host>,
    scan_task: Task<Vec<Device>>,
    stats_task: Task<StreamPoll>,
    host_due: Instant,
    scan_due: Instant,
    stats_due: Instant,
    revision: u64,
    action: Task<ActionResult>,
    action_label: Option<(String, &'static str)>,
    notices: BTreeMap<String, Result<&'static str, String>>,
    touch: TouchSessions,
    touch_requested: BTreeSet<String>,
    wireless: Wireless,
    options: Option<Options>,
    settings: bool,
    preferences: Preferences,
    preferences_path: Option<PathBuf>,
    settings_error: Option<String>,
    #[cfg(windows)]
    tray: Option<tray_icon::TrayIcon>,
    #[cfg(windows)]
    autostart: bool,
}

impl Default for Panel {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            api: HostClient::new(host::control_port()),
            host: None,
            devices: Vec::new(),
            scan_error: None,
            scanned: false,
            sessions: BTreeMap::new(),
            stale_stats: BTreeSet::new(),
            host_task: Task::default(),
            scan_task: Task::default(),
            stats_task: Task::default(),
            host_due: now,
            scan_due: now,
            stats_due: now,
            revision: 0,
            action: Task::default(),
            action_label: None,
            notices: BTreeMap::new(),
            touch: TouchSessions::default(),
            touch_requested: BTreeSet::new(),
            wireless: Wireless::default(),
            options: None,
            settings: false,
            preferences: Preferences::default(),
            preferences_path: None,
            settings_error: None,
            #[cfg(windows)]
            tray: None,
            #[cfg(windows)]
            autostart: false,
        }
    }
}

impl Panel {
    pub fn open(ctx: &egui::Context) -> Self {
        let preferences_path = prefs::settings_path();
        let preferences = preferences_path
            .as_deref()
            .map(Preferences::load)
            .unwrap_or_default();
        preferences.theme.apply(ctx);
        let mut panel = Self::default();
        panel.preferences = preferences;
        panel.preferences_path = preferences_path;
        #[cfg(windows)]
        {
            panel.autostart = !crate::preview() && crate::tray::enabled();
            match crate::tray::create(ctx) {
                Ok(icon) => panel.tray = Some(icon),
                Err(error) => panel.settings_error = Some(format!("Tray unavailable. {error}")),
            }
        }
        panel
    }

    fn host_running(&self) -> bool {
        matches!(self.host, Some(Ok(_)))
    }

    fn poll_host(&mut self, ctx: &egui::Context) {
        let api = self.api.clone();
        self.host_task.run(ctx, move || api.probe());
    }

    fn refresh(&mut self, ctx: &egui::Context) {
        self.poll_host(ctx);
        self.scan_task.run(ctx, adb::scan);
        self.stats_due = Instant::now();
    }

    fn tick(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if let Some(result) = self.host_task.receive() {
            if result.is_ok() && !self.host_running() {
                self.stats_due = now;
            }
            self.host = Some(result);
            self.host_due = now + DISCOVERY_INTERVAL;
        }
        if let Some(result) = self.scan_task.receive() {
            self.scanned = true;
            self.scan_due = now + DISCOVERY_INTERVAL;
            match result {
                Ok(devices) => {
                    if self
                        .devices
                        .iter()
                        .map(|dev| &dev.serial)
                        .ne(devices.iter().map(|dev| &dev.serial))
                    {
                        self.revision += 1;
                        self.stats_due = now;
                    }
                    self.devices = devices;
                    self.touch_requested.retain(|serial| {
                        self.devices
                            .iter()
                            .any(|device| device.serial == *serial && device.ready())
                    });
                    self.scan_error = None;
                }
                Err(error) => self.scan_error = Some(error),
            }
        }
        self.receive_actions(now);
        self.receive_stats(now);

        let mut next = None;
        let mut schedule = |due: Instant| {
            next = Some(next.map_or(due, |current: Instant| current.min(due)));
        };
        if !self.host_task.busy() {
            if now >= self.host_due {
                self.poll_host(ctx);
            } else {
                schedule(self.host_due);
            }
        }
        if !self.scan_task.busy() {
            if now >= self.scan_due {
                self.scan_task.run(ctx, adb::scan);
            } else {
                schedule(self.scan_due);
            }
        }
        let serials = self.session_serials();
        if self.host_running() && !serials.is_empty() && !self.stats_task.busy() {
            if now >= self.stats_due {
                self.poll_stats(ctx, serials);
            } else {
                schedule(self.stats_due);
            }
        }
        if let Some(next) = next {
            ctx.request_repaint_after(next.saturating_duration_since(now));
        }
    }

    fn session_serials(&self) -> BTreeSet<String> {
        let changing = self
            .action_label
            .as_ref()
            .map(|(serial, _)| serial.as_str());
        self.devices
            .iter()
            .filter(|device| device.ready())
            .map(|device| &device.serial)
            .chain(
                self.sessions
                    .iter()
                    .filter(|(_, session)| session.is_active())
                    .map(|(serial, _)| serial),
            )
            .filter(|serial| Some(serial.as_str()) != changing)
            .cloned()
            .collect()
    }

    fn poll_stats(&mut self, ctx: &egui::Context, serials: BTreeSet<String>) {
        let revision = self.revision;
        let api = self.api.clone();
        self.stats_task.run(ctx, move || {
            Ok(StreamPoll {
                revision,
                results: serials
                    .into_iter()
                    .map(|serial| {
                        let result = api.metrics(&serial);
                        (serial, result)
                    })
                    .collect(),
            })
        });
    }

    fn receive_stats(&mut self, now: Instant) {
        let Some(result) = self.stats_task.receive() else {
            return;
        };
        if let Ok(poll) = result {
            if poll.revision != self.revision {
                self.stats_due = now;
                return;
            }
            for (serial, result) in poll.results {
                match result {
                    Ok(session) => {
                        self.stale_stats.remove(&serial);
                        if !session.as_ref().is_some_and(Session::is_active) {
                            self.touch.forget(&serial);
                        } else {
                            self.touch_requested.remove(&serial);
                        }
                        if let Some(session) = session {
                            self.sessions.insert(serial, session);
                        } else {
                            self.sessions.remove(&serial);
                        }
                    }
                    Err(_) => {
                        self.stale_stats.insert(serial);
                    }
                }
            }
        }
        self.stats_due = now
            + if self.sessions.values().any(Session::is_active) {
                ACTIVE_INTERVAL
            } else {
                DISCOVERY_INTERVAL
            };
    }

    fn receive_actions(&mut self, now: Instant) {
        if let Some(result) = self.wireless.task.receive() {
            self.wireless.result = Some(result);
            self.scan_due = now;
        }
        if let Some(result) = self.action.receive() {
            let Some((serial, _)) = self.action_label.take() else {
                return;
            };
            self.revision += 1;
            self.stats_due = now;
            match result {
                Ok(ActionResult::Stream(reply)) => {
                    self.stale_stats.remove(&serial);
                    if reply.belongs_to(&serial) {
                        self.sessions.insert(serial, reply);
                    } else {
                        self.sessions.remove(&serial);
                    }
                }
                Ok(ActionResult::Installed) => {
                    self.notices.insert(serial, Ok("WayBeam app installed."));
                    self.scan_due = now;
                }
                Err(error) => {
                    self.notices.insert(serial, Err(error));
                }
            }
        }
    }

    fn act(
        &mut self,
        ctx: &egui::Context,
        serial: &str,
        description: &'static str,
        job: impl FnOnce(String) -> Result<ActionResult, String> + Send + 'static,
    ) {
        if self.action.busy() {
            return;
        }
        self.revision += 1;
        self.notices.remove(serial);
        self.action_label = Some((serial.into(), description));
        let serial = serial.to_owned();
        self.action.run(ctx, move || job(serial));
    }

    fn start(&mut self, ctx: &egui::Context, serial: &str, mode: DisplayMode) {
        let api = self.api.clone();
        let touch = self.touch.clone();
        let wants_touch =
            self.touch_requested.remove(serial) && !matches!(mode, DisplayMode::TestPattern);
        let options = self
            .preferences
            .devices
            .get(device_of(serial))
            .cloned()
            .unwrap_or_default();
        self.act(ctx, serial, "Starting display…", move |serial| {
            options.validate()?;
            adb::verify_ready(&serial)?;
            if wants_touch {
                adb::verify_touch(&serial)?;
            }
            if api
                .metrics(&serial)?
                .is_some_and(|session| session.is_active())
            {
                return Err("This device already has an active stream.".into());
            }
            touch.forget(&serial);
            let session = api.start(&serial, mode, &options)?;
            if !crate::WindowsProfile::current().accepts_session_port(session.stream_port) {
                return Err("The host assigned a stream port outside this profile.".into());
            }
            let key = SessionKey::capture(session.stream_port)?;
            let opened = (|| {
                api.wait_for_streamer(&serial, &session)?;
                touch.prepare(&serial, &key, wants_touch)?;
                adb::launch_stream(&serial, session.stream_port, api.port, key.value(), || {
                    api.verify_launch(&serial, &session, &key)
                })
            })();
            if let Err(error) = opened {
                touch.forget_launch(&serial, &key);
                return Err(match api.stop_if_current(&serial, &session, &key) {
                    Ok(()) => error,
                    Err(stop_error) => {
                        format!("{error} Could not stop the host stream. {stop_error}")
                    }
                });
            }
            Ok(ActionResult::Stream(session))
        });
    }

    fn save_preferences(&mut self) {
        if let Some(path) = self.preferences_path.as_deref() {
            self.settings_error = self.preferences.save(path).err();
        }
    }

    fn header(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(crate::app_name())
                    .strong()
                    .size(if crate::preview() { 19.0 } else { 27.0 }),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.toggle_value(&mut self.settings, "Settings");
                if ui
                    .button("Refresh")
                    .on_hover_text("Check the host and Android connections")
                    .clicked()
                {
                    self.refresh(ui.ctx());
                }
            });
        });
        let host_name = self
            .host
            .as_ref()
            .and_then(|host| host.as_ref().ok())
            .map(|host| host.host_name.as_str());
        ui.weak(match host_name {
            Some(name) => format!("Android devices as displays for {name}"),
            None => "Android devices as displays for this PC".into(),
        });
    }

    fn settings_card(&mut self, ui: &mut Ui) {
        card(ui, |ui| {
            ui.strong("Appearance");
            ui.horizontal(|ui| {
                for (theme, name) in [
                    (Theme::System, "System"),
                    (Theme::Light, "Light"),
                    (Theme::Dark, "Dark"),
                ] {
                    if ui
                        .selectable_label(self.preferences.theme == theme, name)
                        .clicked()
                    {
                        self.preferences.theme = theme;
                        theme.apply(ui.ctx());
                        self.save_preferences();
                    }
                }
            });
            #[cfg(windows)]
            {
                if !crate::preview()
                    && ui
                        .checkbox(&mut self.autostart, "Open WayBeam when I sign in")
                        .changed()
                {
                    if let Err(error) = crate::tray::set_enabled(self.autostart) {
                        self.autostart = crate::tray::enabled();
                        self.settings_error =
                            Some(format!("Could not update Windows startup. {error}"));
                    }
                }
                if self.tray.is_some() && ui.button("Hide in system tray").clicked() {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Visible(false));
                }
            }
            ui.weak("Local control address");
            ui.monospace(format!("127.0.0.1:{}", self.api.port));
        });
    }

    fn host_card(&mut self, ui: &mut Ui) {
        card(ui, |ui| {
            let can_start = matches!(self.host, Some(Err(_)));
            ui.horizontal(|ui| {
                ui.strong("Local service");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if can_start
                        && ui
                            .add_enabled(!self.host_task.busy(), Button::new("Start host"))
                            .clicked()
                    {
                        let api = self.api.clone();
                        self.host_task.run(ui.ctx(), move || api.launch());
                    }
                });
            });
            match &self.host {
                None => {
                    ui.weak("Checking the WayBeam host…");
                }
                Some(Ok(host)) if host.can_mirror() => {
                    ui.colored_label(green(ui), "Ready for Windows screen capture");
                }
                Some(Ok(_)) => {
                    ui.label("Screen capture is unavailable on this host.");
                }
                Some(Err(_)) if self.host_task.busy() => {
                    ui.weak("Checking the WayBeam host…");
                }
                Some(Err(error)) => {
                    ui.label(format!("Host unavailable on port {}.", self.api.port));
                    ui.weak(error);
                }
            }
        });
    }

    fn device_card(&mut self, ui: &mut Ui, device: &Device) {
        let serial = &device.serial;
        let session = self.sessions.get(serial);
        let active = session.is_some_and(Session::is_active);
        let running = self.host_running();
        let host = self.host.as_ref().and_then(|status| status.as_ref().ok());
        let can_mirror = host.is_some_and(Host::can_mirror);
        let can_extend = host.is_some_and(Host::can_extend);
        let extend_hint = host
            .and_then(|host| host.virtual_display.as_ref())
            .map(|display| display.install_hint.as_str())
            .filter(|hint| !hint.is_empty())
            .unwrap_or("The Windows virtual display driver is unavailable.");
        let can_use_adb = device.ready() && self.scan_error.is_none() && !self.action.busy();
        let needs_app = device.app_installed == Some(false);
        let notice = self.notices.get(serial);
        let pending = self
            .action_label
            .as_ref()
            .filter(|(target, _)| target == serial)
            .map(|(_, label)| *label);
        let mut options = false;
        let mut start = false;
        let mut test_pattern = false;
        let mut extend = false;
        let mut stop = false;
        let mut install = false;
        let mut touch = self.touch_requested.contains(serial);
        card(ui, |ui| {
            ui.horizontal(|ui| {
                device_icon(ui);
                ui.vertical(|ui| {
                    ui.add(
                        egui::Label::new(RichText::new(device.title()).strong().size(17.0))
                            .truncate(),
                    );
                    ui.weak(device.transport());
                })
                .response
                .on_hover_text(serial);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    options = ui.button("Options").clicked();
                });
            });
            if let Some(pending) = pending {
                ui.label(pending);
            } else if active {
                if running && !self.stale_stats.contains(serial) {
                    draw_session(ui, session.expect("active session"));
                } else {
                    ui.weak("Stream status is temporarily unavailable.");
                }
            } else {
                match device.state.as_str() {
                    "device" if needs_app && crate::preview() => {
                        ui.label(adb::PREVIEW_INSTALL);
                    }
                    "device" if needs_app => {
                        ui.label("Install the WayBeam app to mirror this screen.");
                    }
                    "device" if self.scan_error.is_some() => {
                        ui.weak("Device connection could not be verified.");
                    }
                    "device" if device.app_installed.is_none() => {
                        ui.label("ADB connected. Could not check for the WayBeam app.");
                    }
                    "device" => {
                        ui.colored_label(green(ui), "Ready");
                    }
                    "unauthorized" | "authorizing" => {
                        ui.label("Unlock the device and allow USB debugging.");
                    }
                    "offline" => {
                        ui.label("Offline. Reconnect the device.");
                    }
                    "disconnected" => {
                        ui.label("Android device disconnected.");
                    }
                    "no permissions" => {
                        ui.label("ADB does not have permission to access this device.");
                    }
                    state => {
                        ui.label(format!("ADB state: {state}"));
                    }
                }
            }
            if let Some(session) =
                session.filter(|item| item.state == "ERROR" && !item.last_error.is_empty())
            {
                ui.colored_label(ui.visuals().error_fg_color, &session.last_error);
            }
            if let Some(notice) = notice {
                draw_notice(ui, notice);
            }
            if active {
                let stopping = session.is_some_and(|item| item.state == "STOPPING");
                stop = ui
                    .add_enabled(
                        running && !stopping && !self.action.busy(),
                        wide_button(ui, "Stop display", false),
                    )
                    .clicked();
            } else if needs_app && device.ready() {
                if !crate::preview() {
                    install = ui
                        .add_enabled(can_use_adb, wide_button(ui, "Install Android app", true))
                        .clicked();
                }
            } else {
                if crate::preview() {
                    test_pattern = ui
                        .add_enabled(
                            can_mirror && can_use_adb,
                            wide_button(ui, "Stream test pattern", true),
                        )
                        .on_hover_text("Send an animated scene with desktop capture and touch off.")
                        .clicked();
                }
                ui.columns(2, |columns| {
                    extend = columns[0]
                        .add_enabled(
                            can_extend && can_use_adb,
                            wide_button(&columns[0], "Extend desktop", !crate::preview()),
                        )
                        .on_disabled_hover_text(extend_hint)
                        .clicked();
                    start = columns[1]
                        .add_enabled(
                            can_mirror && can_use_adb,
                            wide_button(
                                &columns[1],
                                "Mirror a screen",
                                !can_extend && !crate::preview(),
                            ),
                        )
                        .clicked();
                });
                if device.ready() && device.transport() == "USB" {
                    ui.add_enabled(
                        can_mirror && can_use_adb,
                        egui::Checkbox::new(&mut touch, "Allow touch control for this session"),
                    )
                    .on_hover_text("Requires Android 7 or later over USB.");
                }
            }
        });
        if touch {
            self.touch_requested.insert(serial.clone());
        } else {
            self.touch_requested.remove(serial);
        }
        if options {
            self.options = Some(Options {
                title: device.title().into(),
                serial: serial.clone(),
                value: self
                    .preferences
                    .devices
                    .get(device_of(serial))
                    .cloned()
                    .unwrap_or_default(),
            });
        }
        if test_pattern {
            self.start(ui.ctx(), serial, DisplayMode::TestPattern);
        } else if start {
            self.start(ui.ctx(), serial, DisplayMode::Mirror);
        }
        if extend {
            self.start(ui.ctx(), serial, DisplayMode::Extend);
        }
        if stop {
            let api = self.api.clone();
            self.touch.forget(serial);
            self.act(ui.ctx(), serial, "Stopping display…", move |serial| {
                api.stop(&serial).map(ActionResult::Stream)
            });
        }
        if install {
            self.install(ui.ctx(), serial);
        }
    }

    fn install(&mut self, ctx: &egui::Context, serial: &str) {
        self.act(ctx, serial, "Installing the Android app…", |serial| {
            adb::install(&serial).map(|_| ActionResult::Installed)
        });
    }

    fn devices_view(&mut self, ui: &mut Ui) {
        if let Some(error) = &self.scan_error {
            card(ui, |ui| {
                ui.strong("Could not scan Android devices");
                ui.label("Check Android platform-tools and the ADB connection, then refresh.");
                ui.weak(error);
            });
        }
        let mut cards = self.devices.clone();
        cards.extend(self.sessions.iter().filter_map(|(serial, session)| {
            (session.is_active()
                && !self.devices.iter().any(|device| {
                    device_of(&device.serial) == device_of(serial)
                        && self
                            .sessions
                            .get(&device.serial)
                            .is_some_and(Session::is_active)
                }))
            .then(|| Device {
                serial: serial.clone(),
                state: "disconnected".into(),
                ..Device::default()
            })
        }));
        if cards.is_empty() && self.scan_error.is_none() {
            card(ui, |ui| {
                ui.heading(if self.scanned {
                    "No Android devices found"
                } else {
                    "Looking for Android devices…"
                });
                ui.label("Connect a phone or tablet with USB and enable USB debugging in Android Developer options.");
                if ui
                    .add_enabled(!self.scan_task.busy(), Button::new("Scan devices"))
                    .clicked()
                {
                    self.scan_task.run(ui.ctx(), adb::scan);
                }
            });
        }
        for device in &cards {
            ui.push_id(&device.serial, |ui| self.device_card(ui, device));
        }
        if ui
            .add(wide_button(ui, "+  Add a device over Wi-Fi", false))
            .clicked()
        {
            self.wireless.open = true;
        }
    }

    fn options_window(&mut self, ctx: &egui::Context) {
        let Some(mut options) = self.options.take() else {
            return;
        };
        let mut open = true;
        let mut save = false;
        let mut install = false;
        let active = self
            .sessions
            .get(&options.serial)
            .is_some_and(Session::is_active);
        let can_install = !active
            && self.scan_error.is_none()
            && !self.action.busy()
            && self
                .devices
                .iter()
                .any(|device| device.serial == options.serial && device.ready());
        egui::Window::new("Display options")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(260.0)
            .show(ctx, |ui| {
                ui.strong(&options.title);
                ui.weak("Settings apply the next time this display starts.");
                egui::Grid::new("mirror_settings")
                    .spacing(vec2(12., 8.))
                    .show(ui, |ui| {
                        let profile_label = ui.label("Profile");
                        egui::ComboBox::from_id_salt("profile")
                            .selected_text(options.value.profile.label())
                            .show_ui(ui, |ui| {
                                for profile in [Profile::Default, Profile::Adaptive] {
                                    ui.selectable_value(
                                        &mut options.value.profile,
                                        profile,
                                        profile.label(),
                                    );
                                }
                            })
                            .response
                            .labelled_by(profile_label.id);
                        ui.end_row();
                        let resolution = ui.label("Resolution");
                        ui.add(
                            egui::TextEdit::singleline(&mut options.value.size)
                                .desired_width(90.)
                                .char_limit(12)
                                .hint_text("1280x720"),
                        )
                        .labelled_by(resolution.id);
                        ui.end_row();
                        let fps = ui.label("Frame rate");
                        ui.add(
                            egui::DragValue::new(&mut options.value.fps)
                                .range(24..=120)
                                .suffix(" FPS"),
                        )
                        .labelled_by(fps.id);
                        ui.end_row();
                        let bitrate = ui.label("Bitrate");
                        ui.add(
                            egui::DragValue::new(&mut options.value.bitrate_kbps)
                                .range(1_000..=300_000)
                                .speed(250)
                                .suffix(" kbps"),
                        )
                        .labelled_by(bitrate.id);
                        ui.end_row();
                        ui.label("Encoder");
                        ui.label("H.264");
                        ui.end_row();
                    });
                let validation = options.value.validate();
                if let Err(error) = validation {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                ui.horizontal_wrapped(|ui| {
                    save = ui
                        .add_enabled(validation.is_ok(), Button::new("Save options"))
                        .clicked();
                    if crate::preview() {
                        ui.weak(adb::PREVIEW_INSTALL);
                    } else {
                        install = ui
                            .add_enabled(can_install, Button::new("Install Android app"))
                            .clicked();
                    }
                });
            });
        if save {
            self.preferences
                .devices
                .insert(device_of(&options.serial).into(), options.value.clone());
            self.save_preferences();
        }
        if install {
            self.install(ctx, &options.serial);
        }
        if open && !save && !install {
            self.options = Some(options);
        }
    }

    fn show(&mut self, ui: &mut Ui) {
        let background = if ui.visuals().dark_mode {
            Color32::from_rgb(25, 28, 25)
        } else {
            Color32::from_rgb(241, 242, 239)
        };
        egui::CentralPanel::default()
            .frame(Frame::new().fill(background).inner_margin(16))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 10.0);
                ui.spacing_mut().button_padding = vec2(10.0, 5.0);
                self.header(ui);
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if self.settings {
                            self.settings_card(ui);
                        }
                        if let Some(error) = &self.settings_error {
                            ui.colored_label(ui.visuals().error_fg_color, error);
                        }
                        self.host_card(ui);
                        self.devices_view(ui);
                    });
            });
        self.options_window(ui.ctx());
        self.wireless.show(ui.ctx());
    }
}

impl Wireless {
    fn show(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        egui::Window::new("Add a device over Wi-Fi")
            .open(&mut self.open)
            .collapsible(false)
            .resizable(false)
            .default_width(280.0)
            .show(ctx, |ui| {
                ui.label("On Android, open Wireless debugging in Developer options.");
                ui.add_enabled_ui(!self.task.busy(), |ui| {
                    ui.strong("Pair new device");
                    ui.weak("Open Pair device with pairing code on Android.");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.pairing_address)
                            .hint_text("Pairing address and port")
                            .char_limit(260),
                    )
                    .accessible_name("Pairing address and port");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.pairing_code)
                            .hint_text("Six-digit code")
                            .password(true)
                            .char_limit(6),
                    )
                    .accessible_name("Six-digit pairing code");
                    if ui.button("Pair").clicked() {
                        let address = self.pairing_address.clone();
                        let code = std::mem::take(&mut self.pairing_code);
                        self.result = None;
                        self.task.run(ctx, move || adb::pair(&address, &code));
                    }
                    ui.separator();
                    ui.strong("Connect paired device");
                    ui.weak("Use the IP address and port on the main Wireless debugging screen.");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.connect_address)
                            .hint_text("Connection address and port")
                            .char_limit(260),
                    )
                    .accessible_name("Connection address and port");
                    if ui.button("Connect").clicked() && !self.task.busy() {
                        let address = self.connect_address.clone();
                        self.result = None;
                        self.task.run(ctx, move || adb::connect(&address));
                    }
                });
                if self.task.busy() {
                    ui.weak("Waiting for Android…");
                }
                if let Some(result) = &self.result {
                    draw_notice(ui, result);
                }
            });
    }
}

fn draw_notice(ui: &mut Ui, notice: &Result<&str, String>) {
    match notice {
        Ok(text) => {
            ui.colored_label(green(ui), *text);
        }
        Err(text) => {
            ui.colored_label(ui.visuals().error_fg_color, text);
        }
    }
}

fn green(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(150, 210, 117)
    } else {
        Color32::from_rgb(44, 107, 28)
    }
}

fn card(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    let fill = if ui.visuals().dark_mode {
        Color32::from_rgb(35, 39, 35)
    } else {
        Color32::from_rgb(253, 253, 252)
    };
    Frame::group(ui.style())
        .fill(fill)
        .inner_margin(15)
        .corner_radius(12)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            contents(ui);
        });
}

fn wide_button(ui: &Ui, label: &'static str, primary: bool) -> Button<'static> {
    let text = RichText::new(label).strong();
    let button = if primary {
        Button::new(text.color(Color32::WHITE)).fill(Color32::from_rgb(43, 107, 27))
    } else {
        Button::new(text)
    };
    button.corner_radius(8).min_size(vec2(
        ui.available_width(),
        if primary { 43.0 } else { 34.0 },
    ))
}

fn device_icon(ui: &mut Ui) {
    let (area, _) = ui.allocate_exact_size(vec2(40., 40.), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(area, 9.0, ui.visuals().widgets.inactive.bg_fill);
    let phone = egui::Rect::from_center_size(area.center(), vec2(14., 22.));
    let text = ui.visuals().text_color();
    painter.rect_stroke(
        phone,
        3.0,
        egui::Stroke::new(1.6, text),
        egui::StrokeKind::Inside,
    );
    painter.circle_filled(phone.center_bottom() - vec2(0., 4.), 0.9, text);
}

fn draw_session(ui: &mut Ui, session: &Session) {
    let metrics = session.metrics.as_ref();
    let client = metrics.and_then(|m| m.client_connected);
    let has_picture = metrics.is_some_and(|m| {
        m.latest_client_metrics.is_some() && m.kpi.present_fps.is_some_and(|fps| fps > 0.0)
    });
    let state = match session.state.as_str() {
        "STARTING" => "Starting display…",
        "RECONNECTING" => "Reconnecting…",
        "STOPPING" => "Stopping display…",
        "STREAMING"
            if has_picture
                && session
                    .effective_runtime_config
                    .as_ref()
                    .is_some_and(|c| c.capture_backend == "benchmark_game") =>
        {
            "Streaming test pattern"
        }
        "STREAMING" if has_picture => "Mirroring",
        "STREAMING" if client == Some(false) => "Waiting for Android…",
        "STREAMING" => "Waiting for a picture…",
        other => other,
    };
    ui.colored_label(green(ui), RichText::new(state).strong());
    if let Some(config) = &session.effective_runtime_config {
        let encoder = if config.requested_encoder == "h264" {
            "H.264"
        } else {
            &config.requested_encoder
        };
        if !config.size.is_empty() && !encoder.is_empty() {
            ui.weak(format!("{} · {encoder}", config.size.replace('x', " × ")));
        }
    }
    if let Some(metrics) = metrics {
        ui.horizontal_wrapped(|ui| {
            if has_picture {
                if let Some(fps) = metrics.kpi.present_fps {
                    ui.label(format!("{fps:.1} FPS"));
                }
            }
            if metrics.bitrate_actual_bps > 0 {
                let detail = if metrics.bitrate_estimated {
                    " target"
                } else {
                    ""
                };
                ui.label(format!(
                    "{:.1} Mbps{detail}",
                    metrics.bitrate_actual_bps as f64 / 1_000_000.0
                ));
            }
            if metrics.kpi.e2e_latency_available {
                if let Some(latency) = metrics.kpi.e2e_latency_ms_p50 {
                    ui.label(format!("{latency:.0} ms"));
                }
            }
            if metrics.transport_runtime.seq > 0 {
                ui.label(format!("{} frames sent", metrics.transport_runtime.seq));
            }
            if metrics.stream_uptime_sec > 0 {
                let seconds = metrics.stream_uptime_sec;
                ui.weak(format!("{}:{:02}", seconds / 60, seconds % 60));
            }
        });
    }
}

impl eframe::App for Panel {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.tick(ctx);
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.show(ui);
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.touch.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{kittest::Queryable, Harness};

    fn fixture(windows: bool, device_state: &str) -> Panel {
        let mut panel = Panel::default();
        panel.api = HostClient::new(5123);
        panel.host = Some(Ok(Host {
            host_name: "Test PC".into(),
            supported: windows,
            available_backends: if windows {
                vec!["windows".into()]
            } else {
                Vec::new()
            },
            virtual_display: None,
        }));
        panel.devices = vec![Device {
            serial: "TabletABC".into(),
            state: device_state.into(),
            model: "Test Tablet".into(),
            app_installed: Some(true),
        }];
        panel
    }

    #[test]
    fn narrow_panel_exposes_settings_and_handles_missing_capture() {
        let mut ui = Harness::builder()
            .with_size(vec2(340., 520.))
            .build_ui_state(
                |ui, panel: &mut Panel| panel.show(ui),
                fixture(false, "unauthorized"),
            );
        ui.get_by_label("Android devices as displays for Test PC");
        ui.get_by_label("Screen capture is unavailable on this host.");
        ui.get_by_label("Unlock the device and allow USB debugging.");
        ui.get_by_label("Settings").click();
        ui.run();
        ui.get_by_label("127.0.0.1:5123");
        ui.get_by_label("Dark").click();
        ui.run();
        assert_eq!(
            ui.ctx.options(|o| o.theme_preference),
            egui::ThemePreference::Dark
        );
        assert!(!ui.state().host_task.busy());
        assert!(!ui.state().scan_task.busy());
    }

    #[test]
    fn ready_device_opens_options_with_touch_off() {
        let mut ui = Harness::builder()
            .with_size(vec2(340., 560.))
            .build_ui_state(
                |ui, panel: &mut Panel| panel.show(ui),
                fixture(true, "device"),
            );
        ui.get_by_label("Ready for Windows screen capture");
        ui.get_by_label("Test Tablet");
        ui.get_by_label("Mirror a screen");
        assert_eq!(
            ui.query_by_label("Stream test pattern").is_some(),
            crate::preview()
        );
        ui.get_by_label("Extend desktop");
        ui.get_by_label("Allow touch control for this session");
        assert!(ui.state().touch_requested.is_empty());
        ui.get_by_label("Options").click();
        ui.run();
        ui.get_by_label("H.264");
        ui.get_by_label("Save options").click();
        ui.run();
        assert_eq!(ui.state().preferences.devices["TabletABC"].size, "1280x720");
    }

    #[test]
    fn missing_app_offers_only_the_install_path_for_this_profile() {
        let mut panel = fixture(true, "device");
        panel.devices[0].app_installed = Some(false);
        let ui = Harness::builder()
            .with_size(vec2(480., 560.))
            .build_ui_state(|ui, panel: &mut Panel| panel.show(ui), panel);
        if crate::preview() {
            ui.get_by_label(adb::PREVIEW_INSTALL);
            assert!(ui.query_by_label("Install Android app").is_none());
            assert_eq!(host::control_port(), 25001);
            assert_eq!(adb::install("TEST01"), Err(adb::PREVIEW_INSTALL.to_owned()));
        } else {
            ui.get_by_label("Install Android app");
        }
    }

    #[test]
    fn live_device_shows_measured_stats_and_stop_action() {
        let mut panel = fixture(true, "device");
        panel.sessions.insert("TabletABC".into(), serde_json::from_str(r#"{
            "state":"STREAMING","stream_port":5002,"target_serial":"TabletABC",
            "effective_runtime_config":{"size":"1280x720","requested_encoder":"h264"},
            "metrics":{"client_connected":true,"latest_client_metrics":{},
            "bitrate_actual_bps":9000000,"kpi":{"present_fps":59.5,"e2e_latency_available":true,"e2e_latency_ms_p50":32}}
        }"#).unwrap());
        let ui = Harness::builder()
            .with_size(vec2(340., 560.))
            .build_ui_state(|ui, panel: &mut Panel| panel.show(ui), panel);
        ui.get_by_label("Mirroring");
        ui.get_by_label("1280 × 720 · H.264");
        ui.get_by_label("59.5 FPS");
        ui.get_by_label("9.0 Mbps");
        ui.get_by_label("32 ms");
        ui.get_by_label("Stop display");
    }

    #[test]
    fn wireless_form_exposes_separate_pairing_and_connection_actions() {
        let mut panel = fixture(true, "device");
        panel.wireless.open = true;
        let ui = Harness::builder()
            .with_size(vec2(340., 560.))
            .build_ui_state(|ui, panel: &mut Panel| panel.show(ui), panel);
        ui.get_by_label("Pair");
        ui.get_by_label("Connect");
        assert!(!ui.state().wireless.task.busy());
    }
}
