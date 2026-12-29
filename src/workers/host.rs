//! This computer in charge: pairing, leases, and the small web service paired machines talk to.
//!
//! What a paired machine can do is deliberately narrow. It can ask for work, download the one
//! film it was given, and upload one result. It is never told a path, it cannot change anything
//! about the queue, and what it returns is only a candidate: this computer checks it like any
//! other encode before the original moves.

use super::protocol::*;
use crate::jobs::{self, JobSpec, Outbox, Update};
use crate::model::*;
use crate::proc;
use crate::rules;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

const MAX_REQUESTS: usize = 64;
const MAX_JSON: u64 = 256 * 1024;
const MAX_UPLOAD_CHUNK: u64 = 64 * 1024 * 1024;

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct WorkerRecord {
    pub id: u32,
    pub name: String,
    /// SHA-256 of the credential. `None` once access is withdrawn.
    pub fingerprint: Option<String>,
    pub protocol: u32,
    pub caps: Capabilities,
    pub draining: bool,
    pub paired_at: i64,
    pub last_seen: i64,
    pub cpu: Option<f64>,
    pub gpu: Option<f64>,
    pub last_problem: String,
    pub last_problem_at: i64,
    pub delivered: u32,
}

impl WorkerRecord {
    pub fn revoked(&self) -> bool {
        self.fingerprint.is_none()
    }
    pub fn online(&self, now: i64) -> bool {
        !self.revoked() && now - self.last_seen < OFFLINE_AFTER_MS
    }
    fn slots(&self) -> usize {
        self.caps.max_concurrency.clamp(0, 16) as usize
    }
    fn problem(&mut self, text: impl Into<String>) {
        self.last_problem = text.into();
        self.last_problem_at = now_ms();
    }
    /// The first encoder, in order of preference, whose command this worker is able to accept.
    fn choose(&self, spec: &JobSpec) -> Option<(String, Vec<String>)> {
        let profile = rules::spec(spec.job.profile);
        if !profile.audio_codec.is_empty()
            && spec.probe.audio_streams > 0
            && !self
                .caps
                .audio_encoders
                .iter()
                .any(|a| a.eq_ignore_ascii_case(profile.audio_codec))
        {
            return None;
        }
        let windows = self.caps.operating_system.to_lowercase().contains("windows");
        rules::worker_encoders(
            spec.job.profile,
            spec.settings.encoder_mode,
            &self.caps.video_encoders,
        )
        .into_iter()
        .find_map(|encoder| {
            let args = rules::build_remote_args(spec.job.profile, &spec.probe, &spec.settings, &encoder, windows);
            let unusual: Vec<String> = args
                .iter()
                .filter(|a| !self.caps.extra_options.contains(a))
                .cloned()
                .collect();
            (minimum_protocol(&unusual) <= self.protocol).then_some((encoder, args))
        })
    }
}

#[derive(Clone, Debug)]
pub struct Offer {
    pub spec: JobSpec,
    pub placement: Placement,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Lease {
    pub id: String,
    pub worker_id: u32,
    pub expires: i64,
    pub stage: Option<Stage>,
    pub encoded: f64,
    max_bytes: Option<u64>,
    source_sha: Option<String>,
    spec: JobSpec,
    #[serde(skip)]
    encoding_since: Option<(i64, f64)>,
    /// Held while bytes are written or a checksum is taken, so two requests cannot interleave.
    #[serde(skip)]
    io: Arc<Mutex<()>>,
}

impl Lease {
    fn part(&self) -> PathBuf {
        work_dir().join(format!("from-worker-{}.part", self.id))
    }
    pub fn job_id(&self) -> u64 {
        self.spec.job.id
    }
    pub fn title(&self) -> String {
        file_stem(&self.spec.job.path)
    }
    pub fn progress(&self) -> f64 {
        (self.encoded / self.spec.probe.duration_s.max(0.01)).clamp(0.0, REMOTE_PROGRESS_CEILING)
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Saved {
    next_id: u32,
    workers: Vec<WorkerRecord>,
    leases: Vec<Lease>,
    handbacks: Vec<Handback>,
}

#[derive(Default)]
struct Inner {
    saved: Saved,
    offers: Vec<Offer>,
    /// Jobs a worker holds or that are being checked: never started here, never offered twice.
    busy: HashSet<u64>,
    finishing: HashMap<u64, Arc<AtomicBool>>,
    ended: VecDeque<(String, u32)>,
    code: Option<PairingCode>,
    just_paired: Option<String>,
    changed: bool,
}

impl Inner {
    fn worker(&mut self, id: u32) -> Option<&mut WorkerRecord> {
        self.saved.workers.iter_mut().find(|w| w.id == id)
    }
    fn held(&self, worker_id: u32) -> usize {
        self.saved
            .leases
            .iter()
            .filter(|l| l.worker_id == worker_id)
            .count()
    }
    fn could_take(&self, spec: &JobSpec, now: i64) -> bool {
        self.saved.workers.iter().any(|w| {
            w.online(now)
                && !w.draining
                && self.held(w.id) < w.slots()
                && may_offer(&self.saved.handbacks, spec.job.id, w.id, now)
                && w.choose(spec).is_some()
        })
    }
    fn remember_end(&mut self, lease: &Lease) {
        self.ended.push_back((lease.id.clone(), lease.worker_id));
        if self.ended.len() > 200 {
            self.ended.pop_front();
        }
        self.changed = true;
    }
}

struct Shared {
    inner: Mutex<Inner>,
    out: Outbox,
    requests: AtomicUsize,
    /// Results are checked one after another; each check already uses the whole processor.
    one_check: Mutex<()>,
}

#[derive(Clone, Default)]
pub struct View {
    pub workers: Vec<WorkerRecord>,
    pub leases: Vec<Lease>,
    pub code: Option<PairingCode>,
}

pub struct Host {
    shared: Arc<Shared>,
    server: Option<(u16, Arc<Server>)>,
    tried: Option<u16>,
    pub error: String,
}

/// How a worker's turn with a job came to an end without a result.
enum GaveUp {
    Refused(String),
    NoRoom,
    Interrupted,
    WentQuiet,
    Withdrawn(String),
}

fn store() -> PathBuf {
    data_dir().join("workers.json")
}

impl Host {
    /// `live` is false for a screenshot, which must not touch anything the real app owns.
    pub fn new(out: Outbox, live: bool, enabled: bool) -> Self {
        let mut saved: Saved = std::fs::read_to_string(store())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let now = now_ms();
        saved.leases.retain(|l| {
            let keep = enabled && l.expires > now;
            if !keep && live {
                let _ = std::fs::remove_file(l.part());
            }
            keep
        });
        let busy = saved.leases.iter().map(|l| l.job_id()).collect();
        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner {
                saved,
                busy,
                ..Default::default()
            }),
            out,
            requests: AtomicUsize::new(0),
            one_check: Mutex::new(()),
        });
        if live {
            let weak = Arc::downgrade(&shared);
            std::thread::spawn(move || {
                while let Some(s) = weak.upgrade() {
                    s.sweep();
                    drop(s);
                    std::thread::sleep(Duration::from_secs(1));
                }
            });
        }
        Self {
            shared,
            server: None,
            tried: None,
            error: String::new(),
        }
    }

