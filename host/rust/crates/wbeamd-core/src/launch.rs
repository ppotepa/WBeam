//! What a start asks for: mode, capture backend and picture size.

use super::*;

/// Largest even landscape size with the dimensions of `size`. The client
/// plays in landscape, EVDI only offers landscape modes, and the encoders need
/// even dimensions.
pub(crate) fn landscape_size(size: &str) -> Option<String> {
    let lower = size.trim().to_ascii_lowercase();
    let (a, b) = lower.split_once('x')?;
    let (a, b) = (a.parse::<u32>().ok()?, b.parse::<u32>().ok()?);
    let (width, height) = (a.max(b) & !1, a.min(b) & !1);
    (height > 0).then(|| format!("{width}x{height}"))
}

/// Size the streamer runs at. A virtual monitor matches the device unless the
/// caller of /start named a size.
pub(crate) fn select_launch_size(
    configured: &str,
    explicit: Option<&str>,
    detected: Option<&str>,
    virtual_mode: bool,
    landscape_only: bool,
) -> String {
    let chosen = if virtual_mode {
        explicit.or(detected).unwrap_or(configured)
    } else {
        configured
    };
    if landscape_only {
        if let Some(size) = landscape_size(chosen) {
            return size;
        }
    }
    chosen.to_string()
}

/// `size`, or the largest even size of the same shape that the device can play.
pub(crate) fn playable_size(size: &str, limit: adb::DecoderLimit) -> String {
    let parsed = size
        .split_once('x')
        .and_then(|(w, h)| Some((w.parse::<u64>().ok()?, h.parse::<u64>().ok()?)));
    let Some((width, height)) = parsed.filter(|(w, h)| *w > 0 && *h > 0) else {
        return size.to_string();
    };
    let (mut max_width, mut max_height) = (u64::from(limit.width), u64::from(limit.height));
    if limit.turns && (height > width) != (max_height > max_width) {
        std::mem::swap(&mut max_width, &mut max_height);
    }
    let enough_blocks = |width: u64, height: u64| {
        let (block_width, block_height) = (u64::from(limit.block.0), u64::from(limit.block.1));
        width.div_ceil(block_width) * height.div_ceil(block_height) <= limit.blocks
    };
    if width <= max_width && height <= max_height && enough_blocks(width, height) {
        return size.to_string();
    }
    let widest = width.min(max_width).min(max_height * width / height) & !1;
    (2..=widest)
        .rev()
        .step_by(2)
        .map(|fitted| (fitted, (fitted * height / width) & !1))
        .take_while(|(_, height)| *height > 0)
        .find(|(width, height)| enough_blocks(*width, *height))
        .map_or_else(|| size.to_string(), |(width, height)| format!("{width}x{height}"))
}

/// Pixels of the picture per inch, once it fills the device's screen. Android's
/// own density, so the desktop draws things about as large as apps do.
pub(crate) fn picture_dpi(size: &str, screen: &adb::DeviceScreen) -> Option<u32> {
    let sides = |size: &str| {
        let (a, b) = size.split_once('x')?;
        let (a, b) = (a.parse::<f64>().ok()?, b.parse::<f64>().ok()?);
        (a > 0.0 && b > 0.0).then(|| (a.max(b), a.min(b)))
    };
    let ((width, height), (screen_width, screen_height)) = (sides(size)?, sides(&screen.size)?);
    let enlarged = (screen_width / width).min(screen_height / height);
    // The range that the streamer takes.
    Some((f64::from(screen.dpi?) / enlarged).round().clamp(30.0, 2_000.0) as u32)
}

/// How a session is launched, beyond `ActiveConfig`. Every restart of the
/// session reuses it; only /start changes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchRequest {
    pub(crate) display_mode: String,
    /// `None` selects the backend automatically.
    pub(crate) capture_backend: Option<String>,
    /// Size named by /start; wins over the detected device size.
    pub(crate) explicit_size: Option<String>,
    /// The screen to mirror, such as DP-1. `None` is the main one.
    pub(crate) monitor: Option<String>,
}

impl Default for LaunchRequest {
    fn default() -> Self {
        #[cfg(windows)]
        let display_mode = match WindowsProfile::current() {
            WindowsProfile::Standard => "duplicate",
            // A client reconnecting after a daemon restart has no mode.
            // Starting a desktop stream must be an explicit choice.
            WindowsProfile::Preview => "benchmark_game",
        };
        #[cfg(not(windows))]
        let display_mode = "duplicate";
        Self {
            display_mode: display_mode.to_string(),
            capture_backend: None,
            explicit_size: None,
            monitor: None,
        }
    }
}

impl LaunchRequest {
    #[cfg(windows)]
    pub(crate) fn is_benchmark(&self) -> bool {
        self.display_mode == "benchmark_game"
    }

