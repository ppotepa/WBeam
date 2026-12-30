//! The devices on the cable and what is going on with each: what the panel
//! shows, the tunnel to an accessory, and the session it is to run.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use nusb::DeviceInfo;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};
use tokio::task::AbortHandle;
use tracing::{info, warn};

use crate::tunnel::{self, Ends};
use crate::usb::{self, Kind, Plugged};

/// How long a switched device may be away until it is back as an accessory.
const SWITCHING: Duration = Duration::from_secs(10);
/// An app that is there answers within this, also when Android asks first.
const ASKING: Duration = Duration::from_secs(20);
const SCAN: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    /// Waits for "Connect".
    Available,
    /// Switched; Android may be asking the user.
    Asking,
    /// Switched, and no app answered.
    NoApp,
    Ready,
    NoPermission,
}

/// One device as `/v1/usb-devices` lists it.
#[derive(Debug, Serialize)]
pub struct Listed {
    pub id: String,
    pub name: String,
    pub state: State,
    pub sdk: u32,
    pub width: u32,
    pub height: u32,
    pub density: u32,
}

/// The largest picture that a decoder of the device takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Limit {
    pub width: u32,
    pub height: u32,
    pub block_w: u32,
    pub block_h: u32,
    pub blocks: u64,
    #[serde(default)]
    pub turns: bool,
}

/// What the app says about its device. The size is in its natural orientation.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Hello {
    pub name: String,
    pub sdk: u32,
    pub width: u32,
    pub height: u32,
    pub density: u32,
    pub h264: Option<Limit>,
    pub h265: Option<Limit>,
}

/// What the app needs to run a stream, as the launch intent carries it over adb.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Session {
    pub serial: String,
    pub stream_port: u16,
    pub control_port: u16,
    pub key: String,
    pub input: bool,
}

struct Tunnel {
    number: u64,
    say: mpsc::Sender<Value>,
    ports: watch::Sender<Vec<u16>>,
    task: Option<AbortHandle>,
}

impl Tunnel {
    fn tell(&self, message: Value) {
        if self.say.try_send(message).is_err() {
            warn!("usb: the app does not take messages");
        }
    }