    /// Open or close the door to match the settings. Safe to call on every frame.
    pub fn sync_door(&mut self, enabled: bool, port: u16) {
        let wanted = enabled.then_some(port);
        if self.tried == wanted {
            return;
        }
        self.tried = wanted;
        self.error.clear();
        if let Some((_, server)) = self.server.take() {
            server.unblock();
        }
        let Some(port) = wanted else {
            self.shared.lock().code = None;
            self.shared
                .end_all("Workers were turned off, so the job is back in the queue");
            return;
        };
        // A test can keep the door on this computer only, so no firewall question appears.
        let bind = std::env::var("OPTIMISARR_BIND").unwrap_or_else(|_| "0.0.0.0".into());
        match Server::http((bind.as_str(), port)) {
            Ok(server) => {
                let server = Arc::new(server);
                self.server = Some((port, server.clone()));
                let shared = self.shared.clone();
                std::thread::spawn(move || serve(&server, &shared));
            }
            Err(e) => {
                self.error = format!(
                    "Port {port} could not be opened, probably because another program uses it. Choose another number. ({})",
                    e.to_string().trim()
                );
            }
        }
    }

    /// Try the same port again after it could not be opened.
    pub fn retry_door(&mut self) {
        self.tried = None;
    }

    pub fn is_open(&self) -> bool {
        self.server.is_some()
    }

    pub fn view(&self) -> View {
        let g = self.shared.lock();
        let now = now_ms();
        View {
            workers: g.saved.workers.clone(),
            leases: g.saved.leases.clone(),
            code: g.code.clone().filter(|c| c.usable(now)),
        }
    }

    pub fn issue_code(&self) {
        let mut g = self.shared.lock();
        g.code = Some(PairingCode::issue(now_ms()));
        g.just_paired = None;
    }

    pub fn cancel_code(&self) {
        self.shared.lock().code = None;
    }

    /// The name of a machine that has just joined, once.
    pub fn just_paired(&self) -> Option<String> {
        self.shared.lock().just_paired.take()
    }

    pub fn set_draining(&self, id: u32, draining: bool) {
        let mut g = self.shared.lock();
        if let Some(w) = g.worker(id) {
            w.draining = draining;
        }
        g.changed = true;
    }

    /// Withdraw access at once. Whatever it was doing goes back in the queue.
    pub fn revoke(&self, id: u32) {
        let held: Vec<String> = {
            let mut g = self.shared.lock();
            if let Some(w) = g.worker(id) {
                w.fingerprint = None;
                w.draining = false;
            }
            g.saved
                .leases
                .iter()
                .filter(|l| l.worker_id == id)
                .map(|l| l.id.clone())
                .collect()
        };
        for lease in held {
            let why = "Its worker was disconnected, so the job is back in the queue";
            self.shared.give_up(&lease, GaveUp::Withdrawn(why.into()));
        }
        self.shared.save();
    }

    pub fn forget(&self, id: u32) {
        {
            let mut g = self.shared.lock();
            if g.held(id) > 0 {
                return;
            }
            g.saved.workers.retain(|w| w.id != id);
            g.saved.handbacks.retain(|h| h.worker_id != id);
        }
        self.shared.save();
    }

    /// The queue as workers may see it right now. Replaces whatever was there.
    pub fn set_offers(&self, mut offers: Vec<Offer>) {
        let mut g = self.shared.lock();
        offers.retain(|o| {
            !g.busy.contains(&o.spec.job.id) && o.placement != Placement::LocalOnly
        });
        g.offers = offers;
    }

    /// Ask to start a job here. False when a worker got to it first.
    pub fn take_for_this_computer(&self, job_id: u64) -> bool {
        let mut g = self.shared.lock();
        if g.busy.contains(&job_id) {
            return false;
        }
        g.offers.retain(|o| o.spec.job.id != job_id);
        true
    }

    pub fn could_take(&self, spec: &JobSpec) -> bool {
        self.shared.lock().could_take(spec, now_ms())
    }

    /// Whether any paired machine, on or off right now, has an encoder for this profile.
    pub fn knows(&self, profile: Profile, mode: EncoderMode) -> bool {
        self.shared.lock().saved.workers.iter().any(|w| {
            !w.revoked() && !rules::worker_encoders(profile, mode, &w.caps.video_encoders).is_empty()
        })
    }

