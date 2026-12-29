//! This computer working for another Optimisarr: join with a code, ask for a film, encode it,
//! send the result back. The other side stays in charge. It never learns a path here, and a
//! command it sends is checked word by word before FFmpeg sees it.

use super::host::write_private;
use super::measure::{self, Tools};
use super::protocol::*;
use super::{computer_name, CpuMeter};
use crate::model::{data_dir, fmt_size, now_ms};
use crate::proc::{self, Ended};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long a job carries on while the other computer cannot be reached. Its promise to keep
/// the job lasts five minutes; stopping a little earlier avoids finishing work already given away.
const LOST_CONTACT: Duration = Duration::from_secs(4 * 60);
const RETRY_PAUSE: Duration = Duration::from_secs(3);
const CAPACITY_PAUSE: Duration = Duration::from_secs(30);

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Link {
    pub server: String,
    pub worker_id: u32,
    pub credential: String,
    pub paired_at: i64,
    pub concurrency: u32,
    pub paused: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Status {
    #[default]
    NotPaired,
    /// Trying each encoder for real, then asking to join.
    Joining,
    Connecting,
    Online,
    Draining,
    Unreachable,
}

#[derive(Clone, Debug)]
pub struct Activity {
    pub lease: String,
    pub title: String,
    pub encoder: String,
    pub stage: Stage,
    /// 0 to 1 within the current stage, when it can be known.
    pub progress: Option<f64>,
    pub speed: String,
    pub size: u64,
}

#[derive(Clone, Debug)]
pub struct Past {
    pub title: String,
    pub ok: bool,
    pub message: String,
    pub at: i64,
}

#[derive(Clone, Default)]
pub struct View {
    pub link: Option<Link>,
    pub status: Status,
    pub detail: String,
    pub caps: Option<Capabilities>,
    pub jobs: Vec<Activity>,
    pub past: Vec<Past>,
    pub cpu: f64,
}

/// The settings this side needs, copied whenever they change.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Engine {
    pub ffmpeg: String,
    pub ffprobe: String,
    /// Disk space that is never offered, so a borrowed job cannot fill this computer.
    pub keep_free: u64,
}

#[derive(Default)]
struct Inner {
    view: View,
    engine: Engine,
    stops: Vec<(String, Arc<AtomicBool>)>,
}

struct Shared {
    inner: Mutex<Inner>,
    /// Goes up when this computer joins or leaves; an older loop notices and ends.
    epoch: AtomicU64,
    /// Raised when a job ends, so the next one is asked for without waiting half a minute.
    hurry: AtomicBool,
    ctx: egui::Context,
}

pub struct Helper {
    shared: Arc<Shared>,
}

fn store() -> PathBuf {
    data_dir().join("helper.json")
}

fn scratch_root() -> PathBuf {
    data_dir().join("borrowed-work")
}

impl Helper {
    pub fn new(ctx: egui::Context, engine: Engine, live: bool) -> Self {
        let link: Option<Link> = std::fs::read_to_string(store())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .filter(|l: &Link| !l.credential.is_empty());
        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner {
                view: View {
                    status: if link.is_some() { Status::Connecting } else { Status::NotPaired },
                    link: link.clone(),
                    ..Default::default()
                },
                engine,
                stops: vec![],
            }),
            epoch: AtomicU64::new(1),
            hurry: AtomicBool::new(false),
            ctx,
        });
        if live {
            // Left over from a crash or a power cut; nothing in here is ever an original.
            let _ = std::fs::remove_dir_all(scratch_root());
            if link.is_some() {
                shared.start(1);
            }
        }
        Self { shared }
    }

    pub fn view(&self) -> View {
        self.shared.lock().view.clone()
    }

    pub fn set_engine(&self, engine: Engine) {
        let mut g = self.shared.lock();
        if g.engine != engine {
            if g.engine.ffmpeg != engine.ffmpeg {
                // Another FFmpeg may have other encoders. Prove them again before the next claim.
                g.view.caps = None;
            }
            g.engine = engine;
        }
    }

    pub fn join(&self, server: &str, code: &str, concurrency: u32) {
        let server = match tidy_address(server) {
            Ok(s) => s,
            Err(why) => {
                self.shared.lock().view.detail = why;
                return;
            }
        };
        let epoch = self.shared.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut g = self.shared.lock();
            g.view.status = Status::Joining;
            g.view.detail = "Trying each encoder on this computer, which takes a few seconds".into();
        }
        let (shared, code) = (self.shared.clone(), code.to_string());
        let concurrency = concurrency.clamp(1, MAX_CONCURRENCY);
        std::thread::spawn(move || {
            let result = shared.join(&server, &code, concurrency);
            if shared.epoch.load(Ordering::SeqCst) != epoch {
                return;
            }
            match result {
                Ok(link) => {
                    save_link(&link);
                    {
                        let mut g = shared.lock();
                        g.view.link = Some(link);
                        g.view.status = Status::Connecting;
                        g.view.detail.clear();
                    }
                    shared.start(epoch);
                }
                Err(why) => {
                    let mut g = shared.lock();
                    g.view.status = Status::NotPaired;
                    g.view.detail = why;
                }
            }
            shared.ctx.request_repaint();
        });
    }

    /// Finish what is running, then take nothing new. Or, with `now`, hand it back at once.
    pub fn pause(&self, paused: bool, now: bool) {
        let mut g = self.shared.lock();
        if let Some(l) = g.view.link.as_mut() {
            l.paused = paused;
            save_link(l);
        }
        if now {
            for (_, stop) in &g.stops {
                stop.store(true, Ordering::SeqCst);
            }
        }
        self.shared.hurry.store(!paused, Ordering::SeqCst);
    }

    pub fn set_concurrency(&self, n: u32) {
        if let Some(l) = self.shared.lock().view.link.as_mut() {
            l.concurrency = n.clamp(1, MAX_CONCURRENCY);
            save_link(l);
        }
    }

    pub fn leave(&self) {
        self.shared.epoch.fetch_add(1, Ordering::SeqCst);
        self.shared.forget("");
    }

    /// Hand running work back before the app closes, so it does not wait for a time-out.
    pub fn close(&self, wait: Duration) {
        let until = Instant::now() + wait;
        while !self.shared.lock().stops.is_empty() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(40));
        }
    }
}