    fn run(&self, session: &Session) {
        self.ports.send_replace(vec![session.control_port, session.stream_port]);
        self.tell(json!({ "session": session }));
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

struct Device {
    port: String,
    name: String,
    kind: Kind,
    permitted: bool,
    info: Option<DeviceInfo>,
    /// When it was asked to become an accessory.
    switched: Option<Instant>,
    /// Since when it is one.
    accessory_since: Option<Instant>,
    hello: Option<Hello>,
    tunnel: Option<Tunnel>,
    /// Not there in the last look.
    missing: bool,
}

impl Device {
    fn switching(&self, now: Instant) -> bool {
        self.switched.is_some_and(|at| now.saturating_duration_since(at) < SWITCHING)
    }

    fn state(&self, now: Instant) -> State {
        if !self.permitted {
            return State::NoPermission;
        }
        match self.kind {
            Kind::Android if self.switching(now) => State::Asking,
            Kind::Android => State::Available,
            Kind::Accessory if self.hello.is_some() => State::Ready,
            Kind::Accessory => match self.accessory_since {
                Some(since) if now.saturating_duration_since(since) >= ASKING => State::NoApp,
                _ => State::Asking,
            },
        }
    }
}

/// What a look at the cable asks for.
#[derive(Debug, PartialEq, Eq)]
enum Todo {
    /// Talk to this accessory.
    Open(String),
    /// A stream waits for this device, which was plugged in again.
    Switch(String),
    Lost(String),
}

#[derive(Default)]
struct Devices {
    all: BTreeMap<String, Device>,
    /// The sessions that are to run, also while their device is away.
    sessions: HashMap<String, Session>,
    tunnels: u64,
}

impl Devices {
    fn look(&mut self, mut found: Vec<Plugged>, now: Instant) -> Vec<Todo> {
        let mut todo = Vec::new();
        // Cheap devices may report one serial: the plain name stays with the
        // port that has it, and each further one is named by its port too.
        let by_serial = |it: &Plugged| format!("usb:{}", it.serial.as_deref().unwrap_or(&it.port));
        found.sort_by_key(|it| self.all.get(&by_serial(it)).is_none_or(|known| known.port != it.port));
        let mut taken = HashSet::new();
        for device in self.all.values_mut() {
            device.missing = true;
        }
        for plugged in found {
            let plain = by_serial(&plugged);
            let with_port = format!("{plain}:{}", plugged.port);
            let own = if self.all.contains_key(&with_port) || !taken.insert(plain.clone()) { with_port } else { plain };
            // An accessory may give another serial than the device did: then
            // the port tells that it is the one that was asked to switch.
            let id = (!self.all.contains_key(&own))
                .then(|| {
                    self.all
                        .iter()
                        .find(|(_, it)| it.port == plugged.port && it.switching(now))
                        .map(|(id, _)| id.clone())
                })
                .flatten()
                .unwrap_or(own);
            let device = self.all.entry(id.clone()).or_insert_with(|| Device {
                port: plugged.port.clone(),
                name: plugged.name.clone(),
                kind: Kind::Android,
                permitted: true,
                info: None,
                switched: None,
                accessory_since: None,
                hello: None,
                tunnel: None,
                missing: false,
            });
            device.missing = false;
            device.port = plugged.port;
            device.permitted = plugged.permitted;
            device.info = plugged.info;
            if plugged.kind != device.kind {
                device.kind = plugged.kind;
                device.tunnel = None;
                if device.hello.take().is_some() {
                    todo.push(Todo::Lost(id.clone()));
                }
                device.accessory_since = (plugged.kind == Kind::Accessory).then_some(now);
            }
            match device.kind {
                Kind::Accessory if device.permitted && device.tunnel.is_none() => todo.push(Todo::Open(id)),
                Kind::Android if device.permitted && !device.switching(now) && self.sessions.contains_key(&id) => {
                    device.switched = Some(now);
                    todo.push(Todo::Switch(id));
                }
                _ => {}
            }
        }
        self.all.retain(|id, device| {
            if !device.missing {
                return true;
            }
            device.tunnel = None;
            if device.hello.take().is_some() {
                todo.push(Todo::Lost(id.clone()));
            }
            // Between the two faces of a switch it is away for a moment.
            device.switching(now)
        });
        todo
    }

    fn listed(&self, now: Instant) -> Vec<Listed> {
        self.all
            .iter()
            .map(|(id, device)| {
                let hello = device.hello.clone().unwrap_or_default();
                let name = if hello.name.is_empty() { device.name.clone() } else { hello.name };
                Listed {
                    id: id.clone(),
                    name,
                    state: device.state(now),
                    sdk: hello.sdk,
                    width: hello.width,
                    height: hello.height,
                    density: hello.density,
                }
            })
            .collect()
    }

    /// The app answered, or its screen changed.
    fn hello(&mut self, id: &str, hello: Hello) -> bool {
        let Some(device) = self.all.get_mut(id) else { return false };
        device.hello = Some(hello);
        // Also after the app started anew: it takes the same session as one.
        if let (Some(tunnel), Some(session)) = (&device.tunnel, self.sessions.get(id)) {
            tunnel.run(session);
        }
        true
    }

    fn set_session(&mut self, id: &str, session: Option<Session>) {
        let tunnel = self.all.get(id).filter(|device| device.hello.is_some()).and_then(|device| device.tunnel.as_ref());
        match session {
            Some(session) => {
                if let Some(tunnel) = tunnel {
                    tunnel.run(&session);
                }
                self.sessions.insert(id.to_string(), session);
            }
            None => {
                if self.sessions.remove(id).is_some() {
                    if let Some(tunnel) = tunnel {
                        tunnel.ports.send_replace(Vec::new());
                        tunnel.tell(json!({ "end": true }));
                    }
                }
            }
        }
    }
}

/// Told about every hello, and `None` when a device that sent one is gone.
type Heard = dyn Fn(&str, Option<&Hello>) + Send + Sync;

pub struct Usb {
    devices: Mutex<Devices>,
    heard: Box<Heard>,
}

impl Usb {
    pub fn new(heard: impl Fn(&str, Option<&Hello>) + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self { devices: Mutex::default(), heard: Box::new(heard) })
    }

    fn devices(&self) -> MutexGuard<'_, Devices> {
        self.devices.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn list(&self) -> Vec<Listed> {
        self.devices().listed(Instant::now())
    }

    /// Run `session` on the device as soon as its app listens; `None` ends it.
    pub fn set_session(&self, id: &str, session: Option<Session>) {
        self.devices().set_session(id, session);
    }

    /// The devices that are to run a session.
    pub fn sessions(&self) -> Vec<String> {
        self.devices().sessions.keys().cloned().collect()
    }

    /// The user's "Connect": switch the device to an accessory.
    pub async fn connect(&self, id: &str) -> Result<(), String> {
        let info = {
            let mut devices = self.devices();
            let gone = "The device is not there any more. Plug the cable in again.";
            let device = devices.all.get_mut(id).ok_or(gone)?;
            match device.state(Instant::now()) {
                State::Available => {}
                State::Asking | State::Ready => return Ok(()),
                State::NoApp => return Err("Unplug the cable, plug it in again and connect.".to_string()),
                State::NoPermission => return Err(NO_PERMISSION.to_string()),
            }
            device.switched = Some(Instant::now());
            device.info.clone().ok_or(gone)?
        };
        self.switch(id, &info).await
    }

    async fn switch(&self, id: &str, info: &DeviceInfo) -> Result<(), String> {
        info!(id, "usb: switching the device to an accessory");
        let Err(err) = usb::switch_to_accessory(info, id).await else { return Ok(()) };
        warn!(id, ?err, "usb: the device did not switch");
        let mut devices = self.devices();
        if let Some(device) = devices.all.get_mut(id) {
            device.switched = None;
            if matches!(err, usb::Error::NoPermission) {
                device.permitted = false;
            }
        }
        Err(match err {
            usb::Error::NoPermission => NO_PERMISSION,
            usb::Error::Unsupported => "This device cannot be used this way. Switch on USB debugging instead.",
            usb::Error::Io(_) => "The device did not answer. Unplug the cable and plug it in again.",
        }
        .to_string())
    }

    /// Look at the cable every second, for as long as the service runs.
    pub async fn watch(self: Arc<Self>) {
        let mut failed = false;
        loop {
            match usb::scan().await {
                Ok(found) => {
                    let todo = self.devices().look(found, Instant::now());
                    for todo in todo {
                        self.act(todo).await;
                    }
                }
                Err(err) if !failed => {
                    failed = true;
                    warn!(error = %err, "usb: cannot list the devices");
                }
                Err(_) => {}
            }
            tokio::time::sleep(SCAN).await;
        }
    }

    async fn act(self: &Arc<Self>, todo: Todo) {
        match todo {
            Todo::Lost(id) => (self.heard)(&id, None),
            Todo::Switch(id) => {
                let info = self.devices().all.get(&id).and_then(|device| device.info.clone());
                if let Some(info) = info {
                    let _ = self.switch(&id, &info).await;
                }
            }
            Todo::Open(id) => {
                let info = self.devices().all.get(&id).and_then(|device| device.info.clone());
                let Some(info) = info else { return };
                match usb::open_accessory(&info).await {
                    Ok((reader, writer)) => self.start_tunnel(id, reader, writer),
                    Err(err) => {
                        warn!(id, ?err, "usb: cannot open the accessory");
                        if let Some(device) = self.devices().all.get_mut(&id) {
                            device.permitted &= !matches!(err, usb::Error::NoPermission);
                        }
                    }
                }
            }
        }
    }

    fn start_tunnel<R, W>(self: &Arc<Self>, id: String, reader: R, writer: W)
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let (say, say_queue) = mpsc::channel(8);
        let (heard_queue, mut heard) = mpsc::channel(8);
        let (ports, port_queue) = watch::channel(Vec::new());
        // Held until the tunnel is stored, so that a quick hello finds it.
        let mut devices = self.devices();
        devices.tunnels += 1;
        let number = devices.tunnels;
        let own = self.clone();
        let device = id.clone();
        let task = tokio::spawn(async move {
            let ends = Ends { say: say_queue, heard: heard_queue, ports: port_queue };
            let serving = tunnel::serve(reader, writer, ends);
            tokio::pin!(serving);
            let ended = loop {
                tokio::select! {
                    ended = &mut serving => break ended,
                    Some(message) = heard.recv() => own.heard_from(&device, number, message),
                }
            };
            info!(id = device, ?ended, "usb: the tunnel ended");
            own.tunnel_ended(&device, number);
        });
        let tunnel = Tunnel { number, say, ports, task: Some(task.abort_handle()) };
        if let Some(device) = devices.all.get_mut(&id) {
            device.tunnel = Some(tunnel);
        }
    }