    pub fn holds(&self, job_id: u64) -> bool {
        self.shared.lock().busy.contains(&job_id)
    }

    /// Stop a job a worker holds, or one being checked. The original is untouched either way.
    pub fn cancel(&self, job_id: u64) -> bool {
        let lease = {
            let g = self.shared.lock();
            if let Some(flag) = g.finishing.get(&job_id) {
                flag.store(true, Ordering::SeqCst);
                return true;
            }
            g.saved.leases.iter().find(|l| l.job_id() == job_id).cloned()
        };
        let Some(lease) = lease else { return false };
        if self.shared.end(&lease.id).is_some() {
            let why = "Stopped by you — the original was never touched".to_string();
            self.shared
                .out
                .ended(&lease.spec, JobState::Cancelled, 0, why, vec![]);
        }
        true
    }

    pub fn close(&mut self) {
        if let Some((_, server)) = self.server.take() {
            server.unblock();
        }
        self.shared.save();
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn save(&self) {
        let text = {
            let mut g = self.lock();
            g.changed = false;
            serde_json::to_string_pretty(&g.saved)
        };
        if let Ok(text) = text {
            write_private(&store(), &text);
        }
    }

    fn sweep(&self) {
        let now = now_ms();
        let (lapsed, changed): (Vec<String>, bool) = {
            let g = self.lock();
            let lapsed = g.saved.leases.iter().filter(|l| l.expires <= now);
            (lapsed.map(|l| l.id.clone()).collect(), g.changed)
        };
        for id in &lapsed {
            self.give_up(id, GaveUp::WentQuiet);
        }
        if changed || !lapsed.is_empty() {
            self.save();
        }
    }

    fn end_all(&self, why: &str) {
        let ids: Vec<String> = {
            let g = self.lock();
            g.saved.leases.iter().map(|l| l.id.clone()).collect()
        };
        for id in &ids {
            self.give_up(id, GaveUp::Withdrawn(why.into()));
        }
        if !ids.is_empty() {
            self.save();
        }
    }

    /// Take a lease out of play and remove its half-finished upload.
    fn end(&self, lease_id: &str) -> Option<Lease> {
        let lease = {
            let mut g = self.lock();
            let at = g.saved.leases.iter().position(|l| l.id == lease_id)?;
            let lease = g.saved.leases.remove(at);
            g.busy.remove(&lease.job_id());
            g.remember_end(&lease);
            lease
        };
        // Wait for a request that is still writing, so the file is not recreated behind us.
        {
            let _io = lease.io.lock();
            let _ = std::fs::remove_file(lease.part());
        }
        Some(lease)
    }

    fn give_up(&self, lease_id: &str, how: GaveUp) {
        let Some(lease) = self.end(lease_id) else {
            return;
        };
        let now = now_ms();
        let job_id = lease.job_id();
        let message = {
            let mut g = self.lock();
            let name = g
                .worker(lease.worker_id)
                .map(|w| w.name.clone())
                .unwrap_or_default();
            let refused = matches!(how, GaveUp::Refused(_));
            let no_room = matches!(how, GaveUp::NoRoom);
            let message = match how {
                GaveUp::Refused(why) => match why.lines().map(str::trim).find(|l| !l.is_empty()) {
                    Some(first) => format!("{name} handed the job back: {first}"),
                    None => format!("{name} handed the job back without saying why"),
                },
                GaveUp::NoRoom => format!("{name} has no room for this film right now"),
                GaveUp::Interrupted => format!("{name} was interrupted and handed the job back"),
                GaveUp::WentQuiet => format!("{name} went quiet, so the job is back in the queue"),
                GaveUp::Withdrawn(why) => why,
            };
            if refused || no_room {
                let known = g
                    .saved
                    .handbacks
                    .iter()
                    .position(|h| h.job_id == job_id && h.worker_id == lease.worker_id);
                let at = known.unwrap_or(g.saved.handbacks.len());
                if known.is_none() {
                    g.saved.handbacks.push(Handback {
                        job_id,
                        worker_id: lease.worker_id,
                        ..Default::default()
                    });
                }
                let h = &mut g.saved.handbacks[at];
                if refused {
                    h.refusals += 1;
                    h.refused_at = now;
                } else {
                    h.capacity_at = now;
                }
            }
            if let Some(w) = g.worker(lease.worker_id) {
                w.problem(&message);
            }
            message
        };
        self.out.send(Update::Requeued { job_id, message });
    }

    // ── what a request may do ─────────────────────────────────────────────────

    fn pair(&self, body: PairRequest) -> Reply {
        let now = now_ms();
        let mut g = self.lock();
        // Nothing on screen is reported as a wrong code: a stranger need not learn more.
        let outcome = match g.code.as_mut() {
            Some(code) => code.redeem(&body.code, now),
            None => Redemption::Incorrect,
        };
        let refusal = match outcome {
            Redemption::Accepted => None,
            Redemption::Incorrect => Some(("incorrectCode", "That pairing code is not right.")),
            Redemption::Expired => Some((
                "expired",
                "That pairing code has expired. Ask for a new one.",
            )),
            Redemption::AlreadyUsed => Some((
                "alreadyRedeemed",
                "That pairing code was already used. Ask for a new one.",
            )),
            Redemption::TooManyAttempts => Some((
                "tooManyAttempts",
                "Too many wrong codes were tried. Ask for a new one.",
            )),
        };
        if let Some((code, text)) = refusal {
            return Reply::error(401, &format!("worker.pairing.{code}"), text);
        }
        let caps = body.capabilities;
        let protocol = match negotiate(caps.protocol_minimum, caps.protocol_maximum) {
            Ok(v) => v,
            Err(why) => return Reply::error(409, "worker.protocol.incompatible", &why),
        };
        if !matches!(caps.vmaf.as_str(), "None" | "Cpu" | "Cuda") {
            return Reply::error(400, "worker.vmaf.invalid", "Unknown VMAF capability.");
        }
        let name: String = body
            .name
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect();
        let name = match name.trim() {
            "" => "Unnamed worker".to_string(),
            n => n.to_string(),
        };
        let credential = new_credential();
        let highest = g.saved.workers.iter().map(|w| w.id).max().unwrap_or(0);
        let id = highest.max(g.saved.next_id) + 1;
        g.saved.next_id = id;
        g.saved.workers.push(WorkerRecord {
            id,
            name: name.clone(),
            fingerprint: Some(fingerprint(&credential)),
            protocol,
            caps: tidy(caps),
            paired_at: now,
            last_seen: now,
            ..Default::default()
        });
        g.just_paired = Some(name);
        drop(g);
        self.save();
        self.out.ctx.request_repaint();
        Reply::ok(&PairReply {
            worker_id: id,
            credential,
            protocol_version: protocol,
        })
    }

    fn heartbeat(&self, worker_id: u32, beat: Heartbeat) -> Reply {
        let mut g = self.lock();
        let Some(w) = g.worker(worker_id) else {
            return Reply::unknown_worker();
        };
        let caps = beat.capabilities;
        let (min, max) = if caps.protocol_maximum == 0 {
            (1, 1)
        } else {
            (caps.protocol_minimum, caps.protocol_maximum)
        };
        match negotiate(min, max) {
            Ok(v) => w.protocol = v,
            Err(why) => {
                w.problem(&why);
                return Reply::error(409, "worker.protocol.incompatible", &why);
            }
        }
        // The operating system is only told at pairing.
        let (os, arch) = (
            w.caps.operating_system.clone(),
            w.caps.architecture.clone(),
        );
        w.caps = tidy(caps);
        w.caps.operating_system = os;
        w.caps.architecture = arch;
        w.cpu = beat.cpu_busy_fraction.map(|v| v.clamp(0.0, 1.0));
        w.gpu = beat.gpu_busy_fraction.map(|v| v.clamp(0.0, 1.0));
        let reply = HeartbeatReply {
            worker_id,
            protocol_version: w.protocol,
            server_time_utc: iso_utc(now_ms()),
            heartbeat_interval_seconds: HEARTBEAT_SECS,
            draining: w.draining,
        };
        drop(g);
        self.out.ctx.request_repaint();
        Reply::ok(&reply)
    }

    fn claim(self: &Arc<Self>, worker_id: u32) -> Reply {
        let (worker, offers, handbacks) = {
            let mut g = self.lock();
            let held = g.held(worker_id);
            let Some(w) = g.worker(worker_id) else {
                return Reply::unknown_worker();
            };
            if w.draining || held >= w.slots() {
                return Reply::status(204);
            }
            (w.clone(), g.offers.clone(), g.saved.handbacks.clone())
        };
        let mut last_reason = String::new();
        for offer in offers {
            let mut spec = offer.spec;
            let job_id = spec.job.id;
            if !may_offer(&handbacks, job_id, worker_id, now_ms()) {
                continue;
            }
            let need = scratch_needed(spec.job.source_size);
            if worker.caps.free_scratch_bytes < need as i64 {
                last_reason = format!(
                    "Not enough free space on that machine for {} (it needs {})",
                    file_stem(&spec.job.path),
                    fmt_size(need)
                );
                continue;
            }
            let Some((encoder, arguments)) = worker.choose(&spec) else {
                last_reason = format!(
                    "That machine has no encoder for {}",
                    spec.job.profile.label()
                );
                continue;
            };
            // Look at the disk without holding the lock: a sleeping network drive may take a while.
            let stamp = jobs::stamp(&spec.job.path);
            if stamp.map(|s| s.0) != Some(spec.job.source_size)
                || jobs::destination_taken(&spec.job, &spec.probe).is_some()
            {
                continue;
            }
            spec.stamp = stamp;
            spec.encoder = encoder.clone();

            let limit = spec.settings.verify_require_size_reduction;
            let lease = Lease {
                id: new_lease_id(),
                worker_id,
                expires: now_ms() + LEASE_MS,
                stage: None,
                encoded: 0.0,
                max_bytes: limit.then(|| spec.job.source_size.saturating_sub(1)),
                source_sha: None,
                spec,
                encoding_since: None,
                io: Arc::default(),
            };
            {
                let mut g = self.lock();
                let still_waiting = g.offers.iter().any(|o| o.spec.job.id == job_id);
                if !still_waiting || g.busy.contains(&job_id) || g.held(worker_id) >= worker.slots() {
                    continue;
                }
                g.offers.retain(|o| o.spec.job.id != job_id);
                g.busy.insert(job_id);
                g.saved.leases.push(lease.clone());
                if let Some(w) = g.worker(worker_id) {
                    w.last_problem.clear();
                }
            }
            self.save();
            self.out.send(Update::Taken {
                job_id,
                worker: worker.name.clone(),
                encoder: encoder.clone(),
            });
            // Start reading the film for its checksum now, so the download need not wait as long.
            let (me, id) = (self.clone(), lease.id.clone());
            std::thread::spawn(move || me.source_sha(&id));
            return Reply::ok(&assignment(&lease, encoder, arguments));
        }
        if !last_reason.is_empty() {
            if let Some(w) = self.lock().worker(worker_id) {
                if w.last_problem != last_reason {
                    w.problem(last_reason);
                }
            }
        }
        Reply::status(204)
    }

    fn lease(&self, worker_id: u32, id: &str) -> Result<Lease, Reply> {
        let g = self.lock();
        let not_mine = || {
            let text = "That job belongs to another worker.";
            Err(Reply::error(403, "worker.lease.notHolder", text))
        };
        if let Some(l) = g.saved.leases.iter().find(|l| l.id == id) {
            if l.worker_id != worker_id {
                return not_mine();
            }
            if l.expires <= now_ms() {
                let text = "The time for that job has run out.";
                return Err(Reply::error(409, "worker.lease.expired", text));
            }
            return Ok(l.clone());
        }
        match g.ended.iter().find(|(e, _)| e == id) {
            Some((_, w)) if *w != worker_id => not_mine(),
            Some(_) => Err(Reply::not_held()),
            None => Err(Reply::error(
                404,
                "worker.lease.notFound",
                "There is no such job.",
            )),
        }
    }

    fn source_sha(&self, lease_id: &str) -> Option<String> {
        let find = || {
            let g = self.lock();
            g.saved.leases.iter().find(|l| l.id == lease_id).cloned()
        };
        let lease = find()?;
        let _one = lease.io.lock();
        // Somebody may have finished it while we waited for our turn.
        if let Some(done) = find()?.source_sha {
            return Some(done);
        }
        let sha = sha256_file(Path::new(&lease.spec.job.path), || {
            !proc::SHUTDOWN.load(Ordering::Relaxed) && find().is_some()
        })
        .ok()?;
        let mut g = self.lock();
        if let Some(l) = g.saved.leases.iter_mut().find(|l| l.id == lease_id) {
            l.source_sha = Some(sha.clone());
        }
        g.changed = true;
        Some(sha)
    }

    fn renew(&self, lease: &Lease, r: Renewal) -> Reply {
        let stage = match r.stage.as_str() {
            "FetchingSource" => Stage::FetchingSource,
            "Encoding" => Stage::Encoding,
            "Measuring" => Stage::Measuring,
            "Delivering" => Stage::Delivering,
            _ => return Reply::error(400, "worker.stage.unknown", "Unknown stage."),
        };
        let now = now_ms();
        let expires = now + LEASE_MS;
        let mut g = self.lock();
        let mut name = String::new();
        if let Some(w) = g.worker(lease.worker_id) {
            w.cpu = r.cpu_busy_fraction.map(|v| v.clamp(0.0, 1.0)).or(w.cpu);
            w.gpu = r.gpu_busy_fraction.map(|v| v.clamp(0.0, 1.0)).or(w.gpu);
            name = w.name.clone();
        }
        g.changed = true;
        let Some(l) = g.saved.leases.iter_mut().find(|l| l.id == lease.id) else {
            return Reply::not_held();
        };
        l.expires = expires;
        l.stage = Some(stage);
        if let Some(s) = r.encoded_seconds.filter(|s| s.is_finite() && *s >= 0.0) {
            l.encoded = s;
        }
        let mut speed = 0.0;
        if stage == Stage::Encoding {
            let (since, from) = *l.encoding_since.get_or_insert((now, l.encoded));
            if now - since > 3000 {
                speed = (l.encoded - from) / ((now - since) as f64 / 1000.0);
            }
        }
        let (job_id, progress, duration) = (l.job_id(), l.progress(), l.spec.probe.duration_s);
        drop(g);
        self.out.send(Update::Phase {
            job_id,
            state: JobState::Running,
            message: format!("{} · {name}", stage.label()),
        });
        self.out.send(Update::Progress {
            job_id,
            progress: progress as f32,
            speed: if speed > 0.0 {
                format!("{speed:.1}x")
            } else {
                String::new()
            },
            fps: String::new(),
            eta: jobs::time_left(progress, duration, speed),
        });
        Reply::ok(&json!({ "leaseId": lease.id, "expiresUtc": iso_utc(expires) }))
    }

    /// Append one piece of a result. The offset must match what is already here, so a retry
    /// after a dropped connection can never leave a gap or a repeat.
    fn receive(&self, lease: &Lease, offset: u64, length: u64, body: &mut dyn Read) -> Reply {
        let _io = lease.io.lock();
        if let Err(e) = self.lease(lease.worker_id, &lease.id) {
            return e;
        }
        let path = lease.part();
        let have = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if offset != have {
            let text = "That piece does not follow on.";
            return Reply::json(
                409,
                &json!({ "code": "worker.result.offsetMismatch", "error": text, "bytes": have }),
            );
        }
        if lease.max_bytes.is_some_and(|m| have.saturating_add(length) > m) {
            let text = "The result is larger than the original.";
            return Reply::error(413, "worker.result.tooLarge", text);
        }
        let written = (|| -> std::io::Result<u64> {
            let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
            let copied = std::io::copy(&mut body.take(length), &mut file);
            if !matches!(copied, Ok(n) if n == length) {
                file.set_len(have)?;
                return Err(copied.err().unwrap_or_else(|| std::io::Error::other("the connection broke off")));
            }
            file.flush()?;
            Ok(have + length)
        })();
        match written {
            Ok(bytes) => Reply::ok(&json!({ "bytes": bytes })),
            Err(e) => Reply::error(
                500,
                "worker.result.notWritten",
                &format!("The piece could not be saved: {e}"),
            ),
        }
    }

    fn complete(self: &Arc<Self>, lease: &Lease, source: &str, candidate: &str) -> Reply {
        let refuse = |code: &str, text: &str| Reply::error(409, &format!("worker.result.{code}"), text);
        if source.is_empty() || candidate.is_empty() {
            return Reply::error(400, "worker.result.evidenceMissing", "Both checksums are needed.");
        }
        let expected = self.source_sha(&lease.id);
        if !expected.is_some_and(|e| e.eq_ignore_ascii_case(source)) {
            return refuse("sourceMismatch", "The result was made from a different original.");
        }
        let _io = lease.io.lock();
        let actual = sha256_file(&lease.part(), || !proc::SHUTDOWN.load(Ordering::Relaxed));
        let Ok(actual) = actual else {
            return refuse("hashMismatch", "No complete result was received.");
        };
        if !actual.eq_ignore_ascii_case(candidate) {
            // Damaged on the way. Start the upload again rather than keep adding to it.
            let _ = std::fs::remove_file(lease.part());
            return refuse("hashMismatch", "The result was damaged on the way.");
        }
        let bytes = std::fs::metadata(lease.part()).map(|m| m.len()).unwrap_or(0);

        let flag = Arc::new(AtomicBool::new(false));
        let job_id = lease.job_id();
        {
            let mut g = self.lock();
            let Some(at) = g.saved.leases.iter().position(|l| l.id == lease.id) else {
                return refuse("jobNotLeased", "That job is no longer yours.");
            };
            let done = g.saved.leases.remove(at);
            g.remember_end(&done);
            g.finishing.insert(job_id, flag.clone());
            if let Some(w) = g.worker(lease.worker_id) {
                w.delivered += 1;
            }
        }
        self.save();
        self.out.send(Update::Phase {
            job_id,
            state: JobState::Verifying,
            message: "The result is back and waits to be checked".into(),
        });
        let (me, lease) = (self.clone(), lease.clone());
        std::thread::spawn(move || {
            {
                let _turn = me.one_check.lock();
                let path = jobs::work_file(&lease.spec.job, &lease.spec.probe);
                match jobs::move_file(&lease.part(), &path) {
                    Ok(()) => {
                        add_apple_tag(&lease.spec, &path);
                        jobs::finish(&lease.spec, &path, &flag, &me.out);
                    }
                    Err(e) => {
                        let why = format!("The worker's result could not be read back: {e}");
                        me.out.ended(&lease.spec, JobState::Failed, 0, why, vec![]);
                    }
                }
            }
            // The job stays in `busy`: it is over, and must not be offered from a stale list.
            me.lock().finishing.remove(&job_id);
        });
        Reply::json(
            202,
            &json!({ "jobId": job_id, "bytes": bytes, "candidateSha256": actual }),
        )
    }

    fn wrong_size(&self, lease: &Lease, observed: u64, too_big: bool) -> Reply {
        if self.end(&lease.id).is_some() {
            let size = fmt_size(observed);
            let why = if too_big {
                format!("The encode grew to {size}, larger than the original, so it was stopped and the original was left in place")
            } else {
                format!("The encode came out at only {size}, too small to trust. The original was left in place")
            };
            self.out
                .ended(&lease.spec, JobState::Failed, observed, why, vec![]);
        }
        Reply::status(204)
    }
}

/// What a worker is told about its job: never a path, only the film's own name.
fn assignment(lease: &Lease, encoder: String, arguments: Vec<String>) -> Assignment {
    let spec = &lease.spec;
    let p = &spec.probe;
    let audio = rules::spec(spec.job.profile).audio_codec;
    Assignment {
        lease_id: lease.id.clone(),
        job_id: lease.job_id(),
        title: lease.title(),
        source_bytes: spec.job.source_size,
        video_encoder: Some(encoder),
        audio_encoder: (p.audio_streams > 0 && !audio.is_empty()).then(|| audio.to_string()),
        vmaf: "None".into(),
        expires_utc: iso_utc(lease.expires),
        renew_within_seconds: HEARTBEAT_SECS,
        arguments,
        output_extension: rules::output_extension(spec.job.kind, spec.job.profile, p).into(),
        quality: Quality {
            sampling: "None".into(),
            frame_subsample: 1,
            ..Default::default()
        },
        max_candidate_bytes: lease.max_bytes,
        source_media: Some(SourceMedia {
            video_codec: Some(p.video_codec.clone()),
            width: Some(p.width),
            height: Some(p.height),
            duration_seconds: Some(p.duration_s),
            container: Some(p.container.clone()),
            audio_codecs: Some(p.audio_codecs.clone()),
            pixel_format: Some(p.pix_fmt.clone()),
        }),
        kind: json!(1),
        ..Default::default()
    }
}

/// Apple players want HEVC in MP4 labelled `hvc1`. Workers refuse that option, so it is added
/// here by copying the streams, which changes no picture and takes a moment.
fn add_apple_tag(spec: &JobSpec, path: &Path) {
    let is_mp4 = path.extension().is_some_and(|e| e == "mp4");
    if !is_mp4 || rules::spec(spec.job.profile).codec != "hevc" {
        return;
    }
    let tagged = path.with_extension("tagged.mp4");
    let input = path.to_string_lossy().to_string();
    let output = tagged.to_string_lossy().to_string();
    let args: Vec<String> = [
        "-y", "-nostdin", "-v", "error", "-i", &input, "-map", "0", "-c", "copy", "-tag:v:0", "hvc1",
        "-movflags", "+faststart", &output,
    ]
    .map(String::from)
    .to_vec();
    let copied = proc::capture(&spec.settings.ffmpeg_path, &args, None, &AtomicBool::new(false), None).ok;
    if !(copied && std::fs::rename(&tagged, path).is_ok()) {
        let _ = std::fs::remove_file(&tagged);
    }
}

fn tidy(mut caps: Capabilities) -> Capabilities {
    for list in [
        &mut caps.video_encoders,
        &mut caps.audio_encoders,
        &mut caps.hardware_decoders,
        &mut caps.extra_options,
    ] {
        list.truncate(64);
        for s in list.iter_mut() {
            *s = s.chars().filter(char::is_ascii_graphic).take(64).collect();
        }
    }
    let short = |t: &str| -> String { t.chars().filter(|c| !c.is_control()).take(40).collect() };
    caps.operating_system = short(&caps.operating_system);
    caps.architecture = short(&caps.architecture);
    caps.sidecar_version = caps.sidecar_version.map(|v| short(&v));
    caps
}

/// Write a file all at once or not at all. On Linux and macOS only this user can read it.
pub fn write_private(path: &Path, text: &str) {
    let tmp = path.with_extension("json.tmp");
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let wrote = options
        .open(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()));
    if wrote.is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

// ── the web service ───────────────────────────────────────────────────────────

#[derive(Debug)]
struct Reply {
    status: u16,
    body: Vec<u8>,
}

impl Reply {
    fn status(status: u16) -> Self {
        Self {
            status,
            body: vec![],
        }
    }
    fn json(status: u16, value: &impl Serialize) -> Self {
        Self {
            status,
            body: serde_json::to_vec(value).unwrap_or_default(),
        }
    }
    fn ok(value: &impl Serialize) -> Self {
        Self::json(200, value)
    }
    fn error(status: u16, code: &str, text: &str) -> Self {
        Self::json(status, &json!({ "code": code, "error": text, "args": {}, "details": null }))
    }
    fn unknown_worker() -> Self {
        let text = "This worker is not paired with this computer.";
        Self::error(401, "worker.credential.invalid", text)
    }
    fn not_held() -> Self {
        Self::error(409, "worker.lease.notHeld", "That job is no longer yours.")
    }
    fn nothing_here() -> Self {
        Self::error(404, "notFound", "Only workers talk to this address.")
    }
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).unwrap_or_else(|_| {
        Header::from_bytes(&b"X-Skipped"[..], &b"1"[..]).expect("a fixed header is valid")
    })
}

