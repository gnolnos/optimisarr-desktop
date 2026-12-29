//! Who encodes what, and when. Called on every frame; everything slow happens on other threads.

use super::*;
use crate::workers::helper;
use crate::workers::host::Offer;
use crate::workers::protocol::PREFER_WORKER_HOLD_MS;

/// How much of the queue is looked at in one go. The rest moves up as jobs finish.
const LOOK_AHEAD: usize = 200;

pub(super) fn engine_of(s: &Settings) -> helper::Engine {
    helper::Engine {
        ffmpeg: s.ffmpeg_path.clone(),
        ffprobe: s.ffprobe_path.clone(),
        keep_free: s.min_free_gb * 1024 * 1024 * 1024,
    }
}

/// Put the queue right after the app was closed, or stopped, in the middle of something.
pub(super) fn recover(state: &mut AppState, host: &Host) {
    let view = host.view();
    for lease in &view.leases {
        let name = view.workers.iter().find(|w| w.id == lease.worker_id);
        match state.jobs.iter_mut().find(|j| j.id == lease.job_id()) {
            Some(job) if !job.state.is_finished() => {
                job.state = JobState::Running;
                job.worker = name.map(|w| w.name.clone()).unwrap_or_default();
            }
            _ => {
                host.cancel(lease.job_id());
            }
        }
    }
    for i in 0..state.jobs.len() {
        let job = &mut state.jobs[i];
        if !job.state.is_active() || host.holds(job.id) {
            continue;
        }
        to_queue(job, "Waiting again — the app closed before this finished".into());
        // The app may have stopped after moving the original aside and before noting it down.
        let stored = quarantine_dir().join(jobs::quarantine_name(job));
        let noted = state.quarantine.iter().any(|q| PathBuf::from(&q.stored) == stored);
        if !std::path::Path::new(&job.path).exists() && stored.exists() && !noted {
            state.quarantine.push(QuarantineEntry {
                job_id: job.id,
                original: job.path.clone(),
                stored: stored.to_string_lossy().to_string(),
                size: job.source_size,
                at: now_secs(),
                rel: job.rel.clone(),
                replaced_by: String::new(),
            });
            job.state = JobState::Failed;
            job.message = "The app stopped while replacing this file. The original is safe in Quarantine; put it back from there".into();
        }
    }
}

pub(super) fn to_queue(job: &mut Job, message: String) {
    job.state = JobState::Queued;
    job.worker.clear();
    job.progress = 0.0;
    job.speed.clear();
    job.fps.clear();
    job.eta.clear();
    job.started = None;
    job.message = message;
}

impl App {
    pub(super) fn tick(&mut self, ctx: &egui::Context) {
        if !self.live {
            return;
        }
        let s = &self.state.settings;
        self.host.sync_door(s.remote_workers, s.worker_port);
        self.helper.set_engine(engine_of(s));
        if let Some(name) = self.host.just_paired() {
            self.toast(format!("{name} is paired and can take work"));
        }
        // Countdowns, timed scans and waiting jobs need a look even when nothing moves.
        ctx.request_repaint_after(Duration::from_secs(1));
        if self.last_tick.elapsed() < Duration::from_millis(300) {
            return;
        }
        self.last_tick = Instant::now();
        self.tick_scans();
        self.tick_queue();
    }