fn save_link(link: &Link) {
    if let Ok(text) = serde_json::to_string_pretty(link) {
        write_private(&store(), &text);
    }
}

pub fn tidy_address(typed: &str) -> Result<String, String> {
    let t = typed.trim();
    let t = t.split(['?', '#']).next().unwrap_or("");
    let (scheme, host) = match t.split_once("://") {
        Some((s, h)) => (s.to_lowercase(), h),
        None => ("http".to_string(), t),
    };
    let host = host.trim_end_matches('/');
    let odd = host.is_empty() || host.starts_with('/') || host.contains(char::is_whitespace) || host.contains('@');
    if odd || !matches!(scheme.as_str(), "http" | "https") {
        return Err("Type the other computer's address, such as 192.168.1.20:8787".into());
    }
    Ok(format!("{scheme}://{host}"))
}

// ── talking to the other computer ─────────────────────────────────────────────

/// Why a request did not work.
enum Trouble {
    /// An answer, just not a good one: the status and the sentence that came with it.
    Said(u16, String),
    /// No answer at all.
    Silent(String),
}

impl Trouble {
    fn text(&self) -> String {
        match self {
            Trouble::Said(status, t) if t.is_empty() => format!("The other computer answered with error {status}"),
            Trouble::Said(_, t) => t.clone(),
            Trouble::Silent(t) => format!("The other computer did not answer ({t})"),
        }
    }
    /// Whether the job itself is over, as opposed to a restart or a bad moment.
    fn is_final(&self) -> bool {
        matches!(self, Trouble::Said(400 | 401 | 403 | 404 | 409 | 413, _))
    }
}

#[derive(Clone)]
struct Line {
    server: String,
    credential: String,
    quick: ureq::Agent,
    bulk: ureq::Agent,
}

impl Line {
    fn new(server: &str, credential: &str) -> Self {
        // Redirects are not followed: the credential must only ever go where it was issued.
        let base = || {
            ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(10))
                .redirects(0)
                .user_agent("optimisarr-worker")
        };
        Self {
            server: server.into(),
            credential: credential.into(),
            quick: base().timeout(Duration::from_secs(30)).build(),
            // The first byte of a large film can take minutes while its checksum is worked out.
            bulk: base()
                .timeout_read(Duration::from_secs(600))
                .timeout_write(Duration::from_secs(120))
                .build(),
        }
    }

    fn request(&self, agent: &ureq::Agent, method: &str, path: &str) -> ureq::Request {
        let r = agent.request(method, &format!("{}/api/workers/{path}", self.server));
        if self.credential.is_empty() {
            r
        } else {
            r.set("Authorization", &format!("Bearer {}", self.credential))
        }
    }

    fn post(&self, path: &str, body: &impl Serialize) -> Result<ureq::Response, Trouble> {
        let text = serde_json::to_string(body).unwrap_or_default();
        settle(
            self.request(&self.quick, "POST", path)
                .set("Content-Type", "application/json")
                .send_string(&text),
        )
    }

    fn lease(&self, lease: &str, action: &str) -> String {
        format!("leases/{lease}/{action}")
    }
}