fn read_header(request: &Request, name: &str) -> String {
    request
        .headers()
        .iter()
        .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name))
        .map(|h| h.value.as_str().trim().to_string())
        .unwrap_or_default()
}

fn send(request: Request, reply: Reply) {
    let response = Response::from_data(reply.body)
        .with_status_code(StatusCode(reply.status))
        .with_header(header("Content-Type", "application/json; charset=utf-8"))
        .with_header(header("Cache-Control", "no-store"));
    let _ = request.respond(response);
}

fn serve(server: &Arc<Server>, shared: &Arc<Shared>) {
    // `unblock` makes recv return an error once, which is how the door closes.
    while let Ok(request) = server.recv() {
        if shared.requests.fetch_add(1, Ordering::SeqCst) >= MAX_REQUESTS {
            shared.requests.fetch_sub(1, Ordering::SeqCst);
            send(request, Reply::error(503, "busy", "Too many requests at once."));
            continue;
        }
        let shared = shared.clone();
        std::thread::spawn(move || {
            struct Slot<'a>(&'a AtomicUsize);
            impl Drop for Slot<'_> {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::SeqCst);
                }
            }
            let _slot = Slot(&shared.requests);
            answer(&shared, request);
        });
    }
}

fn read_json<T: serde::de::DeserializeOwned>(request: &mut Request) -> Result<T, Reply> {
    let mut body = Vec::new();
    let _ = request.as_reader().take(MAX_JSON).read_to_end(&mut body);
    serde_json::from_slice(&body)
        .map_err(|_| Reply::error(400, "request.invalid", "The request could not be read."))
}