    pub(crate) fn mode(&self) -> display_backends::DisplayMode {
        display_backends::normalize_requested_mode(Some(&self.display_mode))
    }

    pub(crate) fn is_landscape_only(&self, capture_backend: &str) -> bool {
        self.mode().is_virtual() || capture_backend == "evdi"
    }
}

/// Session options of one /start. An absent or blank value keeps what the
/// session already uses.
#[derive(Debug, Clone, Default)]
pub struct StartOverrides {
    pub display_mode: Option<String>,
    pub capture_backend: Option<String>,
    pub monitor: Option<String>,
}

impl StartOverrides {
    /// Reject unknown names, so that callers can do it before touching a session.
    pub fn validate(&self) -> Result<(), CoreError> {
        self.apply_to(&LaunchRequest::default()).map(|_| ())
    }

    pub(crate) fn apply_to(&self, current: &LaunchRequest) -> Result<LaunchRequest, CoreError> {
        let given = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        let mut launch = current.clone();
        if let Some(mode) = given(&self.display_mode) {
            // Who says what the device is for names the screen too, or means
            // the main one.
            launch.monitor = None;
            let normalized = DaemonCore::normalize_display_mode(Some(&mode));
            #[cfg(windows)]
            if WindowsProfile::current() == WindowsProfile::Preview
                && normalized == "duplicate" && !mode.eq_ignore_ascii_case("duplicate")
            {
                return Err(CoreError::UnsupportedHost(format!("Unknown preview display mode: {mode}")));
            }
            launch.display_mode = normalized.to_string();
        }
        if let Some(backend) = given(&self.capture_backend) {
            launch.capture_backend =
                DaemonCore::parse_capture_backend(&backend)?.map(str::to_string);
        }
        if let Some(monitor) = given(&self.monitor) {
            // It becomes an argument of the streamer.
            let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte);
            if cfg!(windows) || monitor.len() > 64 || monitor.starts_with('-') || !monitor.bytes().all(plain) {
                return Err(ValidationError::InvalidMonitor(monitor).into());
            }
            launch.monitor = Some(monitor);
        }
        Ok(launch)
    }
}

