use crate::{background_command, device_name::device_of, exe_dir, prefs::StreamOptions};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    process::Stdio,
    thread,
    time::{Duration, Instant},
};

#[derive(Clone)]
pub struct HostClient {
    agent: ureq::Agent,
    pub port: u16,
    profile: crate::WindowsProfile,
}

#[derive(Debug, Deserialize)]
pub struct Host {
    pub host_name: String,
    pub supported: bool,
    pub available_backends: Vec<String>,
    #[serde(skip)]
    pub virtual_display: Option<VirtualDisplay>,
}

impl Host {
    pub fn can_mirror(&self) -> bool {
        self.supported
            && self
                .available_backends
                .iter()
                .any(|backend| backend == "windows")
    }

    pub fn can_extend(&self) -> bool {
        self.can_mirror()
            && self
                .virtual_display
                .as_ref()
                .is_some_and(|display| display.virtual_supported)
    }
}

#[derive(Debug, Deserialize)]
pub struct VirtualDisplay {
    pub virtual_supported: bool,
    pub install_hint: String,
}

#[derive(Clone, Copy)]
pub enum DisplayMode {
    Mirror,
    Extend,
    TestPattern,
}

impl DisplayMode {
    fn query(self) -> &'static str {
        match self {
            Self::Mirror => "duplicate",
            Self::Extend => "virtual_monitor",
            Self::TestPattern => "benchmark_game",
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Session {
    pub target_serial: Option<String>,
    pub stream_port: u16,
    pub run_id: u64,
    pub state: String,
    pub last_error: String,
    pub effective_runtime_config: Option<RuntimeConfig>,
    pub metrics: Option<Metrics>,
}

impl Session {
    pub fn belongs_to(&self, serial: &str) -> bool {
        self.target_serial.as_deref() == Some(serial) && self.stream_port != 0
    }

    pub fn is_active(&self) -> bool {
        matches!(
            self.state.as_str(),
            "STARTING" | "STREAMING" | "RECONNECTING" | "STOPPING"
        )
    }

    fn reports_on(&self, serial: &str) -> bool {
        self.stream_port != 0
            && self
                .target_serial
                .as_deref()
                .is_some_and(|target| !target.is_empty() && device_of(target) == device_of(serial))
    }

    fn started(&self, serial: &str) -> bool {
        self.belongs_to(serial)
            && self.run_id != 0
            && matches!(
                self.state.as_str(),
                "STARTING" | "STREAMING" | "RECONNECTING"
            )
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct RuntimeConfig {
    pub size: String,
    pub requested_encoder: String,
    pub capture_backend: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Metrics {
    pub client_connected: Option<bool>,
    pub latest_client_metrics: Option<serde_json::Value>,
    pub bitrate_actual_bps: u64,
    pub bitrate_estimated: bool,
    pub stream_uptime_sec: u64,
    pub kpi: Kpi,
    pub transport_runtime: Transport,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Kpi {
    pub present_fps: Option<f64>,
    pub e2e_latency_available: bool,
    pub e2e_latency_ms_p50: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Transport {
    pub seq: u64,
}

#[derive(Serialize)]
struct StartPayload<'a> {
    #[serde(flatten)]
    options: &'a StreamOptions,
    encoder: &'static str,
    cursor_mode: &'static str,
}

impl HostClient {
    pub fn new(port: u16) -> Self {
        let agent = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(3)))
            .build()
            .into();
        Self {
            agent,
            port,
            profile: crate::WindowsProfile::current(),
        }
    }

    fn url(&self, endpoint: &str) -> String {
        format!("http://127.0.0.1:{}/v1/{endpoint}", self.port)
    }

    fn get<T: DeserializeOwned>(&self, endpoint: &str) -> Result<T, String> {
        read(self.agent.get(self.url(endpoint)).call())
    }

    // A daemon may have restarted on the same port since the previous poll.
    // Check its routing profile again before sending a state-changing request.
    fn matching_host(&self) -> Result<Host, String> {
        #[derive(Deserialize)]
        struct Probe {
            windows_profile: Option<String>,
            #[serde(flatten)]
            host: Host,
        }
        let reply: Probe = self.get("host-probe")?;
        match (self.profile, reply.windows_profile.as_deref()) {
            (crate::WindowsProfile::Preview, Some("winegui"))
            | (crate::WindowsProfile::Standard, Some("standard") | None) => Ok(reply.host),
            _ => Err(
                "The host is using a different WayBeam profile. Start the matching host.".into(),
            ),
        }
    }

    pub fn probe(&self) -> Result<Host, String> {
        let mut host = self.matching_host()?;
        if host.can_mirror() {
            host.virtual_display = self.get("virtual/probe").ok();
        }
        Ok(host)
    }

    pub fn metrics(&self, serial: &str) -> Result<Option<Session>, String> {
        let reply: Session = self.get(&format!("metrics?serial={}", query_value(serial)))?;
        // A renamed wireless transport can share a session. The unnamed
        // default session is returned for genuinely unknown devices.
        Ok(reply.reports_on(serial).then_some(reply))
    }

    pub fn start(
        &self,
        serial: &str,
        mode: DisplayMode,
        options: &StreamOptions,
    ) -> Result<Session, String> {
        self.matching_host()?;
        let url = self.url(&format!(
            "start?serial={}&display_mode={}&capture_backend=windows",
            query_value(serial),
            mode.query(),
        ));
        let payload = StartPayload {
            options,
            encoder: "h264",
            cursor_mode: "embedded",
        };
        let mut reply: Session = read(self.agent.post(url).send_json(&payload))?;
        let deadline = Instant::now() + Duration::from_secs(12);
        // A pending response may describe a serial and the daemon's default
        // port before the serial-specific core has begun its first run.
        while !reply.started(serial)
            && reply.last_error.is_empty()
            && matches!(reply.state.as_str(), "IDLE" | "STARTING")
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(150));
            reply = self.get(&format!("status?serial={}", query_value(serial)))?;
        }
        if !reply.last_error.is_empty() && matches!(reply.state.as_str(), "ERROR" | "IDLE") {
            return Err(reply.last_error);
        }
        if !reply.started(serial) {
            return Err("The host did not start a stream for this device.".into());
        }
        Ok(reply)
    }

    pub fn stop(&self, serial: &str) -> Result<Session, String> {
        self.matching_host()?;
        let url = self.url(&format!("stop?serial={}", query_value(serial)));
        read(self.agent.post(url).send_empty())
    }

    pub fn wait_for_streamer(&self, serial: &str, expected: &Session) -> Result<(), String> {
        #[derive(Deserialize)]
        struct Health {
            #[serde(flatten)]
            session: Session,
            stream_process_alive: bool,
        }
        let endpoint = format!("health?serial={}", query_value(serial));
        let deadline = Instant::now() + Duration::from_secs(16);
        while Instant::now() < deadline {
            let reply: Health = self.get(&endpoint)?;
            if !reply.session.belongs_to(serial)
                || reply.session.run_id != expected.run_id
                || reply.session.stream_port != expected.stream_port
            {
                return Err("The host replaced the stream while it was starting.".into());
            }
            if !reply.session.is_active() || reply.session.state == "STOPPING" {
                return Err(if reply.session.last_error.is_empty() {
                    "The stream stopped before Android connected.".into()
                } else {
                    reply.session.last_error
                });
            }
            if reply.stream_process_alive {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(200));
        }
        Err("The host did not start the streamer in time.".into())
    }

    pub fn launch(&self) -> Result<Host, String> {
        if let Ok(host) = self.probe() {
            return Ok(host);
        }
        let directory = exe_dir().map_err(|error| error.to_string())?;
        let name = if cfg!(windows) {
            "wbeamd-server.exe"
        } else {
            "wbeamd-server"
        };
        let program = directory.join(name);
        if !program.is_file() {
            return Err(format!(
                "Place {name} next to the WayBeam Desktop executable."
            ));
        }
        let mut child = background_command(program)
            .current_dir(directory)
            .arg("--control-port")
            .arg(self.port.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("Could not start the WayBeam host. {error}"))?;
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Ok(host) = self.probe() {
                return Ok(host);
            }
            match child.try_wait() {
                Ok(Some(status)) => return Err(format!("The WayBeam host exited with {status}. Check the host log.")),
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(200)),
                Ok(None) => return Err("The WayBeam host is still starting. Check the host log if it stays unavailable.".into()),
                Err(error) => return Err(format!("Could not check the WayBeam host process. {error}")),
            }
        }
    }
}