#[allow(clippy::result_large_err)]
fn settle(r: Result<ureq::Response, ureq::Error>) -> Result<ureq::Response, Trouble> {
    match r {
        Ok(r) if r.status() < 300 => Ok(r),
        Ok(r) => Err(Trouble::Said(
            r.status(),
            "That address sends visitors elsewhere. Type the address it leads to instead.".into(),
        )),
        Err(ureq::Error::Status(status, r)) => {
            let text = read_text(r).unwrap_or_default();
            let said = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v["error"].as_str().map(String::from));
            Err(Trouble::Said(status, said.unwrap_or_default()))
        }
        Err(ureq::Error::Transport(t)) => Err(Trouble::Silent(t.kind().to_string())),
    }
}

fn read_text(r: ureq::Response) -> Option<String> {
    let mut text = String::new();
    r.into_reader().take(1024 * 1024).read_to_string(&mut text).ok()?;
    Some(text)
}

fn read_json<T: serde::de::DeserializeOwned>(r: ureq::Response) -> Result<T, Trouble> {
    read_text(r)
        .and_then(|t| serde_json::from_str(&t).ok())
        .ok_or_else(|| Trouble::Silent("its answer could not be read".into()))
}

// ── what this computer can really do ──────────────────────────────────────────

const VIDEO_ENCODERS: &[&str] = &[
    "hevc_nvenc", "h264_nvenc", "av1_nvenc", "hevc_amf", "h264_amf", "hevc_qsv", "h264_qsv",
    "av1_qsv", "hevc_vaapi", "h264_vaapi", "av1_vaapi", "hevc_videotoolbox", "h264_videotoolbox",
    "libx265", "libx264", "libsvtav1",
];
const AUDIO_ENCODERS: &[&str] = &["aac", "libopus", "libmp3lame"];

/// A graphics encoder that cannot work says so at once; a software encoder on a busy machine,
/// with a virus scanner reading FFmpeg's own libraries for the first time, can take twenty
/// seconds before it writes a single frame. Judging both by the same short clock is how a
/// machine that really can make HEVC ends up telling the server it cannot.
const HARDWARE_SECONDS: u64 = 15;
const SOFTWARE_SECONDS: u64 = 60;
/// Four at a time: enough to keep the wait short, few enough that the probes do not starve
/// each other on a small machine.
const PROBES_AT_ONCE: usize = 4;

/// Being listed by FFmpeg proves nothing about the graphics card, so each encoder makes a few
/// frames for real and only the ones that manage it are offered.
///
/// They are tried a few at a time with a time limit each: a driver that hangs, which happens on
/// machines with two makes of graphics, then costs seconds instead of minutes.
pub fn prove(ffmpeg: &str) -> Capabilities {
    let never = AtomicBool::new(false);
    let patience = |enc: &str| {
        Some(Duration::from_secs(if enc.starts_with("lib") { SOFTWARE_SECONDS } else { HARDWARE_SECONDS }))
    };
    let run = |args: &[&str], limit: Option<Duration>| {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        proc::capture(ffmpeg, &args, None, &never, limit)
    };
    let listed = run(&["-hide_banner", "-encoders"], Some(Duration::from_secs(30))).stdout;
    let names: Vec<&str> = listed
        .lines()
        .filter_map(|l| l.split_whitespace().nth(1))
        .collect();

    let picture = "color=c=black:s=320x240:r=25:d=0.2";
    let sound = "anullsrc=r=48000:cl=stereo:d=0.2";
    let video = |enc: &str| {
        let mut a = vec!["-hide_banner", "-nostdin", "-v", "error"];
        if enc.ends_with("_vaapi") {
            a.extend(["-vaapi_device", "/dev/dri/renderD128"]);
        } else if enc.ends_with("_qsv") {
            a.extend(["-init_hw_device", "qsv=hw", "-filter_hw_device", "hw"]);
        }
        a.extend(["-f", "lavfi", "-i", picture, "-frames:v", "3"]);
        if enc.ends_with("_vaapi") {
            a.extend(["-vf", "format=nv12,hwupload"]);
        } else if enc.ends_with("_qsv") {
            a.extend(["-vf", "format=nv12,hwupload=extra_hw_frames=64,format=qsv"]);
        }
        a.extend(["-c:v", enc, "-f", "null", "-"]);
        run(&a, patience(enc)).ok
    };
    let audio = |enc: &str| {
        let args = ["-hide_banner", "-nostdin", "-v", "error", "-f", "lavfi", "-i", sound, "-c:a", enc, "-f", "null", "-"];
        run(&args, patience(enc)).ok
    };
    let keep = |list: &[&str], works: &(dyn Fn(&str) -> bool + Sync)| -> Vec<String> {
        let wanted: Vec<&str> = list.iter().copied().filter(|e| names.contains(e)).collect();
        let mut kept: Vec<String> = Vec::new();
        for batch in wanted.chunks(PROBES_AT_ONCE) {
            let tried: Vec<(&str, bool)> = std::thread::scope(|s| {
                let running: Vec<_> = batch
                    .iter()
                    .map(|e| (*e, s.spawn(move || works(e))))
                    .collect();
                running.into_iter().map(|(e, t)| (e, t.join().unwrap_or(false))).collect()
            });
            kept.extend(tried.into_iter().filter(|(_, ok)| *ok).map(|(e, _)| e.to_string()));
        }
        kept
    };
    Capabilities {
        operating_system: match std::env::consts::OS {
            "macos" => "macOS",
            other => other,
        }
        .into(),
        architecture: match std::env::consts::ARCH {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            other => other,
        }
        .into(),
        protocol_minimum: PROTOCOL_MINIMUM,
        protocol_maximum: WORKER_PROTOCOL,
        video_encoders: keep(VIDEO_ENCODERS, &video),
        audio_encoders: keep(AUDIO_ENCODERS, &audio),
        hardware_decoders: vec![],
        // Scoring for a server needs models most FFmpeg builds lack, so it is not claimed.
        vmaf: "None".into(),
        free_scratch_bytes: 0,
        max_concurrency: 0,
        sidecar_version: Some(format!("desktop {}", env!("CARGO_PKG_VERSION"))),
        extra_options: EXTRA_OPTIONS.iter().map(|o| o.to_string()).collect(),
    }
}

