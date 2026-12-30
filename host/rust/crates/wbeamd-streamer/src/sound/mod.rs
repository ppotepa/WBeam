//! The computer's sound for the device. A sink of our own appears in the
//! desktop's sound settings, and what is played into it goes to the app. Two
//! programs of PipeWire hold the sink and record it; both end with us, however
//! we end, and the sink goes with them. They also end with PipeWire, and are
//! started again once it is back.

mod default;

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;

use crate::transport::Link;
use default::{answer, PwMetadata, Settings, PREFIX};

/// One packet, and the samples that make it: 16 bit, two channels, 48 kHz.
const PACKET_NS: u64 = 20_000_000;
const PACKET_BYTES: usize = 960 * 4;
/// Louder than this is sound, about -72 dB: dither and decoder noise are not.
const AUDIBLE: u16 = 8;
/// Silence that still goes out after a sound, so that it can end softly.
const TAIL_NS: u64 = 200_000_000;
/// How long the app may be gone before the sound goes back to the computer. It
/// connects again when the picture gets another size.
const GONE_AFTER: Duration = Duration::from_secs(3);

/// Which packets are worth sending.
#[derive(Default)]
struct Gate {
    until_ns: u64,
}

impl Gate {
    /// `samples` are 16 bit and end at `end_ns`.
    fn hear(&mut self, samples: &[u8], end_ns: u64) {
        let loud = samples
            .chunks_exact(2)
            .any(|sample| i16::from_le_bytes([sample[0], sample[1]]).unsigned_abs() > AUDIBLE);
        if loud {
            self.until_ns = end_ns + TAIL_NS;
        }
    }

    fn passes(&self, starts_ns: u64) -> bool {
        starts_ns < self.until_ns
    }
}

/// Opus of the samples that are pushed in; the packets with sound in them go
/// to the queue.
fn encoder(gate: Arc<Mutex<Gate>>, link: Arc<Link>) -> Result<(gst::Pipeline, gst_app::AppSrc)> {
    let make = |factory: &str| {
        gst::ElementFactory::make(factory)
            .build()
            .map_err(|_| anyhow!("GStreamer's {factory} is missing"))
    };
    let (source, opus, sink) = (make("appsrc")?, make("opusenc")?, make("appsink")?);
    opus.set_property("bitrate", 96_000);
    opus.set_property_from_str("frame-size", "20");

    let pipeline = gst::Pipeline::new();
    pipeline.add_many([&source, &opus, &sink])?;
    gst::Element::link_many([&source, &opus, &sink])?;

    let source = source.dynamic_cast::<gst_app::AppSrc>().map_err(|_| anyhow!("no appsrc"))?;
    let caps = gst::Caps::builder("audio/x-raw")
        .field("format", "S16LE")
        .field("rate", 48_000)
        .field("channels", 2)
        .field("layout", "interleaved")
        .build();
    source.set_caps(Some(&caps));
    source.set_format(gst::Format::Time);

    let sink = sink.dynamic_cast::<gst_app::AppSink>().map_err(|_| anyhow!("no appsink"))?;
    sink.set_sync(false);
    sink.set_property("async", false);
    sink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |sink| {
                let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let Some(packet) = sample.buffer() else {
                    return Ok(gst::FlowSuccess::Ok);
                };
                let start = packet.pts().map_or(0, |time| time.nseconds());
                let passes = gate.lock().is_ok_and(|gate| gate.passes(start));
                if passes && !packet.flags().contains(gst::BufferFlags::HEADER) {
                    if let Ok(data) = packet.map_readable() {
                        // Time counts on also while nothing is sent.
                        link.aux.sound((start / 1_000_000) as u32, data.as_slice());
                    }
                }
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
    pipeline.set_state(gst::State::Playing)?;
    Ok((pipeline, source))
}

/// Push `samples` into the encoder, a packet's worth at a time, until they end.
fn encode(
    mut samples: impl Read,
    source: &gst_app::AppSrc,
    gate: &Mutex<Gate>,
    first: &mpsc::Sender<()>,
) {
    let mut chunk = vec![0; PACKET_BYTES];
    for number in 0u64.. {
        if samples.read_exact(&mut chunk).is_err() {
            break;
        }
        if number == 0 {
            let _ = first.send(());
        }
        let start = number * PACKET_NS;
        if let Ok(mut gate) = gate.lock() {
            gate.hear(&chunk, start + PACKET_NS);
        }
        let mut buffer = gst::Buffer::from_slice(chunk.clone());
        if let Some(buffer) = buffer.get_mut() {
            buffer.set_pts(gst::ClockTime::from_nseconds(start));
            buffer.set_duration(gst::ClockTime::from_nseconds(PACKET_NS));
        }
        if source.push_buffer(buffer).is_err() {
            break;
        }
    }
    let _ = source.end_of_stream();
}

/// A program that does not outlive this one.
struct Program(Child);

impl Program {
    fn start(command: &mut Command) -> io::Result<Self> {
        // Safety: prctl may be called between fork and exec.
        unsafe {
            command.pre_exec(|| match libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) {
                0 => Ok(()),
                _ => Err(io::Error::last_os_error()),
            });
        }
        command.stderr(Stdio::null()).spawn().map(Self)
    }

    fn stop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        self.stop();
    }
}