impl DaemonCore {
    fn normalize_display_mode(mode: Option<&str>) -> &'static str {
        #[cfg(windows)]
        if mode
            .map(|v| {
                let normalized = v.trim();
                normalized.eq_ignore_ascii_case("benchmark_game")
                    || normalized.eq_ignore_ascii_case("benchmark")
            })
            .unwrap_or(false)
        {
            return "benchmark_game";
        }
        display_backends::normalize_requested_mode(mode).as_str()
    }

    /// `Ok(None)` is automatic selection.
    fn parse_capture_backend(raw: &str) -> Result<Option<&'static str>, ValidationError> {
        let name = raw.trim();
        match name.to_lowercase().as_str() {
            "auto" => Ok(None),
            #[cfg(windows)]
            "windows" => Ok(Some("windows")),
            "wayland" | "wayland_portal" | "wayland-portal" => Ok(Some("wayland_portal")),
            "evdi" => Ok(Some("evdi")),
            "gnome" => Ok(Some("gnome")),
            "kde" => Ok(Some("kde")),
            "wlroots" => Ok(Some("wlroots")),
            _ => Err(ValidationError::InvalidCaptureBackend(name.to_string())),
        }
    }

    /// Backend that a /start with `overrides` would use.
    pub async fn planned_capture_backend(
        &self,
        overrides: &StartOverrides,
    ) -> Result<String, CoreError> {
        let launch = overrides.apply_to(&self.inner.lock().await.launch)?;
        Ok(self.resolve_start_capture_backend(&launch))
    }

    pub async fn launch_request(&self) -> LaunchRequest {
        self.inner.lock().await.launch.clone()
    }

    /// Continue another session of the same device, e.g. after a port change.
    pub async fn adopt_launch_request(&self, launch: LaunchRequest) {
        self.inner.lock().await.launch = launch;
    }

    pub(crate) async fn ensure_start_supported(
        &self,
        capture_backend: &str,
        #[cfg(windows)] launch: &LaunchRequest,
        #[cfg(windows)] cursor_mode: &str,
    ) -> Result<(), CoreError> {
        #[cfg(windows)]
        if launch.is_benchmark() {
            return Ok(());
        }
        // Never fall back silently: the *selected* backend has to be present.
        let host = self.host.get();
        #[cfg(windows)]
        let reason = if capture_backend != "windows" || !host.supports_capture_backend(capture_backend) {
            format!("capture backend '{capture_backend}' is unsupported or unavailable. {}", host.unsupported_reason())
        } else if cursor_mode == "metadata" {
            "Windows capture supports embedded and hidden cursor modes".to_string()
        } else if launch.mode().is_virtual() {
            let probe = display_backends::windows::probe_virtual_monitor(&host).await;
            if probe.supported {
                return Ok(());
            }
            probe.hint
        } else {
            return Ok(());
        };
        #[cfg(not(windows))]
        let reason = if host.session == host_probe::SessionKind::X11 {
            host.unsupported_reason()
        } else if !matches!(capture_backend, "gnome" | "kde" | "wlroots" | "evdi" | "wayland_portal")
            || !host.supports_capture_backend(capture_backend)
        {
            format!(
                "The capture backend '{capture_backend}' is not available on this computer. \
                 Choose Automatic in the device's options and start again."
            )
        } else {
            return Ok(());
        };
        let mut inner = self.inner.lock().await;
        // A refused request leaves a running stream alone.
        if inner.is_inactive() {
            inner.state = STATE_IDLE.to_string();
            inner.last_error = reason.clone();
        }
        Err(CoreError::UnsupportedHost(reason))
    }

    pub(crate) async fn resolve_launch_size(
        &self,
        cfg: &ActiveConfig,
        launch: &LaunchRequest,
        capture_backend: &str,
    ) -> (String, Option<u32>, bool) {
        let virtual_mode = launch.mode().is_virtual();
        let serial = self.target_serial.as_deref();
        let (screen, limit, wifi) = tokio::join!(
            async {
                if virtual_mode {
                    adb::device_screen(serial).await
                } else {
                    None
                }
            },
            adb::decoder_limit(serial, &cfg.encoder),
            adb::over_wifi(serial),
        );
        let detected = screen.as_ref().map(|screen| screen.size.as_str());
        if virtual_mode && launch.explicit_size.is_none() && detected.is_none() {
            warn!(
                serial = serial.unwrap_or("auto"),
                configured = %cfg.size,
                "virtual mode: could not detect target device resolution; using configured size"
            );
        }
        let size = select_launch_size(
            &cfg.size,
            launch.explicit_size.as_deref(),
            detected,
            virtual_mode,
            launch.is_landscape_only(capture_backend),
        );
        let wanted = size;
        let size = limit.map_or_else(|| wanted.clone(), |limit| playable_size(&wanted, limit));
        if size != wanted {
            info!(serial = serial.unwrap_or("auto"), %wanted, launch = %size, ?limit,
                "the device cannot play the wanted size");
        }
        if size != cfg.size {
            info!(
                serial = self.target_serial.as_deref().unwrap_or("auto"),
                configured = %cfg.size,
                detected = detected.unwrap_or("-"),
                launch = %size,
                "stream size differs from the configured size"
            );
        }
        let dpi = screen.and_then(|screen| picture_dpi(&size, &screen));
        (size, dpi, wifi)
    }

    /// The backend the user named, in the start or with WBEAM_CAPTURE_BACKEND,
    /// or else the best one of this computer for the mode.
    pub(crate) fn resolve_start_capture_backend(&self, launch: &LaunchRequest) -> String {
        let host = self.host.get();
        #[cfg(windows)]
        if launch.is_benchmark() {
            return "windows".to_string();
        }
        let extends = launch.mode() == display_backends::DisplayMode::VirtualMonitor;
        // A display of the desktop's own, without a question to the user.
        let own = || ["gnome", "kde", "wlroots"].into_iter().find(|name| host.supports_capture_backend(name));
        let known = |name: Option<&str>| {
            name.and_then(|raw| Self::parse_capture_backend(raw).ok())
                .flatten()
        };
        let setting = wbeam_setting(&self.settings, "WBEAM_CAPTURE_BACKEND");
        known(launch.capture_backend.as_deref())
            .or_else(|| known(setting.as_deref()))
            // Sway's own way only adds a display: the portal mirrors.
            .filter(|name| extends || *name != "wlroots")
            .or_else(|| extends.then(own).flatten())
            .unwrap_or(host.capture_mode_name())
            .to_string()
    }

    /// Compare the backend that is really used, so that naming the one already
    /// running does not restart the stream.
    pub(crate) fn is_same_launch(&self, a: &LaunchRequest, b: &LaunchRequest) -> bool {
        a.display_mode == b.display_mode
            && a.explicit_size == b.explicit_size
            && self.resolve_start_capture_backend(a) == self.resolve_start_capture_backend(b)
            && (a.mode().is_virtual() || a.monitor == b.monitor)
    }

    /// Turn a portrait size around before validation clamps its height.
    pub(crate) fn oriented_patch(&self, mut patch: ConfigPatch, launch: &LaunchRequest) -> ConfigPatch {
        let backend = self.resolve_start_capture_backend(launch);
        if launch.is_landscape_only(&backend) {
            patch.size = patch.size.map(|size| landscape_size(&size).unwrap_or(size));
        }
        patch
    }
}