    fn heard_from(&self, id: &str, number: u64, message: Value) {
        if message.get("hello").is_none() {
            return;
        }
        let Ok(hello) = Hello::deserialize(&message) else {
            warn!(id, "usb: the app's hello cannot be read");
            return;
        };
        {
            let devices = self.devices();
            let current = devices.all.get(id).and_then(|device| device.tunnel.as_ref());
            if current.is_none_or(|tunnel| tunnel.number != number) {
                return;
            }
        }
        // The service learns the sizes before the panel can see "ready".
        (self.heard)(id, Some(&hello));
        self.devices().hello(id, hello);
    }

    /// The next look opens it again, if the device is still there.
    fn tunnel_ended(&self, id: &str, number: u64) {
        let lost = {
            let mut devices = self.devices();
            let Some(device) = devices.all.get_mut(id) else { return };
            if device.tunnel.as_ref().is_none_or(|tunnel| tunnel.number != number) {
                return;
            }
            device.tunnel = None;
            device.hello.take().is_some()
        };
        if lost {
            (self.heard)(id, None);
        }
    }
}

const NO_PERMISSION: &str = "WayBeam may not use this USB device yet. Unplug the cable and plug it in again.";

#[cfg(test)]
mod tests {
    use super::*;

    fn plugged(kind: Kind, serial: &str) -> Plugged {
        Plugged {
            port: "1-2".to_string(),
            serial: Some(serial.to_string()),
            name: "Test Pad".to_string(),
            kind,
            permitted: true,
            info: None,
        }
    }