/// True where the user's programs play into PulseAudio itself, not into
/// PipeWire: a sink of ours would stay silent there.
fn pulseaudio_plays(proc: &Path) -> bool {
    // Safety: getuid cannot fail.
    let user = unsafe { libc::getuid() };
    std::fs::read_dir(proc).into_iter().flatten().flatten().any(|process| {
        std::fs::read_to_string(process.path().join("comm")).is_ok_and(|n| n.trim() == "pulseaudio")
            && process.metadata().is_ok_and(|about| about.uid() == user)
    })
}

/// The sink in the desktop's sound settings, there while its program runs.
/// `wait_for` tells when it is there.
fn offer(node: &str, device_name: Option<&str>) -> Result<Program> {
    // The name goes inside quotes.
    let name: String = device_name
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '"' | '\\'))
        .collect();
    let description = format!("WayBeam {name}");
    let mut holder =
        Program::start(Command::new("pw-cli").stdin(Stdio::piped()).stdout(Stdio::null()))
            .context("PipeWire's pw-cli is missing")?;
    if let Some(commands) = holder.0.stdin.as_mut() {
        writeln!(
            commands,
            "create-node adapter {{ factory.name=support.null-audio-sink node.name={node} \
             node.description=\"{}\" media.class=Audio/Sink object.linger=false \
             node.virtual=true priority.session=0 audio.position=[FL FR] \
             monitor.channel-volumes=true }}",
            description.trim()
        )?;
    }
    Ok(holder)
}