    /// Look at FFmpeg again, and try the graphics encoders in the background.
    pub(super) fn check_engine(&mut self, settings: &Settings, ctx: &egui::Context) {
        self.caps = scan::detect_engine(settings);
        self.proof_rx = None;
        if !self.caps.ffmpeg {
            return;
        }
        let (tx, rx) = channel();
        let (ffmpeg, ctx) = (settings.ffmpeg_path.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(helper::prove(&ffmpeg).video_encoders);
            ctx.request_repaint();
        });
        self.proof_rx = Some(rx);
    }

    pub(super) fn drain_proof(&mut self) {
        let Some(rx) = &self.proof_rx else { return };
        match rx.try_recv() {
            Ok(proved) => {
                for e in proved {
                    if !self.caps.has(&e) {
                        self.caps.encoders.push(e);
                    }
                }
                self.proof_rx = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(_) => self.proof_rx = None,
        }
    }

    /// Scan when the app starts, and again every few hours.
    fn tick_scans(&mut self) {
        let every = Duration::from_secs(self.state.settings.scan_interval_hours.max(1) as u64 * 3600);
        if self.last_auto_scan.is_some_and(|t| t.elapsed() < every) {
            return;
        }
        self.last_auto_scan = Some(Instant::now());
        if !self.caps.ffprobe {
            return;
        }
        let due: Vec<u64> = self.state.libraries.iter().filter(|l| l.enabled).map(|l| l.id).collect();
        for id in due {
            self.start_scan(id, true);
        }
    }

    fn tick_queue(&mut self) {
        if !self.schedule_open() {
            self.host.set_offers(vec![]);
            return;
        }
        let settings = self.state.settings.clone();
        let waiting: Vec<Job> = self
            .state
            .jobs
            .iter()
            .filter(|j| j.state == JobState::Queued)
            .take(LOOK_AHEAD)
            .cloned()
            .collect();

        let mut offers = Vec::new();
        if settings.remote_workers {
            for job in &waiting {
                let placement = self.placement_of(job);
                if let (Some(placement), Some(probe)) = (placement, &job.probe) {
                    if rules::can_travel(job.kind, job.profile) {
                        let spec = self.spec(job, probe, &settings, String::new());
                        offers.push(Offer { spec, placement });
                    }
                }
            }
        }
        self.host.set_offers(offers);

        for job in waiting {
            self.consider_here(job, &settings);
        }
    }

    fn placement_of(&self, job: &Job) -> Option<Placement> {
        let library = self.state.libraries.iter().find(|l| l.id == job.library_id)?;
        Some(library.placement)
    }

    fn spec(&self, job: &Job, probe: &Probe, settings: &Settings, encoder: String) -> jobs::JobSpec {
        jobs::JobSpec {
            job: job.clone(),
            probe: probe.clone(),
            settings: settings.clone(),
            encoder,
            stamp: None,
        }
    }

    /// Start a waiting job on this computer, if it is this computer's turn.
    fn consider_here(&mut self, job: Job, settings: &Settings) {
        let Some(placement) = self.placement_of(&job) else {
            return self.fail(job.id, "Its library was removed");
        };
        let Some(probe) = job.probe.clone() else {
            return self.fail(job.id, "The file was not inspected — scan the library again");
        };
        let shared = settings.remote_workers
            && placement != Placement::LocalOnly
            && rules::can_travel(job.kind, job.profile);
        if shared && placement == Placement::WorkerOnly {
            return self.wait(job.id, "Waiting for a worker");
        }
        if job.kind == MediaKind::Video && self.proof_rx.is_some() && settings.encoder_mode != EncoderMode::Software {
            return self.wait(job.id, "Waiting while the graphics card is tried out");
        }
        let encoder = if job.kind == MediaKind::Video {
            self.caps.encoder_for(job.profile, settings.encoder_mode)
        } else {
            Some(rules::encoder_label(job.kind, job.profile))
        };
        let Some(encoder) = encoder else {
            if shared && self.host.knows(job.profile, settings.encoder_mode) {
                return self.wait(job.id, "Waiting for a worker — this computer has no encoder for it");
            }
            let missing = rules::spec(job.profile).encoder_name;
            return self.fail(job.id, &format!("{missing} is not available in this FFmpeg build"));
        };
        if self.running.len() >= settings.max_concurrent.max(1) as usize {
            return self.wait(job.id, "Waiting for a free slot");
        }
        let spec = self.spec(&job, &probe, settings, encoder.clone());
        if shared
            && placement == Placement::PreferWorker
            && now_ms() - job.queued_at < PREFER_WORKER_HOLD_MS
            && self.host.could_take(&spec)
        {
            return self.wait(job.id, "Waiting a few minutes for a worker to take it");
        }
        // A worker may have asked for it a moment ago; the host decides who was first.
        if !self.host.take_for_this_computer(job.id) {
            return;
        }
        if let Some(j) = self.state.jobs.iter_mut().find(|j| j.id == job.id) {
            j.engine = encoder;
            j.worker.clear();
            j.state = JobState::Running;
            j.started = Some(now_secs());
            j.message = "Starting FFmpeg".into();
        }
        let flag = Arc::new(AtomicBool::new(false));
        self.running.push((job.id, flag.clone()));
        jobs::spawn(spec, self.out.clone(), flag);
        self.dirty = true;
    }

    fn fail(&mut self, id: u64, why: &str) {
        if let Some(j) = self.state.jobs.iter_mut().find(|j| j.id == id) {
            j.state = JobState::Failed;
            j.finished = Some(now_secs());
            j.message = why.into();
        }
        self.dirty = true;
    }

    /// Say what a job is waiting for, without wiping out what a worker said about it.
    fn wait(&mut self, id: u64, what: &str) {
        if let Some(j) = self.state.jobs.iter_mut().find(|j| j.id == id) {
            if j.message.starts_with("Waiting") && j.message != what {
                j.message = what.into();
            }
        }
    }
}