// ── the loop ──────────────────────────────────────────────────────────────────

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn current(&self, epoch: u64) -> bool {
        self.epoch.load(Ordering::SeqCst) == epoch && !proc::SHUTDOWN.load(Ordering::SeqCst)
    }

    /// Drop the pairing on this side, handing back anything that is running.
    fn forget(&self, why: &str) {
        let _ = std::fs::remove_file(store());
        let mut g = self.lock();
        for (_, stop) in &g.stops {
            stop.store(true, Ordering::SeqCst);
        }
        g.view.link = None;
        g.view.status = Status::NotPaired;
        g.view.detail = why.into();
        drop(g);
        self.ctx.request_repaint();
    }

    fn say(&self, status: Status, detail: impl Into<String>) {
        let mut g = self.lock();
        g.view.status = status;
        g.view.detail = detail.into();
        drop(g);
        self.ctx.request_repaint();
    }

    fn capabilities(&self) -> Capabilities {
        let (known, engine) = {
            let g = self.lock();
            (g.view.caps.clone(), g.engine.clone())
        };
        let mut caps = known.unwrap_or_else(|| {
            let caps = prove(&engine.ffmpeg);
            self.lock().view.caps = Some(caps.clone());
            caps
        });
        let free = proc::free_bytes(&data_dir()).unwrap_or(0);
        caps.free_scratch_bytes = free.saturating_sub(engine.keep_free) as i64;
        caps.max_concurrency = self
            .lock()
            .view
            .link
            .as_ref()
            .map_or(1, |l| l.concurrency.clamp(1, MAX_CONCURRENCY)) as i64;
        caps
    }

    fn join(&self, server: &str, code: &str, concurrency: u32) -> Result<Link, String> {
        self.lock().view.caps = None;
        let mut caps = self.capabilities();
        caps.max_concurrency = concurrency as i64;
        if caps.video_encoders.is_empty() {
            return Err("FFmpeg on this computer could not encode a test picture, so it cannot help yet. Check FFmpeg in Settings".into());
        }
        let line = Line::new(server, "");
        let request = PairRequest {
            code: code.into(),
            name: computer_name(),
            capabilities: caps,
        };
        let reply: PairReply = line
            .post("pair", &request)
            .and_then(read_json)
            .map_err(|t| match t {
                Trouble::Said(404 | 405, _) => "There is no Optimisarr at that address. Check the address and the port".to_string(),
                other => other.text(),
            })?;
        Ok(Link {
            server: server.into(),
            worker_id: reply.worker_id,
            credential: reply.credential,
            paired_at: now_ms(),
            concurrency,
            paused: false,
        })
    }

    fn start(self: &Arc<Self>, epoch: u64) {
        let me = self.clone();
        std::thread::spawn(move || me.run(epoch));
    }

    fn run(self: &Arc<Self>, epoch: u64) {
        let Some(link) = self.lock().view.link.clone() else { return };
        let line = Line::new(&link.server, &link.credential);
        let mut cpu = CpuMeter::new();
        let mut next_beat = Instant::now();
        while self.current(epoch) {
            if Instant::now() >= next_beat {
                let beat = Heartbeat {
                    capabilities: self.capabilities(),
                    cpu_busy_fraction: Some(cpu.read()),
                    gpu_busy_fraction: None,
                };
                self.lock().view.cpu = beat.cpu_busy_fraction.unwrap_or(0.0);
                if !self.current(epoch) {
                    return;
                }
                let mut pause = HEARTBEAT_SECS;
                match line.post("heartbeat", &beat).and_then(read_json::<HeartbeatReply>) {
                    Ok(reply) => {
                        pause = reply.heartbeat_interval_seconds.clamp(5, 120);
                        if reply.draining {
                            self.say(Status::Draining, "The other computer asked this one to stop taking work");
                        } else {
                            self.say(Status::Online, "");
                        }
                    }
                    Err(Trouble::Said(401, _)) => {
                        if self.current(epoch) {
                            self.epoch.fetch_add(1, Ordering::SeqCst);
                            self.forget("The other computer disconnected this one. Pair again with a new code");
                        }
                        return;
                    }
                    Err(t) => self.say(Status::Unreachable, t.text()),
                }
                next_beat = Instant::now() + Duration::from_secs(pause);
                self.hurry.store(true, Ordering::SeqCst);
            }
            let ask = self.hurry.swap(false, Ordering::SeqCst);
            if ask && self.lock().view.status == Status::Online && !self.claim_all(&line, epoch) {
                next_beat = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Take films until there is no more room or no more work. False when the pairing itself
    /// was refused, which the next heartbeat should look into at once.
    fn claim_all(self: &Arc<Self>, line: &Line, epoch: u64) -> bool {
        while self.current(epoch) {
            {
                let g = self.lock();
                let Some(l) = &g.view.link else { return true };
                if l.paused || g.stops.len() >= l.concurrency as usize {
                    return true;
                }
            }
            match line.post("claim", &json!({})) {
                Ok(r) if r.status() == 204 => return true,
                Ok(r) => match read_json::<Assignment>(r) {
                    Ok(a) if safe_id(&a.lease_id) => self.begin(line.clone(), a),
                    _ => {
                        self.say(Status::Online, "The other computer offered a job this app could not read");
                        return true;
                    }
                },
                Err(Trouble::Said(401, _)) => return false,
                Err(t) => {
                    self.say(Status::Unreachable, t.text());
                    return true;
                }
            }
        }
        true
    }

    fn begin(self: &Arc<Self>, line: Line, a: Assignment) {
        let stop = Arc::new(AtomicBool::new(false));
        {
            let mut g = self.lock();
            g.stops.push((a.lease_id.clone(), stop.clone()));
            g.view.jobs.push(Activity {
                lease: a.lease_id.clone(),
                title: a.title.chars().filter(|c| !c.is_control()).take(200).collect(),
                encoder: a.video_encoder.clone().or(a.audio_encoder.clone()).unwrap_or_default(),
                stage: Stage::FetchingSource,
                progress: Some(0.0),
                speed: String::new(),
                size: a.source_bytes,
            });
        }
        self.ctx.request_repaint();
        let me = self.clone();
        std::thread::spawn(move || {
            let folder = scratch_root().join(&a.lease_id);
            let engine = me.lock().engine.clone();
            let run = Run {
                shared: &me,
                line: &line,
                a: &a,
                engine: &engine,
                folder: &folder,
                stop: &stop,
                lost: AtomicBool::new(false),
                stage: Mutex::new((Stage::FetchingSource, None)),
                over: AtomicBool::new(false),
            };
            let (ok, message, no_room) = run.to_the_end();
            let _ = std::fs::remove_dir_all(&folder);
            {
                let mut g = me.lock();
                g.view.past.insert(
                    0,
                    Past {
                        title: a.title.clone(),
                        ok,
                        message,
                        at: now_ms() / 1000,
                    },
                );
                g.view.past.truncate(20);
                g.view.jobs.retain(|j| j.lease != a.lease_id);
            }
            me.ctx.request_repaint();
            if no_room {
                // Keep the slot for a while, or the same film would come straight back.
                let until = Instant::now() + CAPACITY_PAUSE;
                while Instant::now() < until && !stop.load(Ordering::SeqCst) && !proc::SHUTDOWN.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
            me.lock().stops.retain(|(id, _)| *id != a.lease_id);
            me.hurry.store(true, Ordering::SeqCst);
        });
    }
}

/// The id becomes part of a folder name and an address, so it may only look like an id.
fn safe_id(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

// ── one job ───────────────────────────────────────────────────────────────────

struct Run<'a> {
    shared: &'a Shared,
    line: &'a Line,
    a: &'a Assignment,
    engine: &'a Engine,
    folder: &'a Path,
    stop: &'a AtomicBool,
    /// The other computer no longer counts this job as ours.
    lost: AtomicBool,
    stage: Mutex<(Stage, Option<f64>)>,
    over: AtomicBool,
}

/// Why a job stopped, and what the other computer should hear about it.
enum Stopped {
    Refuse(String),
    NoRoom(String),
    TooBig(u64),
    TooSmall(u64),
    /// Paused, disconnected or closing here; or no longer ours there.
    Halted,
}

type Step<T> = Result<T, Stopped>;

impl Run<'_> {
    fn to_the_end(&self) -> (bool, String, bool) {
        let result = std::thread::scope(|s| {
            s.spawn(|| self.keep_alive());
            let r = self.work();
            self.over.store(true, Ordering::SeqCst);
            r
        });
        let id = &self.a.lease_id;
        // Telling the other computer that the job is over matters: until it hears, it keeps the
        // film marked as taken and nobody else can have it. A single dropped request used to
        // leave it there until the lease went quiet, so this speaks up again a few times.
        let tell = |action: &str, body: Value| {
            for attempt in 0..5 {
                if attempt > 0 {
                    std::thread::sleep(Duration::from_millis(400 * attempt));
                }
                match self.line.post(&self.line.lease(id, action), &body) {
                    Err(t) if !t.is_final() && !proc::SHUTDOWN.load(Ordering::SeqCst) => {}
                    _ => return,
                }
            }
        };
        match result {
            Ok(()) => (true, "Delivered. The other computer checks it before replacing anything".into(), false),
            Err(Stopped::Halted) if self.lost.load(Ordering::SeqCst) => {
                (false, "The other computer took this job back".into(), false)
            }
            Err(Stopped::Halted) => {
                tell("interrupted", json!({}));
                (false, "Stopped here and handed back".into(), false)
            }
            Err(Stopped::Refuse(why)) => {
                let short: String = why.chars().take(MAX_FAILURE_CHARS).collect();
                tell("release", json!({ "failure": short }));
                (false, why.lines().last().unwrap_or("Handed back").to_string(), false)
            }
            Err(Stopped::NoRoom(why)) => {
                tell("capacity-unavailable", json!({}));
                (false, why, true)
            }
            Err(Stopped::TooBig(n)) => {
                tell("size-budget-exceeded", json!({ "observedBytes": n }));
                (false, format!("The result grew to {}, larger than allowed", fmt_size(n)), false)
            }
            Err(Stopped::TooSmall(n)) => {
                tell("size-budget-undershot", json!({ "observedBytes": n }));
                (false, format!("The result was only {}, smaller than allowed", fmt_size(n)), false)
            }
        }
    }

    fn halted(&self) -> bool {
        self.stop.load(Ordering::SeqCst) || proc::SHUTDOWN.load(Ordering::SeqCst)
    }

    fn go_on(&self) -> Step<()> {
        if self.halted() {
            Err(Stopped::Halted)
        } else {
            Ok(())
        }
    }

    fn at(&self, stage: Stage, encoded: Option<f64>, progress: Option<f64>, speed: &str) {
        *self.stage.lock().unwrap_or_else(|e| e.into_inner()) = (stage, encoded);
        let mut g = self.shared.lock();
        if let Some(j) = g.view.jobs.iter_mut().find(|j| j.lease == self.a.lease_id) {
            j.stage = stage;
            j.progress = progress.map(|p| p.clamp(0.0, 1.0));
            j.speed = speed.into();
        }
        drop(g);
        self.shared.ctx.request_repaint();
    }

    /// Tell the other computer every few seconds that the job is alive.
    fn keep_alive(&self) {
        let every = Duration::from_secs((self.a.renew_within_seconds / 2).clamp(5, 15));
        let mut cpu = CpuMeter::new();
        let mut last_ok = Instant::now();
        let mut next = Instant::now();
        while !self.over.load(Ordering::SeqCst) {
            if Instant::now() < next {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            next = Instant::now() + every;
            let (stage, encoded) = *self.stage.lock().unwrap_or_else(|e| e.into_inner());
            let renewal = Renewal {
                stage: format!("{stage:?}"),
                encoded_seconds: encoded,
                cpu_busy_fraction: Some(cpu.read()),
                gpu_busy_fraction: None,
            };
            let given_up = match self.line.post(&self.line.lease(&self.a.lease_id, "renew"), &renewal) {
                Ok(_) => {
                    last_ok = Instant::now();
                    false
                }
                Err(Trouble::Said(401 | 403 | 409, _)) => !self.over.load(Ordering::SeqCst),
                Err(_) => last_ok.elapsed() > LOST_CONTACT,
            };
            if given_up {
                self.lost.store(true, Ordering::SeqCst);
                self.stop.store(true, Ordering::SeqCst);
                return;
            }
        }
    }

    fn work(&self) -> Step<()> {
        let a = self.a;
        if let Some(why) = measure::unsupported(a) {
            return Err(Stopped::Refuse(why.into()));
        }
        let ext = a.output_extension.trim_start_matches('.').to_string();
        // Checked before anything is downloaded, and in full: a command is never repaired.
        check_command(&a.arguments, &ext, cfg!(target_os = "linux"))
            .map_err(|why| Stopped::Refuse(format!("This worker refused the encode command: {why}.")))?;

        let no_room = |e: &dyn std::fmt::Display| Stopped::NoRoom(format!("The working folder could not be used: {e}"));
        std::fs::create_dir_all(self.folder).map_err(|e| no_room(&e))?;
        let free = proc::free_bytes(self.folder).unwrap_or(0);
        if free < scratch_needed(a.source_bytes).saturating_add(self.engine.keep_free) {
            return Err(Stopped::NoRoom(format!(
                "Not enough free space here for {}",
                fmt_size(a.source_bytes)
            )));
        }

        let source = self.folder.join("source");
        let declared = self.fetch(&source)?;
        let source_sha = self.hash(&source)?;
        if !declared.is_empty() && !declared.eq_ignore_ascii_case(&source_sha) {
            return Err(Stopped::Refuse(
                "The film was damaged on its way here, so it was not encoded.".into(),
            ));
        }

        let stem = self.folder.join("result");
        let name = format!("result.{ext}");
        let result = self.folder.join(&name);
        let args = fill_in(&a.arguments, &source, &stem);
        let length = a
            .source_media
            .as_ref()
            .and_then(|m| m.duration_seconds)
            .filter(|d| *d > 0.0);
        self.at(Stage::Encoding, Some(0.0), length.map(|_| 0.0), "");
        let limit = a.max_candidate_bytes.map(|m| (result.clone(), m));
        let ended = proc::encode(&self.engine.ffmpeg, &args, self.stop, limit, |p| {
            self.at(Stage::Encoding, Some(p.seconds), length.map(|l| p.seconds / l), &p.speed);
        });
        match ended {
            Ended::Ok => {}
            Ended::Stopped => return Err(Stopped::Halted),
            Ended::TooBig(n) => return Err(Stopped::TooBig(n)),
            Ended::Failed(text) => {
                // FFmpeg repeats the paths it was given; those are this computer's business.
                let text = text.replace(&*self.folder.to_string_lossy(), "").replace(&*data_dir().to_string_lossy(), "");
                return Err(Stopped::Refuse(format!("FFmpeg could not encode this film.\n{text}")));
            }
        }
        let size = std::fs::metadata(&result).map(|m| m.len()).unwrap_or(0);
        if size == 0 {
            return Err(Stopped::Refuse("FFmpeg finished without writing a file.".into()));
        }
        if a.min_candidate_bytes.is_some_and(|m| size < m) {
            return Err(Stopped::TooSmall(size));
        }

        self.at(Stage::Measuring, None, None, "");
        let result_sha = self.hash(&result)?;
        if let Some(contract) = &a.full_verification {
            let tools = Tools {
                ffmpeg: &self.engine.ffmpeg,
                ffprobe: &self.engine.ffprobe,
                folder: self.folder,
                stop: self.stop,
            };
            let facts = measure::evidence(&tools, contract, "source", &name, &source_sha, &result_sha);
            self.go_on()?;
            let path = self.line.lease(&a.lease_id, "verification");
            self.until_answered(|| self.line.post(&path, &facts))?;
        }
        self.deliver(&result, size, &source_sha, &result_sha)
    }

    fn hash(&self, path: &Path) -> Step<String> {
        sha256_file(path, || !self.halted()).map_err(|e| {
            if self.halted() {
                Stopped::Halted
            } else {
                Stopped::NoRoom(format!("A working file could not be read: {e}"))
            }
        })
    }

    /// Repeat something through restarts and dropped connections. The bound is `keep_alive`,
    /// which stops the job once the other computer has been silent for too long.
    fn until_answered(&self, mut ask: impl FnMut() -> Result<ureq::Response, Trouble>) -> Step<ureq::Response> {
        loop {
            self.go_on()?;
            match ask() {
                Ok(r) => return Ok(r),
                Err(t) if t.is_final() => return Err(Stopped::Refuse(t.text())),
                Err(_) => self.wait_a_little(),
            }
        }
    }

    fn wait_a_little(&self) {
        let until = Instant::now() + RETRY_PAUSE;
        while Instant::now() < until && !self.halted() {
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Download the film, picking up where a broken connection left off.
    fn fetch(&self, to: &Path) -> Step<String> {
        let total = self.a.source_bytes;
        let disk = |e: std::io::Error| Stopped::NoRoom(format!("The film could not be saved here: {e}"));
        let mut file = std::fs::File::create(to).map_err(disk)?;
        let mut have = 0u64;
        let mut declared = String::new();
        let mut buf = vec![0u8; 256 * 1024];
        let mut shown = Instant::now();
        let path = self.line.lease(&self.a.lease_id, "source");
        self.at(Stage::FetchingSource, None, Some(0.0), "");
        while have < total || total == 0 {
            let response = self.until_answered(|| {
                let mut r = self.line.request(&self.line.bulk, "GET", &path);
                if have > 0 {
                    r = r.set("Range", &format!("bytes={have}-"));
                }
                settle(r.call())
            })?;
            if let Some(sha) = response.header(H_SOURCE_SHA) {
                declared = sha.to_string();
            }
            if have > 0 && response.status() != 206 {
                // It sent the whole film again, so start again rather than join two beginnings.
                file.set_len(0).and_then(|_| file.seek(SeekFrom::Start(0))).map_err(disk)?;
                have = 0;
            }
            let mut body = response.into_reader();
            loop {
                self.go_on()?;
                let Ok(n) = body.read(&mut buf) else { break };
                if n == 0 {
                    break;
                }
                if have + n as u64 > total {
                    return Err(Stopped::Refuse("The film was longer than announced.".into()));
                }
                file.write_all(&buf[..n]).map_err(disk)?;
                have += n as u64;
                if shown.elapsed() > Duration::from_millis(250) {
                    shown = Instant::now();
                    self.at(Stage::FetchingSource, None, Some(have as f64 / total.max(1) as f64), "");
                }
            }
            if total == 0 {
                break;
            }
            if have < total {
                self.wait_a_little();
            }
        }
        file.flush().map_err(disk)?;
        Ok(declared)
    }

    /// Send the result in pieces. The other computer says how much it already has, so a retry
    /// never repeats a piece or leaves a gap.
    fn deliver(&self, result: &Path, size: u64, source_sha: &str, result_sha: &str) -> Step<()> {
        let id = &self.a.lease_id;
        let disk = |e: std::io::Error| Stopped::NoRoom(format!("The result could not be read back: {e}"));
        let mut file = std::fs::File::open(result).map_err(disk)?;
        let ask_offset = || -> Step<u64> {
            let path = self.line.lease(id, "result/offset");
            let r = self.until_answered(|| settle(self.line.request(&self.line.quick, "GET", &path).call()))?;
            let v: Value = read_json(r).map_err(|t| Stopped::Refuse(t.text()))?;
            Ok(v["bytes"].as_u64().unwrap_or(0))
        };
        let path = self.line.lease(id, "result");
        let mut buf = vec![0u8; CHUNK_BYTES];
        let mut offset = ask_offset()?;
        let mut disagreements = 0;
        while offset < size {
            self.at(Stage::Delivering, None, Some(offset as f64 / size as f64), "");
            file.seek(SeekFrom::Start(offset)).map_err(disk)?;
            let want = (size - offset).min(CHUNK_BYTES as u64) as usize;
            file.read_exact(&mut buf[..want]).map_err(disk)?;
            self.go_on()?;
            let sent = settle(
                self.line
                    .request(&self.line.bulk, "PATCH", &path)
                    .set("Content-Type", "application/octet-stream")
                    .set(H_OFFSET, &offset.to_string())
                    .send_bytes(&buf[..want]),
            );
            match sent {
                Ok(_) => {
                    offset += want as u64;
                    disagreements = 0;
                }
                Err(Trouble::Said(409, why)) => {
                    // It keeps count, not us. Ask, and carry on from there.
                    disagreements += 1;
                    if disagreements > 5 {
                        return Err(Stopped::Refuse(why));
                    }
                    offset = ask_offset()?;
                }
                Err(t) if t.is_final() => return Err(Stopped::Refuse(t.text())),
                Err(_) => {
                    self.wait_a_little();
                    offset = ask_offset()?;
                }
            }
        }
        self.at(Stage::Delivering, None, Some(1.0), "");
        let path = self.line.lease(id, "result/complete");
        // Once this is accepted the job is no longer ours, and a late renewal being refused
        // must not be mistaken for losing it.
        self.until_answered(|| {
            let r = settle(
                self.line
                    .request(&self.line.bulk, "POST", &path)
                    .set(H_SOURCE_SHA, source_sha)
                    .set(H_CANDIDATE_SHA, result_sha)
                    .send_bytes(&[]),
            );
            if r.is_ok() {
                self.over.store(true, Ordering::SeqCst);
            }
            r
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_accepted_the_way_people_type_them() {
        assert_eq!(tidy_address(" 192.168.1.20:8787/ ").unwrap(), "http://192.168.1.20:8787");
        assert_eq!(tidy_address("https://media.example/opt/").unwrap(), "https://media.example/opt");
        assert!(tidy_address("").is_err());
        assert!(tidy_address("http://").is_err());
        assert!(tidy_address("http://someone@host").is_err());
    }

    #[test]
    fn a_job_id_cannot_walk_out_of_its_folder() {
        assert!(safe_id(&new_lease_id()));
        assert!(!safe_id("../../x-y-z"));
        assert!(!safe_id("..\\..\\aaaa"));
        assert!(!safe_id(""));
    }
}