fn answer(shared: &Arc<Shared>, mut request: Request) {
    let url = request.url().split('?').next().unwrap_or("").to_string();
    let method = request.method().clone();
    let Some(route) = url.strip_prefix("/api/workers/") else {
        return send(request, Reply::nothing_here());
    };

    if method == Method::Post && route == "pair" {
        let reply = match read_json::<PairRequest>(&mut request) {
            Ok(body) => shared.pair(body),
            Err(e) => e,
        };
        return send(request, reply);
    }

    // Everything below needs a credential, checked before any of the body is read.
    let auth = read_header(&request, "Authorization");
    let secret = match auth.split_once(' ') {
        Some((scheme, s)) if scheme.eq_ignore_ascii_case("bearer") => s.trim(),
        _ => "",
    };
    let Some(worker_id) = shared.recognise(secret) else {
        return send(request, Reply::unknown_worker());
    };

    let parts: Vec<&str> = route.split('/').collect();
    let reply = match (&method, parts.as_slice()) {
        (Method::Post, ["heartbeat"]) => match read_json(&mut request) {
            Ok(beat) => shared.heartbeat(worker_id, beat),
            Err(e) => e,
        },
        (Method::Post, ["claim"]) => shared.claim(worker_id),
        (_, ["leases", id, action @ ..]) => {
            let lease = match shared.lease(worker_id, id) {
                Ok(l) => l,
                Err(e) => return send(request, e),
            };
            if method == Method::Get && action == ["source"] {
                return send_source(shared, request, &lease);
            }
            on_lease(shared, &mut request, &method, &lease, action)
        }
        _ => Reply::nothing_here(),
    };
    send(request, reply);
}