    #[test]
    fn two_devices_with_one_serial_are_two_devices() {
        let (mut devices, now) = (Devices::default(), Instant::now());
        let at = |port: &str| Plugged { port: port.to_string(), ..plugged(Kind::Accessory, "TESTPAD1") };
        devices.look(vec![at("1-2")], now);
        // The second one, listed first, does not take the name of the first.
        let todo = devices.look(vec![at("1-1"), at("1-2")], now);
        assert_eq!(todo.len(), 2, "{todo:?}");
        let ids = || vec!["usb:TESTPAD1".to_string(), "usb:TESTPAD1:1-1".to_string()];
        assert_eq!(states(&devices, now).into_iter().map(|(id, _)| id).collect::<Vec<_>>(), ids());
        // Neither is lost by the next look, whatever the order.
        for found in [vec![at("1-1"), at("1-2")], vec![at("1-2"), at("1-1")]] {
            assert!(!devices.look(found, now).iter().any(|it| matches!(it, Todo::Lost(_))));
            assert_eq!(states(&devices, now).len(), 2);
        }
        devices.look(vec![at("1-1")], now);
        assert_eq!(states(&devices, now)[0].0, "usb:TESTPAD1:1-1");
    }

    fn states(devices: &Devices, now: Instant) -> Vec<(String, State)> {
        devices.listed(now).into_iter().map(|it| (it.id, it.state)).collect()
    }

    fn only(state: State) -> Vec<(String, State)> {
        vec![("usb:TESTPAD1".to_string(), state)]
    }

    /// A tunnel whose messages the test reads.
    fn tunnel() -> (Tunnel, mpsc::Receiver<Value>, watch::Receiver<Vec<u16>>) {
        let (say, said) = mpsc::channel(8);
        let (ports, allowed) = watch::channel(Vec::new());
        (Tunnel { number: 1, say, ports, task: None }, said, allowed)
    }

    fn session() -> Session {
        Session {
            serial: "usb:TESTPAD1".into(),
            stream_port: 5002,
            control_port: 5001,
            key: "0".repeat(32),
            input: true,
        }
    }