fn read<T: DeserializeOwned>(
    response: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<T, String> {
    let mut response = response.map_err(|error| error.to_string())?;
    let status = response.status();
    let body = response.body_mut().with_config().limit(256 * 1024);
    if status.is_success() {
        return body.read_json().map_err(|error| error.to_string());
    }
    #[derive(Deserialize)]
    struct ErrorBody {
        error: String,
    }
    let detail = body
        .read_json::<ErrorBody>()
        .ok()
        .map(|value| value.error)
        .filter(|error| !error.is_empty());
    Err(detail.unwrap_or_else(|| format!("WayBeam host returned HTTP {status}.")))
}

fn query_value(value: &str) -> String {
    use std::fmt::Write;
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            write!(encoded, "%{byte:02X}").expect("writing to String");
        }
    }
    encoded
}

pub fn control_port() -> u16 {
    let profile = crate::WindowsProfile::current();
    if profile == crate::WindowsProfile::Preview {
        return profile.control_port();
    }
    std::env::var("WBEAM_CONTROL_PORT")
        .ok()
        .and_then(|value| value.parse().ok())
        .filter(|port| *port != 0)
        .unwrap_or_else(|| profile.control_port())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
    };

    fn serve(cases: &[(&str, &str, &str)]) -> (HostClient, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let cases: Vec<_> = cases
            .iter()
            .map(|(request, status, reply)| {
                (request.to_string(), status.to_string(), reply.to_string())
            })
            .collect();
        let server = thread::spawn(move || {
            for (expected, status, reply) in cases {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = BufReader::new(&mut socket);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line.trim_end(), format!("{expected} HTTP/1.1"));
                let mut length = 0;
                loop {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    let header = line.trim();
                    if header.is_empty() {
                        break;
                    }
                    if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:")
                    {
                        length = value.trim().parse().unwrap();
                    }
                }
                if expected.starts_with("POST /v1/start") {
                    let mut body = vec![0; length];
                    reader.read_exact(&mut body).unwrap();
                    assert_eq!(
                        serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
                        serde_json::json!({
                            "profile": "default", "size": "1280x720", "fps": 60, "bitrate_kbps": 10000,
                            "encoder": "h264", "cursor_mode": "embedded"
                        })
                    );
                }
                write!(socket, "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{reply}", reply.len()).unwrap();
            }
        });
        let mut client = HostClient::new(port);
        client.profile = crate::WindowsProfile::Standard;
        (client, server)
    }

    const STANDARD: (&str, &str, &str) = (
        "GET /v1/host-probe",
        "200 OK",
        r#"{"host_name":"PC","supported":true,"available_backends":["windows"],"windows_profile":"standard"}"#,
    );

    #[test]
    fn preview_refuses_to_change_legacy_and_standard_hosts() {
        let legacy = (
            "GET /v1/host-probe",
            "200 OK",
            r#"{"host_name":"PC","supported":true,"available_backends":["windows"]}"#,
        );
        let (mut client, server) = serve(&[legacy, STANDARD]);
        client.profile = crate::WindowsProfile::Preview;
        let error = client
            .start("TEST01", DisplayMode::Mirror, &StreamOptions::default())
            .unwrap_err();
        assert!(error.contains("different WayBeam profile"));
        assert!(client
            .stop("TEST01")
            .unwrap_err()
            .contains("different WayBeam profile"));
        server.join().unwrap();
    }

    #[test]
    fn follows_the_host_assigned_run_and_ignores_an_unrelated_metrics_reply() {
        let serial = "adb-XYZ (2)._adb-tls-connect._tcp";
        let started = r#"{"state":"STREAMING","target_serial":"adb-XYZ (2)._adb-tls-connect._tcp","stream_port":5004,"run_id":1,"stream_process_alive":true}"#;
        let (api, server) = serve(&[
            STANDARD,
            ("POST /v1/start?serial=adb-XYZ%20%282%29._adb-tls-connect._tcp&display_mode=duplicate&capture_backend=windows",
                "200 OK", r#"{"state":"STARTING","target_serial":"adb-XYZ (2)._adb-tls-connect._tcp","stream_port":5000,"run_id":0}"#),
            ("GET /v1/status?serial=adb-XYZ%20%282%29._adb-tls-connect._tcp", "200 OK", started),
            ("GET /v1/health?serial=adb-XYZ%20%282%29._adb-tls-connect._tcp", "200 OK", started),
            ("GET /v1/metrics?serial=adb-XYZ%20%282%29._adb-tls-connect._tcp", "200 OK", r#"{"state":"STREAMING","target_serial":"other","stream_port":5005}"#),
            STANDARD,
            ("POST /v1/stop?serial=adb-XYZ%20%282%29._adb-tls-connect._tcp", "200 OK", r#"{"state":"IDLE"}"#),
        ]);
        let session = api
            .start(serial, DisplayMode::Mirror, &StreamOptions::default())
            .unwrap();
        assert_eq!(session.stream_port, 5004);
        assert!(api.wait_for_streamer(serial, &session).is_ok());
        assert!(api.metrics(serial).unwrap().is_none());
        assert_eq!(api.stop(serial).unwrap().state, "IDLE");
        server.join().unwrap();
    }

    #[test]
    fn host_can_be_reachable_with_no_capture_and_extend_failure_is_reported() {
        let (api, server) = serve(&[
            (
                "GET /v1/host-probe",
                "200 OK",
                r#"{"host_name":"PC","supported":false,"available_backends":[]}"#,
            ),
            STANDARD,
            (
                "POST /v1/start?serial=tablet&display_mode=virtual_monitor&capture_backend=windows",
                "400 Bad Request",
                r#"{"error":"Install the virtual display driver."}"#,
            ),
        ]);
        let host = api.probe().unwrap();
        assert_eq!(host.host_name, "PC");
        assert!(!host.can_mirror());
        assert!(!host.can_extend());
        assert_eq!(
            api.start("tablet", DisplayMode::Extend, &StreamOptions::default())
                .unwrap_err(),
            "Install the virtual display driver."
        );
        server.join().unwrap();
    }

    #[test]
    fn metrics_follow_a_renamed_wireless_connection() {
        let (api, server) = serve(&[(
            "GET /v1/metrics?serial=adb-XYZ-abc%20%282%29._adb-tls-connect._tcp",
            "200 OK",
            r#"{"state":"STREAMING","target_serial":"adb-XYZ-abc._adb-tls-connect._tcp","stream_port":5002}"#,
        )]);
        let session = api.metrics("adb-XYZ-abc (2)._adb-tls-connect._tcp");
        assert!(session.unwrap().is_some());
        server.join().unwrap();
    }
}