/// Recording before the sink is there would record something else.
fn wait_for(node: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let listed = format!("node.name = \"{node}\"");
    while !answer("pw-cli", &["ls", "Node"])?.contains(&listed) {
        if Instant::now() >= deadline {
            bail!("PipeWire did not make the sink");
        }
        thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// What is played into the sink, as raw samples on the program's output.
fn record(node: &str) -> Result<Program> {
    let mut command = Command::new("pw-record");
    command
        .args(["-P", "{ stream.capture.sink = true node.dont-reconnect = true }"])
        .args(["--target", node, "--latency", "20ms"])
        .args(["--format", "s16", "--rate", "48000", "--channels", "2"]);
    // Newer versions write a file header without it, older ones do not know it.
    if answer("pw-record", &["--help"])?.contains("--raw") {
        command.arg("--raw");
    }
    command.arg("-").stdin(Stdio::null()).stdout(Stdio::piped());
    Program::start(&mut command).context("PipeWire's pw-record is missing")
}

/// Makes our sink the default while the app is connected.
struct Keeper {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

fn keep_default(
    settings: &dyn Settings,
    memory: &Path,
    node: &str,
    start: &str,
    connected: &dyn Fn() -> bool,
    stop: &mpsc::Receiver<()>,
) {
    let report = |err: std::io::Error| eprintln!("[wbeam] the sound stays where it is: {err}");
    // PipeWire brings a default back when it is restarted: ours, then.
    let mut taken = memory.exists() && default::is_default(settings, node);
    let mut users_choice = !taken && default::chosen_since(settings, memory, start);
    let mut noted = taken;
    let mut seen = Instant::now();
    loop {
        let stopping = !matches!(
            stop.recv_timeout(Duration::from_millis(200)),
            Err(RecvTimeoutError::Timeout)
        );
        if connected() && !stopping {
            seen = Instant::now();
            // The note is gone: the stream of another device had the sound after
            // us, has left and put the old default back. It is our turn again.
            taken &= !noted || memory.exists();
            if !taken && !users_choice {
                match default::take(settings, memory, node, start) {
                    Ok(()) => (taken, noted) = (true, memory.exists()),
                    Err(err) => {
                        report(err);
                        users_choice = true;
                    }
                }
            }
        } else if taken && (stopping || seen.elapsed() >= GONE_AFTER) {
            match default::give_back(settings, memory, node) {
                // The user's own choice holds for the rest of the run.
                Ok(ours) => users_choice = !ours,
                Err(err) => report(err),
            }
            taken = false;
        }
        if stopping {
            return;
        }
    }
}

impl Keeper {
    fn start(node: String, memory: PathBuf, start: String, link: Arc<Link>) -> Self {
        let (stop, stopped) = mpsc::channel();
        let thread = thread::spawn(move || {
            keep_default(&PwMetadata, &memory, &node, &start, &|| link.connected(), &stopped);
        });
        Self { stop: Some(stop), thread: Some(thread) }
    }
}

impl Drop for Keeper {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Recording {
    recorder: Program,
    reader: Option<JoinHandle<()>>,
    pipeline: gst::Pipeline,
}

impl Recording {
    fn start(node: &str, link: Arc<Link>) -> Result<Self> {
        let gate = Arc::new(Mutex::new(Gate::default()));
        let (pipeline, source) = encoder(Arc::clone(&gate), link)?;
        let mut recorder = record(node)?;
        let samples = recorder.0.stdout.take().context("pw-record has no output")?;
        let (first, heard) = mpsc::channel();
        let reader = thread::spawn(move || encode(samples, &source, &gate, &first));
        let recording = Self { recorder, reader: Some(reader), pipeline };
        heard
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| anyhow!("PipeWire delivers no sound"))?;
        Ok(recording)
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.recorder.stop();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

fn runtime_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|dir| dir.is_absolute())
}

/// Put back the default that a streamer left on its sink, for example after a
/// crash. At every start, with or without sound.
pub(crate) fn repair() {
    let (Some(memory), Some(dir)) = (default::memory(), runtime_dir()) else {
        return;
    };
    let runs = |sink: &str| default::lock(&dir, sink).is_none();
    if let Err(err) = default::repair(&PwMetadata, &memory, &runs) {
        eprintln!("[wbeam] cannot put the default sound output back: {err}");
    }
}

/// How often it is checked whether what was made still runs.
const LOOK_EVERY: Duration = Duration::from_millis(500);
/// The pause before the sound is set up again. It doubles while that does not work.
const RETRY_AFTER: Duration = Duration::from_secs(1);
const RETRY_AT_MOST: Duration = Duration::from_secs(30);

/// What a thread of its own makes and keeps: the picture does not wait for it.
/// Dropping this ends the thread after what it made is dropped.
struct Background {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Background {
    /// `make` runs again after `ended` says that what it made is over.
    fn keep<T: 'static>(
        mut make: impl FnMut() -> Option<T> + Send + 'static,
        mut ended: impl FnMut(&mut T) -> bool + Send + 'static,
    ) -> Self {
        let (stop, stopped) = mpsc::channel::<()>();
        let thread = thread::spawn(move || {
            // Programs started here end when this thread does, so it stays.
            let mut made = make();
            let (mut since, mut pause) = (Instant::now(), RETRY_AFTER);
            loop {
                let wait = if made.is_some() { LOOK_EVERY } else { pause };
                if !matches!(stopped.recv_timeout(wait), Err(RecvTimeoutError::Timeout)) {
                    return;
                }
                if let Some(running) = &mut made {
                    if ended(running) {
                        made = None;
                        if since.elapsed() > RETRY_AT_MOST {
                            pause = RETRY_AFTER;
                        }
                    }
                } else {
                    made = make();
                    since = Instant::now();
                    pause = (pause * 2).min(RETRY_AT_MOST);
                }
            }
        });
        Self { stop: Some(stop), thread: Some(thread) }
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The sink, for as long as this is kept. Dropping it puts the default back.
pub(crate) struct Sound {
    _sink: Background,
}

/// Fields drop in this order: the default is given back while the sink is there.
struct Offered {
    _default: Option<Keeper>,
    recording: Recording,
    sink: Program,
}

impl Offered {
    fn ended(&mut self) -> bool {
        let over = |program: &mut Program| matches!(program.0.try_wait(), Ok(Some(_)));
        over(&mut self.sink) || over(&mut self.recording.recorder)
    }
}

/// The session's key tells one start of a stream from the next, but the note of
/// the old default outlives it, so not as it is.
fn mark(key: &str) -> String {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// Offer the sink of the device that the desktop knows as `id`. None, after one
/// line in the log, without a sound system; the picture does not depend on it.
/// With `make_default`, the key of this start, the sink becomes the default.
pub(crate) fn start(
    id: u32,
    device_name: Option<&str>,
    make_default: Option<&str>,
    link: Arc<Link>,
) -> Option<Sound> {
    let node = format!("{PREFIX}{id}");
    let lock = runtime_dir().and_then(|dir| default::lock(&dir, &node));
    if pulseaudio_plays(Path::new("/proc")) {
        eprintln!(
            "[wbeam] no sound for the device: PulseAudio plays the sound of this computer. \
             Switch to PipeWire (pipewire-pulse) to hear it on the device."
        );
        return None;
    }
    let report = |err: anyhow::Error| eprintln!("[wbeam] no sound for the device: {err:#}");
    let make_default = make_default.map(mark);
    let mut first = Some(offer(&node, device_name).map_err(report).ok()?);
    let device_name = device_name.map(str::to_string);
    // Said once, not at every try while the sound system is away.
    let mut failing = false;
    let set_up = move || {
        // Held for as long as this thread runs, also between two sinks.
        let _ = &lock;
        let offered = first
            .take()
            .map_or_else(|| offer(&node, device_name.as_deref()), Ok)
            .and_then(|sink| {
                wait_for(&node)?;
                Ok((sink, Recording::start(&node, Arc::clone(&link))?))
            });
        let (sink, recording) = match offered {
            Ok(offered) => offered,
            Err(err) => {
                if !std::mem::replace(&mut failing, true) {
                    report(err);
                }
                return None;
            }
        };
        failing = false;
        println!("[wbeam] the desktop's sound settings now offer the device");
        let keeper = make_default.clone().zip(default::memory()).map(|(start, memory)| {
            Keeper::start(node.clone(), memory, start, Arc::clone(&link))
        });
        Some(Offered {
            _default: keeper,
            recording,
            sink,
        })
    };
    let ended = |offered: &mut Offered| {
        let ended = offered.ended();
        if ended {
            eprintln!("[wbeam] the sound system ended; the sound is offered again once it is back");
        }
        ended
    };
    Some(Sound { _sink: Background::keep(set_up, ended) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples(peak: i16) -> Vec<u8> {
        [peak, peak].iter().flat_map(|sample| sample.to_le_bytes()).collect()
    }

    #[test]
    fn packets_pass_while_there_is_sound_and_a_moment_after() {
        let mut gate = Gate::default();
        gate.hear(&samples(0), 20_000_000);
        assert!(!gate.passes(0));
        gate.hear(&samples(2_000), 40_000_000);
        assert!(gate.passes(20_000_000));
        gate.hear(&samples(3), 60_000_000);
        assert!(gate.passes(40_000_000 + TAIL_NS - 1));
        assert!(!gate.passes(40_000_000 + TAIL_NS));
    }

    #[test]
    fn a_tone_reaches_the_queue_and_silence_does_not() {
        gst::init().unwrap();
        if gst::ElementFactory::find("opusenc").is_none() {
            eprintln!("skipped: gstreamer1.0-plugins-base is not installed");
            return;
        }
        // Eight packets of a tone or of nothing; the queue holds ten.
        for (peak, least, most) in [(12_000, 8, 10), (0, 0, 0)] {
            let audio: Vec<u8> = (0..960 * 8)
                .flat_map(|n| samples(if n % 96 < 48 { peak } else { -peak }))
                .collect();
            let link = Arc::new(Link::default());
            let gate = Arc::new(Mutex::new(Gate::default()));
            let (pipeline, source) = encoder(Arc::clone(&gate), Arc::clone(&link)).unwrap();
            encode(&audio[..], &source, &gate, &mpsc::channel().0);
            let bus = pipeline.bus().unwrap();
            bus.timed_pop_filtered(gst::ClockTime::from_seconds(5), &[gst::MessageType::Eos])
                .expect("the encoder finishes");
            pipeline.set_state(gst::State::Null).unwrap();
            let packets: Vec<_> = std::iter::from_fn(|| link.aux.pop()).collect();
            assert!((least..=most).contains(&packets.len()), "peak {peak}: {}", packets.len());
            // Kind 2, then the time in milliseconds, 20 ms apart. The first
            // is shifted by the lookahead of the encoder.
            let times: Vec<u32> = packets
                .iter()
                .map(|packet| {
                    assert_eq!(packet[0], 2);
                    u32::from_be_bytes(packet[1..5].try_into().unwrap())
                })
                .collect();
            let steps = times.windows(2).skip(1);
            assert!(steps.into_iter().all(|pair| pair[1] - pair[0] == 20), "{times:?}");
        }
    }

    #[test]
    fn a_computer_that_plays_through_pulseaudio_offers_no_sound() {
        let proc = std::env::temp_dir().join(format!("wbeam-proc-{}", std::process::id()));
        std::fs::create_dir_all(proc.join("7")).unwrap();
        for (name, plays) in [("pipewire-pulse\n", false), ("pulseaudio\n", true)] {
            std::fs::write(proc.join("7/comm"), name).unwrap();
            assert_eq!(pulseaudio_plays(&proc), plays, "{name}");
        }
        std::fs::remove_dir_all(&proc).unwrap();
    }

    #[test]
    fn the_default_follows_the_app_and_comes_back() {
        use std::cell::RefCell;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct Fake(RefCell<Vec<Option<String>>>);
        impl Settings for Fake {
            fn get(&self) -> std::io::Result<Option<String>> {
                Ok(self.0.borrow().last().cloned().flatten())
            }
            fn set(&self, value: Option<&str>) -> std::io::Result<()> {
                self.0.borrow_mut().push(value.map(str::to_string));
                Ok(())
            }
        }
        let dir = std::env::temp_dir().join(format!("wbeam-keeper-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let settings = Fake(RefCell::new(vec![Some("{ \"name\": \"speakers\" }".into())]));
        let (stop, stopped) = mpsc::channel();
        // Connected for a few looks, then the streamer stops.
        let looks = AtomicUsize::new(0);
        let stop = RefCell::new(Some(stop));
        let connected = || {
            if looks.fetch_add(1, Ordering::Relaxed) == 2 {
                stop.borrow_mut().take();
            }
            true
        };
        keep_default(&settings, &dir.join("default-sink"), "wbeam-sink-1", "a", &connected, &stopped);
        assert_eq!(
            settings.0.into_inner(),
            [
                Some("{ \"name\": \"speakers\" }".to_string()),
                Some("{ \"name\": \"wbeam-sink-1\" }".to_string()),
                Some("{ \"name\": \"speakers\" }".to_string()),
            ]
        );
    }

    #[test]
    fn a_default_that_came_back_without_the_app_is_given_back() {
        use std::cell::RefCell;
        struct Fake(RefCell<Option<String>>);
        impl Settings for Fake {
            fn get(&self) -> std::io::Result<Option<String>> {
                Ok(self.0.borrow().clone())
            }
            fn set(&self, value: Option<&str>) -> std::io::Result<()> {
                *self.0.borrow_mut() = value.map(str::to_string);
                Ok(())
            }
        }
        let dir = std::env::temp_dir().join(format!("wbeam-returned-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let memory = dir.join("default-sink");
        std::fs::write(&memory, "{ \"name\": \"speakers\" }").unwrap();
        // As WirePlumber restores it, without spaces.
        let settings = Fake(RefCell::new(Some("{\"name\":\"wbeam-sink-1\"}".into())));
        let stopped = mpsc::channel().1;
        keep_default(&settings, &memory, "wbeam-sink-1", "a", &|| false, &stopped);
        assert_eq!(settings.0.into_inner().as_deref(), Some("{ \"name\": \"speakers\" }"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_output_that_the_user_picked_is_left_alone_after_a_restart() {
        use std::cell::RefCell;

        struct Fake(RefCell<Option<String>>);
        impl Settings for Fake {
            fn get(&self) -> std::io::Result<Option<String>> {
                Ok(self.0.borrow().clone())
            }
            fn set(&self, value: Option<&str>) -> std::io::Result<()> {
                *self.0.borrow_mut() = value.map(str::to_string);
                Ok(())
            }
        }
        const HEADSET: &str = "{ \"name\": \"headset\" }";
        let dir = std::env::temp_dir().join(format!("wbeam-picked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let memory = dir.join("default-sink");
        // The app connected, the stream took the sound, the user picked another
        // output, and PipeWire was restarted before anything was given back.
        let settings = Fake(RefCell::new(Some("{ \"name\": \"speakers\" }".into())));
        default::take(&settings, &memory, "wbeam-sink-1", "a").unwrap();
        settings.set(Some(HEADSET)).unwrap();

        let default_after = |start: &str| {
            let (stop, stopped) = mpsc::channel();
            let stop = RefCell::new(Some(stop));
            let seen = RefCell::new(None);
            let connected = || {
                // At the second look the default is as the first one left it.
                if seen.replace(settings.get().unwrap()).is_some() {
                    stop.borrow_mut().take();
                }
                true
            };
            keep_default(&settings, &memory, "wbeam-sink-1", start, &connected, &stopped);
            seen.into_inner().unwrap()
        };
        assert_eq!(default_after("a"), HEADSET);
        // A stream that the user starts anew takes the sound again.
        assert!(default_after("b").contains("wbeam-sink-1"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_sound_returns_to_a_device_when_the_other_one_leaves() {
        use std::cell::{Cell, RefCell};

        struct Fake(RefCell<Option<String>>);
        impl Settings for Fake {
            fn get(&self) -> std::io::Result<Option<String>> {
                Ok(self.0.borrow().clone())
            }
            fn set(&self, value: Option<&str>) -> std::io::Result<()> {
                *self.0.borrow_mut() = value.map(str::to_string);
                Ok(())
            }
        }
        let dir = std::env::temp_dir().join(format!("wbeam-second-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let memory = dir.join("default-sink");
        let settings = Fake(RefCell::new(Some("{ \"name\": \"speakers\" }".into())));
        let (stop, stopped) = mpsc::channel();
        let stop = RefCell::new(Some(stop));
        let (looks, last) = (Cell::new(0), RefCell::new(None));
        let connected = || {
            looks.set(looks.get() + 1);
            match looks.get() {
                // A second device takes the sound and leaves again.
                2 => {
                    default::take(&settings, &memory, "wbeam-sink-2", "a").unwrap();
                    default::give_back(&settings, &memory, "wbeam-sink-2").unwrap();
                }
                4 => {
                    *last.borrow_mut() = settings.get().unwrap();
                    stop.borrow_mut().take();
                }
                _ => {}
            }
            true
        };
        keep_default(&settings, &memory, "wbeam-sink-1", "a", &connected, &stopped);
        assert!(last.into_inner().unwrap().contains("wbeam-sink-1"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_picture_does_not_wait_for_the_sound_system() {
        struct Made(mpsc::Sender<&'static str>);
        impl Drop for Made {
            fn drop(&mut self) {
                let _ = self.0.send("put away");
            }
        }
        let (tell, told) = mpsc::channel();
        let (go, gate) = mpsc::channel::<()>();
        // A sound system that answers only once the picture is under way.
        let make = move || {
            gate.recv_timeout(Duration::from_secs(5)).ok()?;
            tell.send("made").unwrap();
            Some(Made(tell.clone()))
        };
        let sound = Background::keep(make, |_| false);
        go.send(()).unwrap();
        assert_eq!(told.recv_timeout(Duration::from_secs(5)), Ok("made"));
        assert!(told.recv_timeout(Duration::from_millis(100)).is_err(), "kept while wanted");
        drop(sound);
        assert_eq!(told.try_recv(), Ok("put away"));
    }

    #[test]
    fn the_sound_comes_back_after_the_sound_system_ended() {
        let (tell, told) = mpsc::channel();
        let mut made = 0;
        let make = move || {
            made += 1;
            tell.send(made).unwrap();
            Some(made)
        };
        // The first one ends soon after it is made, the second one stays.
        let sound = Background::keep(make, |number| *number == 1);
        assert_eq!(told.recv_timeout(Duration::from_secs(1)), Ok(1));
        assert_eq!(told.recv_timeout(Duration::from_secs(5)), Ok(2));
        assert!(told.recv_timeout(Duration::from_secs(2)).is_err(), "made again while it runs");
        let began = Instant::now();
        drop(sound);
        assert!(began.elapsed() < Duration::from_secs(1), "a stop waits for the next try");
    }
}