    #[test]
    fn connect_leads_to_ready_and_says_when_no_app_answers() {
        let (mut devices, start) = (Devices::default(), Instant::now());
        let after = |seconds| start + Duration::from_secs(seconds);
        assert!(devices.look(vec![plugged(Kind::Android, "TESTPAD1")], start).is_empty());
        assert_eq!(states(&devices, start), only(State::Available));

        devices.all.get_mut("usb:TESTPAD1").unwrap().switched = Some(start);
        // Gone for a moment while it switches: still the same card.
        assert!(devices.look(Vec::new(), after(1)).is_empty());
        assert_eq!(states(&devices, after(1)), only(State::Asking));
        let todo = devices.look(vec![plugged(Kind::Accessory, "TESTPAD1")], after(2));
        assert_eq!(todo, [Todo::Open("usb:TESTPAD1".into())]);
        assert_eq!(states(&devices, after(2)), only(State::Asking));
        assert_eq!(states(&devices, after(30)), only(State::NoApp));

        assert!(devices.hello("usb:TESTPAD1", Hello { name: "Maker Pad".into(), width: 800, ..Hello::default() }));
        let listed = &devices.listed(after(31))[0];
        assert_eq!((listed.state, listed.name.as_str(), listed.width), (State::Ready, "Maker Pad", 800));

        // The cable is out.
        assert_eq!(devices.look(Vec::new(), after(40)), [Todo::Lost("usb:TESTPAD1".into())]);
        assert!(devices.listed(after(40)).is_empty());
    }

    #[test]
    fn an_accessory_that_is_there_when_the_service_starts_is_talked_to() {
        let mut devices = Devices::default();
        let todo = devices.look(vec![plugged(Kind::Accessory, "TESTPAD1")], Instant::now());
        assert_eq!(todo, [Todo::Open("usb:TESTPAD1".into())]);
    }

    #[test]
    fn another_serial_after_the_switch_is_still_the_same_device() {
        let (mut devices, now) = (Devices::default(), Instant::now());
        devices.look(vec![plugged(Kind::Android, "TESTPAD1")], now);
        devices.all.get_mut("usb:TESTPAD1").unwrap().switched = Some(now);
        devices.look(vec![plugged(Kind::Accessory, "other")], now);
        assert_eq!(states(&devices, now), only(State::Asking));
    }

    #[test]
    fn a_device_is_switched_again_only_while_a_stream_waits_for_it() {
        let (mut devices, start) = (Devices::default(), Instant::now());
        let after = |seconds| start + Duration::from_secs(seconds);
        devices.look(vec![plugged(Kind::Accessory, "TESTPAD1")], start);
        devices.set_session("usb:TESTPAD1", Some(session()));
        devices.look(Vec::new(), after(1));
        let todo = devices.look(vec![plugged(Kind::Android, "TESTPAD1")], after(5));
        assert_eq!(todo, [Todo::Switch("usb:TESTPAD1".into())]);

        devices.set_session("usb:TESTPAD1", None);
        devices.look(Vec::new(), after(20));
        assert!(devices.look(vec![plugged(Kind::Android, "TESTPAD1")], after(25)).is_empty());
    }

    #[test]
    fn the_app_gets_the_session_when_it_can_and_the_end_after_stop() {
        let mut devices = Devices::default();
        devices.look(vec![plugged(Kind::Accessory, "TESTPAD1")], Instant::now());
        // Started before the app said hello.
        devices.set_session("usb:TESTPAD1", Some(session()));
        let (tunnel, mut said, allowed) = tunnel();
        devices.all.get_mut("usb:TESTPAD1").unwrap().tunnel = Some(tunnel);
        assert!(said.try_recv().is_err());

        devices.hello("usb:TESTPAD1", Hello::default());
        assert_eq!(said.try_recv().unwrap()["session"]["stream_port"], 5002);
        assert_eq!(*allowed.borrow(), [5001, 5002]);

        devices.set_session("usb:TESTPAD1", None);
        assert_eq!(said.try_recv().unwrap(), json!({"end": true}));
        assert!(allowed.borrow().is_empty());
    }
}