impl Shared {
    fn recognise(&self, secret: &str) -> Option<u32> {
        if secret.is_empty() {
            return None;
        }
        let print = fingerprint(secret);
        let mut g = self.lock();
        let w = g
            .saved
            .workers
            .iter_mut()
            .find(|w| w.fingerprint.as_deref().is_some_and(|f| same_secret(f, &print)))?;
        // Being heard from at all counts as being alive, timed by this computer's clock.
        w.last_seen = now_ms();
        Some(w.id)
    }
}

fn on_lease(
    shared: &Arc<Shared>,
    request: &mut Request,
    method: &Method,
    lease: &Lease,
    action: &[&str],
) -> Reply {
    let source = read_header(request, H_SOURCE_SHA);
    let candidate = read_header(request, H_CANDIDATE_SHA);
    match (method, action) {
        (Method::Post, ["renew"]) => match read_json(request) {
            Ok(r) => shared.renew(lease, r),
            Err(e) => e,
        },
        (Method::Get, ["result", "offset"]) => {
            let have = std::fs::metadata(lease.part()).map(|m| m.len()).unwrap_or(0);
            Reply::ok(&json!({ "bytes": have }))
        }
        (Method::Patch, ["result"]) => {
            let offset = read_header(request, H_OFFSET).parse::<u64>();
            match (offset, request.body_length()) {
                (Ok(offset), Some(length)) if length as u64 <= MAX_UPLOAD_CHUNK => {
                    shared.receive(lease, offset, length as u64, request.as_reader())
                }
                _ => {
                    let text = "That piece cannot be used.";
                    Reply::error(400, "worker.result.invalidPiece", text)
                }
            }
        }
        (Method::Post, ["result", "complete"]) => shared.complete(lease, &source, &candidate),
        // The same delivery in one go, for a worker that does not send pieces.
        (Method::Post, ["result"]) => {
            let Some(length) = request.body_length() else {
                let text = "The size of the result is needed.";
                return Reply::error(411, "worker.result.lengthMissing", text);
            };
            let _ = std::fs::remove_file(lease.part());
            let got = shared.receive(lease, 0, length as u64, request.as_reader());
            if got.status == 200 {
                shared.complete(lease, &source, &candidate)
            } else {
                got
            }
        }
        (Method::Post, ["release"]) => {
            // The body is optional, and an older worker sends none.
            let failure: String = read_json::<serde_json::Value>(request)
                .ok()
                .and_then(|v| v["failure"].as_str().map(String::from))
                .unwrap_or_default()
                .chars()
                .take(MAX_FAILURE_CHARS)
                .collect();
            shared.give_up(&lease.id, GaveUp::Refused(failure));
            Reply::status(204)
        }
        (Method::Post, ["capacity-unavailable"]) => {
            shared.give_up(&lease.id, GaveUp::NoRoom);
            Reply::status(204)
        }
        (Method::Post, ["interrupted"]) => {
            shared.give_up(&lease.id, GaveUp::Interrupted);
            Reply::status(204)
        }
        (Method::Post, [size @ ("size-budget-exceeded" | "size-budget-undershot")]) => {
            let too_big = *size == "size-budget-exceeded";
            match read_json::<serde_json::Value>(request) {
                Ok(v) => shared.wrong_size(lease, v["observedBytes"].as_u64().unwrap_or(0), too_big),
                Err(e) => e,
            }
        }
        // This app never asks a worker to judge anything; it does its own checking.
        (Method::Post, ["quality" | "quality-probe" | "perceptual-probe" | "verification"]) => {
            let text = "No measurement was asked for.";
            Reply::error(409, "worker.evidence.notRequested", text)
        }
        _ => Reply::nothing_here(),
    }
}

/// `bytes=N-` or `bytes=N-M`. Anything else means the whole file.
fn parse_range(text: &str, size: u64) -> Option<Result<(u64, u64), ()>> {
    let (from, to) = text.strip_prefix("bytes=")?.split_once('-')?;
    let from: u64 = from.trim().parse().ok()?;
    let last = size.saturating_sub(1);
    let to: u64 = match to.trim() {
        "" => last,
        t => t.parse::<u64>().ok()?.min(last),
    };
    Some(if from >= size || from > to {
        Err(())
    } else {
        Ok((from, to))
    })
}

fn send_source(shared: &Arc<Shared>, request: Request, lease: &Lease) {
    let unavailable = || {
        let text = "The original could not be read.";
        Reply::error(409, "worker.source.unavailable", text)
    };
    let Some(sha) = shared.source_sha(&lease.id) else {
        return send(request, unavailable());
    };
    let opened = std::fs::File::open(&lease.spec.job.path)
        .and_then(|f| f.metadata().map(|m| (f, m.len())));
    let Ok((mut file, size)) = opened else {
        return send(request, unavailable());
    };
    let mut headers = vec![
        header("Content-Type", "application/octet-stream"),
        header("Accept-Ranges", "bytes"),
        header(H_SOURCE_SHA, &sha),
        header(H_JOB, &lease.job_id().to_string()),
    ];
    let (status, from, length) = match parse_range(&read_header(&request, "Range"), size) {
        None => (200, 0, size),
        Some(Ok((from, to))) => {
            let range = format!("bytes {from}-{to}/{size}");
            headers.push(header("Content-Range", &range));
            (206, from, to - from + 1)
        }
        Some(Err(())) => {
            headers.push(header("Content-Range", &format!("bytes */{size}")));
            (416, 0, 0)
        }
    };
    if file.seek(SeekFrom::Start(from)).is_err() {
        return send(request, unavailable());
    }
    let response = Response::new(
        StatusCode(status),
        headers,
        file.take(length),
        Some(length as usize),
        None,
    )
    .with_chunked_threshold(usize::MAX);
    let _ = request.respond(response);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_resume_a_download_where_it_stopped() {
        assert_eq!(parse_range("", 100), None);
        assert_eq!(parse_range("bytes=40-", 100), Some(Ok((40, 99))));
        assert_eq!(parse_range("bytes=0-9", 100), Some(Ok((0, 9))));
        assert_eq!(parse_range("bytes=0-900", 100), Some(Ok((0, 99))));
        assert_eq!(parse_range("bytes=100-", 100), Some(Err(())));
        assert_eq!(parse_range("bytes=-5", 100), None);
    }

    #[test]
    fn a_lease_outlives_the_offline_limit() {
        assert_eq!(LEASE_MS, 300_000);
        let w = WorkerRecord {
            fingerprint: Some("x".into()),
            last_seen: 1000,
            ..Default::default()
        };
        assert!(w.online(1000 + OFFLINE_AFTER_MS - 1));
        assert!(!w.online(1000 + OFFLINE_AFTER_MS));
    }
}
