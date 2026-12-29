//! The window: a floating sidebar, a header, and one page at a time.

mod dispatch;
mod workers_page;

use crate::demo;
use crate::jobs::{self, Outbox};
use crate::model::{self, *};
use crate::rules::{self, EngineCaps};
use crate::scan;
use crate::workers::{helper::Helper, host::Host};
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Layout, Margin, RichText, Sense, Stroke, Vec2,
};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

// ── palette ───────────────────────────────────────────────────────────────────

#[derive(Clone, Copy)]
struct Palette {
    ground: Color32,
    panel: Color32,
    raised: Color32,
    sunken: Color32,
    ink: Color32,
    ink2: Color32,
    ink3: Color32,
    ink4: Color32,
    ink5: Color32,
    divide: Color32,
    accent: Color32,
    accent_fill: Color32,
    accent_soft: Color32,
    ok: Color32,
    ok_soft: Color32,
    warn: Color32,
    warn_soft: Color32,
    bad: Color32,
    bad_soft: Color32,
    on_accent: Color32,
    dark: bool,
}

impl Palette {
    fn new(dark: bool) -> Self {
        if dark {
            Self {
                ground: Color32::from_rgb(0x16, 0x16, 0x18),
                panel: Color32::from_rgb(0x23, 0x23, 0x26),
                raised: Color32::from_rgb(0x2e, 0x2e, 0x32),
                sunken: Color32::from_rgb(0x1c, 0x1c, 0x1f),
                ink: Color32::from_rgb(0xf5, 0xf5, 0xf7),
                ink2: Color32::from_rgb(0xe4, 0xe4, 0xe8),
                ink3: Color32::from_rgb(0xc3, 0xc3, 0xca),
                ink4: Color32::from_rgb(0xb2, 0xb2, 0xba),
                ink5: Color32::from_rgb(0x80, 0x80, 0x88),
                divide: Color32::from_rgb(0x3a, 0x3a, 0x3f),
                accent: Color32::from_rgb(0x5f, 0xa8, 0xff),
                accent_fill: Color32::from_rgb(0x0a, 0x84, 0xff),
                accent_soft: Color32::from_rgb(0x1d, 0x2c, 0x40),
                ok: Color32::from_rgb(0x5f, 0xa8, 0xff),
                ok_soft: Color32::from_rgb(0x1b, 0x2a, 0x3d),
                warn: Color32::from_rgb(0xe0, 0xb0, 0x48),
                warn_soft: Color32::from_rgb(0x3a, 0x2f, 0x12),
                bad: Color32::from_rgb(0xff, 0x7a, 0xa8),
                bad_soft: Color32::from_rgb(0x3d, 0x1a, 0x29),
                on_accent: Color32::WHITE,
                dark: true,
            }
        } else {
            Self {
                ground: Color32::from_rgb(0xe7, 0xe9, 0xee),
                panel: Color32::from_rgb(0xff, 0xff, 0xff),
                raised: Color32::from_rgb(0xf1, 0xf2, 0xf5),
                sunken: Color32::from_rgb(0xec, 0xee, 0xf2),
                ink: Color32::from_rgb(0x1d, 0x1d, 0x1f),
                ink2: Color32::from_rgb(0x30, 0x30, 0x36),
                ink3: Color32::from_rgb(0x4c, 0x4c, 0x53),
                ink4: Color32::from_rgb(0x64, 0x64, 0x69),
                ink5: Color32::from_rgb(0x9a, 0x9a, 0xa3),
                divide: Color32::from_rgb(0xd9, 0xda, 0xdf),
                accent: Color32::from_rgb(0x00, 0x62, 0xcc),
                accent_fill: Color32::from_rgb(0x00, 0x66, 0xd6),
                accent_soft: Color32::from_rgb(0xe6, 0xef, 0xfa),
                ok: Color32::from_rgb(0x00, 0x62, 0xcc),
                ok_soft: Color32::from_rgb(0xe6, 0xef, 0xfa),
                warn: Color32::from_rgb(0x94, 0x6b, 0x00),
                warn_soft: Color32::from_rgb(0xfd, 0xf3, 0xd9),
                bad: Color32::from_rgb(0xd0, 0x21, 0x6e),
                bad_soft: Color32::from_rgb(0xfb, 0xe6, 0xee),
                on_accent: Color32::WHITE,
                dark: false,
            }
        }
    }
}

// ── pages and actions ─────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Dashboard,
    Libraries,
    Inventory,
    Queue,
    Workers,
    Quarantine,
    Schedule,
    Settings,
}

impl Page {
    fn label(self) -> &'static str {
        match self {
            Page::Dashboard => "Dashboard",
            Page::Libraries => "Libraries",
            Page::Inventory => "Inventory",
            Page::Queue => "Queue",
            Page::Workers => "Workers",
            Page::Quarantine => "Quarantine",
            Page::Schedule => "Schedule",
            Page::Settings => "Settings",
        }
    }
    fn subtitle(self) -> &'static str {
        match self {
            Page::Dashboard => "What the optimiser sees, and what it saved you.",
            Page::Libraries => "The folders you have handed over, and the rules for each.",
            Page::Inventory => "Every file found, with the reason it will or will not be touched.",
            Page::Queue => "Jobs waiting, encoding, and finished.",
            Page::Workers => "Share the encoding between computers.",
            Page::Quarantine => "Replaced originals, kept until you decide otherwise.",
            Page::Schedule => "When the queue is allowed to work.",
            Page::Settings => "Engine, queue, verification and scanning.",
        }
    }
    fn slug(self) -> &'static str {
        match self {
            Page::Dashboard => "dashboard",
            Page::Libraries => "libraries",
            Page::Inventory => "inventory",
            Page::Queue => "queue",
            Page::Workers => "workers",
            Page::Quarantine => "quarantine",
            Page::Schedule => "schedule",
            Page::Settings => "settings",
        }
    }

    fn all() -> [Page; 8] {
        [
            Page::Dashboard,
            Page::Libraries,
            Page::Inventory,
            Page::Queue,
            Page::Workers,
            Page::Quarantine,
            Page::Schedule,
            Page::Settings,
        ]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Eligible,
    Skipped,
    Optimised,
}

enum Action {
    Scan(u64),
    ScanAll,
    OptimiseLibrary(u64),
    QueueOne(String),
    QueueMany(Vec<String>),
    AskRevoke(u32),
    AskLeave,
    Forget(String),
    CancelJob(u64),
    ClearFinished,
    Restore(usize),
    AskClearQuarantine,
    ToggleDark,
    ToggleRehearsal,
    NewLibrary,
}

struct Draft {
    name: String,
    path: String,
    kind: MediaKind,
    profile: Profile,
    min_size_mb: f64,
    auto_optimise: bool,
}

impl Default for Draft {
    fn default() -> Self {
        Self {
            name: String::new(),
            path: String::new(),
            kind: MediaKind::Video,
            profile: Profile::ConservativeHevc,
            min_size_mb: rules::DEFAULT_MIN_SIZE_MB,
            auto_optimise: false,
        }
    }
}

enum Confirm {
    RemoveLibrary(u64),
    ClearQuarantine,
    Revoke(u32),
    Leave,
}

/// What is typed on the Workers page to help another computer.
struct JoinForm {
    server: String,
    code: String,
    concurrency: u32,
}

impl Default for JoinForm {
    fn default() -> Self {
        Self {
            server: String::new(),
            code: String::new(),
            concurrency: 1,
        }
    }
}

// ── app ───────────────────────────────────────────────────────────────────────

pub struct App {
    state: AppState,
    caps: EngineCaps,
    /// Open while the graphics encoders are being tried.
    proof_rx: Option<Receiver<Vec<String>>>,
    page: Page,
    filter: Filter,
    search: String,
    draft: Option<Draft>,
    confirm: Option<Confirm>,
    scan_rx: Vec<Receiver<scan::ScanOutcome>>,
    scanning: HashSet<u64>,
    /// False for a screenshot: nothing on disk or on the network is touched.
    live: bool,
    host: Host,
    helper: Helper,
    lan: Vec<std::net::Ipv4Addr>,
    join: JoinForm,
    last_tick: Instant,
    last_auto_scan: Option<Instant>,
    /// Scans the person asked for; the timed ones finish without a message.
    loud_scans: HashSet<u64>,
    out: Outbox,
    job_rx: Receiver<jobs::Update>,
    running: Vec<(u64, Arc<AtomicBool>)>,
    toast: Option<(String, Instant)>,
    dirty: bool,
    last_save: Instant,
    shot: Option<PathBuf>,
    shot_done: Arc<AtomicBool>,
    frame: u32,
    details_open: HashSet<u64>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, shot: Option<PathBuf>) -> Self {
        // A picture of the window only looks: it saves nothing, encodes nothing and opens no
        // port, so it is safe while the real app is running. A test can ask for the real thing.
        let live = shot.is_none() || std::env::var_os("OPTIMISARR_SHOT_LIVE").is_some();
        let mut state = model::load();
        let settings = state.settings.clone();

        if state.first_run {
            if demo::ensure_files(&settings) {
                let id = state.alloc_id();
                for lib in demo::demo_libraries(id) {
                    state.libraries.push(lib.clone());
                    let out = scan::scan_library(&lib, &settings, &[], 50);
                    scan::apply_scan(&mut state, out);
                }
            }
            state.first_run = false;
        }

        let (job_tx, job_rx) = channel();
        // OPTIMISARR_START_PAGE lets a check open any page directly; the app itself
        // always starts on the dashboard.
        let start = std::env::var("OPTIMISARR_START_PAGE")
            .ok()
            .and_then(|slug| Page::all().iter().copied().find(|p| p.slug() == slug))
            .unwrap_or(Page::Dashboard);
        let out = Outbox {
            tx: job_tx,
            ctx: cc.egui_ctx.clone(),
        };
        let host = Host::new(out.clone(), live, state.settings.remote_workers);
        if std::env::var("OPTIMISARR_SHOT_LIVE").is_ok_and(|v| v == "code") {
            host.issue_code();
        }
        if live {
            dispatch::recover(&mut state, &host);
        }
        let helper = Helper::new(cc.egui_ctx.clone(), dispatch::engine_of(&state.settings), live);
        let mut app = Self {
            live,
            host,
            helper,
            lan: crate::workers::lan_addresses(),
            join: JoinForm::default(),
            last_tick: Instant::now(),
            last_auto_scan: None,
            loud_scans: HashSet::new(),
            state,
            caps: EngineCaps::default(),
            proof_rx: None,
            page: start,
            filter: Filter::All,
            search: String::new(),
            draft: None,
            confirm: None,
            scan_rx: Vec::new(),
            scanning: HashSet::new(),
            out,
            job_rx,
            running: Vec::new(),
            toast: None,
            dirty: false,
            last_save: Instant::now(),
            shot,
            shot_done: Arc::new(AtomicBool::new(false)),
            frame: 0,
            details_open: HashSet::new(),
        };
        app.apply_theme(&cc.egui_ctx);
        app.check_engine(&settings, &cc.egui_ctx);
        if live {
            model::save(&app.state);
        }
        app
    }

    fn palette(&self) -> Palette {
        Palette::new(self.state.dark)
    }

    fn apply_theme(&self, ctx: &egui::Context) {
        let pal = self.palette();
        let mut style = (*ctx.style()).clone();
        let mut visuals = if pal.dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        visuals.override_text_color = Some(pal.ink);
        visuals.panel_fill = pal.ground;
        visuals.window_fill = pal.panel;
        visuals.faint_bg_color = if pal.dark { pal.raised } else { pal.raised };
        visuals.extreme_bg_color = pal.sunken;
        visuals.window_stroke = Stroke::new(1.0_f32, pal.divide);
        visuals.window_corner_radius = CornerRadius::same(14);
        visuals.selection.bg_fill = pal.accent_soft;
        visuals.selection.stroke = Stroke::new(1.5_f32, pal.accent);
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, pal.divide);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, pal.ink3);
        visuals.widgets.inactive.weak_bg_fill = pal.raised;
        // Tick boxes use this one; on a white card they need to be seen while empty.
        visuals.widgets.inactive.bg_fill = pal.divide;
        visuals.widgets.inactive.bg_stroke = Stroke::NONE;
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, pal.ink2);
        visuals.widgets.hovered.weak_bg_fill = pal.sunken;
        visuals.widgets.hovered.bg_fill = pal.sunken;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, pal.divide);
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, pal.ink);
        visuals.widgets.active.weak_bg_fill = pal.accent_soft;
        visuals.widgets.active.bg_fill = pal.accent_soft;
        visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, pal.accent);
        visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, pal.accent);
        visuals.widgets.open.weak_bg_fill = pal.accent_soft;
        style.visuals = visuals;
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.button_padding = Vec2::new(9.0, 5.0);
        style.spacing.menu_margin = Margin::same(8);
        style.text_styles.insert(
            egui::TextStyle::Body,
            FontId::proportional(13.5),
        );
        style.text_styles.insert(
            egui::TextStyle::Button,
            FontId::proportional(13.0),
        );
        style.text_styles.insert(
            egui::TextStyle::Small,
            FontId::proportional(11.5),
        );
        style.text_styles.insert(
            egui::TextStyle::Heading,
            FontId::proportional(20.0),
        );
        style.text_styles.insert(
            egui::TextStyle::Monospace,
            FontId::monospace(12.0),
        );
        ctx.set_style(style);
    }

    fn toast(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now()));
    }

    // ── channel plumbing ─────────────────────────────────────────────────────

    fn drain_scans(&mut self) {
        let mut finished = Vec::new();
        let mut keep = Vec::new();
        for rx in self.scan_rx.drain(..) {
            match rx.try_recv() {
                Ok(out) => finished.push(out),
                Err(std::sync::mpsc::TryRecvError::Empty) => keep.push(rx),
                Err(_) => {}
            }
        }
        self.scan_rx = keep;
        for out in finished {
            let lib_id = out.library_id;
            let found = out.items.len();
            scan::apply_scan(&mut self.state, out);
            self.scanning.remove(&lib_id);
            self.dirty = true;
            if self.loud_scans.remove(&lib_id) {
                self.toast(format!("Scan finished — {}", count(found, "file")));
            }
            self.auto_queue(lib_id);
        }
    }

    fn drain_jobs(&mut self) {
        let mut finished: Vec<u64> = Vec::new();
        while let Ok(update) = self.job_rx.try_recv() {
            match update {
                jobs::Update::Phase {
                    job_id,
                    state,
                    message,
                } => {
                    if let Some(job) = self.state.jobs.iter_mut().find(|j| j.id == job_id) {
                        job.state = state;
                        job.message = message;
                        if state == JobState::Running && job.started.is_none() {
                            job.started = Some(now_secs());
                        }
                    }
                    self.dirty = true;
                }
                jobs::Update::Progress {
                    job_id,
                    progress,
                    speed,
                    fps,
                    eta,
                } => {
                    if let Some(job) = self.state.jobs.iter_mut().find(|j| j.id == job_id) {
                        if progress >= 0.0 {
                            job.progress = progress;
                        }
                        if !speed.is_empty() {
                            job.speed = speed;
                        }
                        if !fps.is_empty() {
                            job.fps = fps;
                        }
                        job.eta = eta;
                    }
                }
                jobs::Update::Checks { job_id, checks } => {
                    if let Some(job) = self.state.jobs.iter_mut().find(|j| j.id == job_id) {
                        job.checks = checks;
                    }
                    self.dirty = true;
                }
                jobs::Update::Taken {
                    job_id,
                    worker,
                    encoder,
                } => {
                    if let Some(job) = self.state.jobs.iter_mut().find(|j| j.id == job_id) {
                        job.state = JobState::Running;
                        job.started = Some(now_secs());
                        job.message = format!("{worker} took this film");
                        job.worker = worker;
                        job.engine = encoder;
                        job.progress = 0.0;
                        job.checks.clear();
                    }
                    self.dirty = true;
                }
                jobs::Update::Requeued { job_id, message } => {
                    if let Some(job) = self.state.jobs.iter_mut().find(|j| j.id == job_id) {
                        dispatch::to_queue(job, message.clone());
                    }
                    self.dirty = true;
                    self.toast(message);
                }
                jobs::Update::Finished {
                    job_id,
                    state,
                    output_size,
                    saved,
                    message,
                    checks,
                    entry,
                    replaced,
                    dry_run,
                    new_path,
                } => {
                    let mut rel = String::new();
                    let mut old_path = String::new();
                    if let Some(job) = self.state.jobs.iter_mut().find(|j| j.id == job_id) {
                        job.state = state;
                        job.output_size = output_size;
                        job.saved = saved;
                        job.message = message.clone();
                        job.checks = checks;
                        job.progress = if state == JobState::Done { 1.0 } else { job.progress };
                        job.finished = Some(now_secs());
                        job.dry_run = dry_run;
                        rel = job.rel.clone();
                        old_path = job.path.clone();
                    }
                    if state == JobState::Done {
                        self.state.totals.files_optimised += 1;
                        if replaced {
                            self.state.totals.saved_bytes += saved.max(0);
                            self.state.totals.replaced += 1;
                        } else {
                            self.state.totals.projected_bytes += saved.max(0);
                        }
                    }
                    if let Some(e) = entry {
                        self.state.quarantine.push(e);
                    }
                    if replaced {
                        for item in self.state.inventory.iter_mut() {
                            if item.path == old_path {
                                item.path = new_path.clone();
                                item.size = output_size;
                                item.verdict = Verdict::Optimised;
                                item.reason = "Replaced by an optimised copy".into();
                                item.probe = None;
                            }
                        }
                    } else if dry_run && state == JobState::Done {
                        for item in self.state.inventory.iter_mut() {
                            if item.path == old_path {
                                item.reason = format!("Rehearsed — {rel} would be replaced");
                            }
                        }
                    }
                    finished.push(job_id);
                    self.dirty = true;
                    self.toast(message);
                }
            }
        }
        self.running.retain(|(id, _)| !finished.contains(id));
    }

    fn schedule_open(&self) -> bool {
        let s = &self.state.settings;
        if !s.schedule_enabled {
            return true;
        }
        let hour = local_hour();
        if s.schedule_start_hour <= s.schedule_end_hour {
            hour >= s.schedule_start_hour && hour < s.schedule_end_hour
        } else {
            hour >= s.schedule_start_hour || hour < s.schedule_end_hour
        }
    }

    fn enqueue(&mut self, path: &str) -> Result<(), String> {
        let Some(item) = self
            .state
            .inventory
            .iter()
            .find(|i| i.path == path)
            .cloned()
        else {
            return Err("That file is no longer in the list".into());
        };
        if self
            .state
            .jobs
            .iter()
            .any(|j| j.path == path && !j.state.is_finished())
        {
            return Err("That file is already in the queue".into());
        }
        let Some(lib) = self
            .state
            .libraries
            .iter()
            .find(|l| l.id == item.library_id)
            .cloned()
        else {
            return Err("Its library was removed".into());
        };
        if item.probe.is_none() {
            return Err("That file has not been inspected yet — scan the library first".into());
        }
        let s = &self.state.settings;
        let here = item.kind != MediaKind::Video || self.caps.encoder_for(lib.profile, s.encoder_mode).is_some();
        let elsewhere = s.remote_workers
            && lib.placement != Placement::LocalOnly
            && rules::can_travel(item.kind, lib.profile)
            && self.host.knows(lib.profile, s.encoder_mode);
        if !here && !elsewhere {
            return Err(format!(
                "{} is not available in this FFmpeg build, and no paired machine has it",
                rules::spec(lib.profile).encoder_name
            ));
        }
        let id = self.state.alloc_id();
        let engine = if item.kind == MediaKind::Video {
            self.caps
                .encoder_for(lib.profile, self.state.settings.encoder_mode)
                .unwrap_or_else(|| rules::spec(lib.profile).encoder_name.to_string())
        } else {
            rules::encoder_label(item.kind, lib.profile)
        };
        self.state.jobs.push(Job {
            id,
            library_id: lib.id,
            path: item.path.clone(),
            rel: item.rel.clone(),
            kind: item.kind,
            profile: lib.profile,
            probe: item.probe.clone(),
            engine,
            state: JobState::Queued,
            progress: 0.0,
            speed: String::new(),
            fps: String::new(),
            eta: String::new(),
            source_size: item.size,
            output_size: 0,
            saved: 0,
            checks: Vec::new(),
            message: "Waiting for a free slot".into(),
            dry_run: self.state.settings.dry_run,
            started: None,
            finished: None,
            worker: String::new(),
            queued_at: now_ms(),
        });
        for i in self.state.inventory.iter_mut() {
            if i.path == path {
                i.reason = "Queued for optimisation".into();
            }
        }
        self.dirty = true;
        Ok(())
    }

    fn optimise_library(&mut self, lib_id: u64) {
        let paths: Vec<String> = self
            .state
            .inventory
            .iter()
            .filter(|i| i.library_id == lib_id && i.verdict == Verdict::Eligible && !i.ignored)
            .map(|i| i.path.clone())
            .collect();
        self.enqueue_all(paths);
    }

    fn enqueue_all(&mut self, paths: Vec<String>) {
        let mut queued = 0;
        let mut problem = None;
        for p in paths {
            match self.enqueue(&p) {
                Ok(()) => queued += 1,
                Err(why) => problem = Some(why),
            }
        }
        self.toast(match problem {
            Some(why) if queued == 0 => why,
            None if queued == 0 => "Nothing here needs optimising".into(),
            _ => format!("Queued {}", count(queued, "file")),
        });
    }

    /// Queue what a scan found in a library set to optimise by itself. A file that has been
    /// tried once is left for the person to decide about.
    fn auto_queue(&mut self, lib_id: u64) {
        let on = |l: &Library| l.id == lib_id && l.enabled && l.auto_optimise;
        if !self.state.libraries.iter().any(on) {
            return;
        }
        let known: HashSet<(&str, u64)> = self.state.jobs.iter().map(|j| (j.path.as_str(), j.source_size)).collect();
        let fresh: Vec<String> = self
            .state
            .inventory
            .iter()
            .filter(|i| i.library_id == lib_id && i.verdict == Verdict::Eligible && !i.ignored)
            .filter(|i| !known.contains(&(i.path.as_str(), i.size)))
            .map(|i| i.path.clone())
            .collect();
        if !fresh.is_empty() {
            self.enqueue_all(fresh);
        }
    }

    fn start_scan(&mut self, lib_id: u64, quiet: bool) {
        if self.scanning.contains(&lib_id) {
            return;
        }
        let Some(lib) = self
            .state
            .libraries
            .iter()
            .find(|l| l.id == lib_id)
            .cloned()
        else {
            return;
        };
        let known: Vec<MediaItem> = self
            .state
            .inventory
            .iter()
            .filter(|i| i.library_id == lib_id && i.probe.is_some())
            .cloned()
            .collect();
        let rx = scan::spawn_scan(lib, self.state.settings.clone(), known);
        self.scan_rx.push(rx);
        self.scanning.insert(lib_id);
        if !quiet {
            self.loud_scans.insert(lib_id);
            self.toast("Looking through the library…");
        }
    }

    // ── screenshot ───────────────────────────────────────────────────────────

    fn screenshot_step(&mut self, ctx: &egui::Context) {
        let Some(path) = self.shot.clone() else {
            return;
        };
        self.frame += 1;
        // Keep drawing even though the window is not focused or is behind others.
        ctx.request_repaint();

        if !self.shot_done.load(Ordering::SeqCst) {
            let mut captured: Option<Arc<egui::ColorImage>> = None;
            ctx.input(|input| {
                for event in &input.events {
                    if let egui::Event::Screenshot { image, .. } = event {
                        captured = Some(image.clone());
                    }
                }
            });
            match captured {
                Some(image) => {
                    if let Some(parent) = path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let [w, h] = image.size;
                    let raw = image.as_raw();
                    let _ = image::save_buffer(
                        &path,
                        raw,
                        w as u32,
                        h as u32,
                        image::ColorType::Rgba8,
                    );
                    self.shot_done.store(true, Ordering::SeqCst);
                }
                None => {
                    // Wait for the first ~120 frames so fonts and the first paint settle,
                    // then ask for the picture and keep asking until one arrives.
                    if self.frame >= 110 && self.frame % 15 == 0 {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
                            egui::UserData::default(),
                        ));
                    }
                }
            }
        }

        if self.frame > 240 || (self.frame >= 130 && self.shot_done.load(Ordering::SeqCst)) {
            self.dirty = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    // ── actions ──────────────────────────────────────────────────────────────

    fn apply(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::Scan(id) => self.start_scan(id, false),
            Action::ScanAll => {
                let ids: Vec<u64> = self
                    .state
                    .libraries
                    .iter()
                    .filter(|l| l.enabled)
                    .map(|l| l.id)
                    .collect();
                for id in ids {
                    self.start_scan(id, false);
                }
            }
            Action::OptimiseLibrary(id) => self.optimise_library(id),
            Action::QueueOne(path) => {
                if let Err(why) = self.enqueue(&path) {
                    self.toast(why);
                }
            }
            Action::QueueMany(paths) => self.enqueue_all(paths),
            Action::Forget(path) => {
                self.state.inventory.retain(|i| i.path != path);
                self.dirty = true;
            }
            Action::CancelJob(id) => {
                if let Some((_, flag)) = self.running.iter().find(|(jid, _)| *jid == id) {
                    flag.store(true, Ordering::SeqCst);
                    self.toast("Stopping — the original will not be touched");
                } else if self.host.cancel(id) {
                    self.toast("Stopping — the worker is told the next time it reports");
                } else if let Some(job) = self.state.jobs.iter_mut().find(|j| j.id == id) {
                    job.state = JobState::Cancelled;
                    job.message = "Removed from the queue".into();
                    self.dirty = true;
                }
            }
            Action::ClearFinished => {
                self.state.jobs.retain(|j| !j.state.is_finished());
                self.dirty = true;
            }
            Action::Restore(idx) => {
                if let Some(entry) = self.state.quarantine.get(idx).cloned() {
                    match jobs::put_back(&entry) {
                        Ok(()) => {
                            self.state.quarantine.remove(idx);
                            for i in self.state.inventory.iter_mut() {
                                if !entry.replaced_by.is_empty() && i.path == entry.replaced_by {
                                    i.path = entry.original.clone();
                                    i.size = entry.size;
                                    i.probe = None;
                                    i.verdict = Verdict::Unprobed;
                                    i.reason = "Put back — scan again to look at it".into();
                                }
                            }
                            self.toast("Original restored");
                            self.dirty = true;
                        }
                        Err(why) => self.toast(why),
                    }
                }
            }
            Action::AskRevoke(id) => self.confirm = Some(Confirm::Revoke(id)),
            Action::AskLeave => self.confirm = Some(Confirm::Leave),
            Action::AskClearQuarantine => self.confirm = Some(Confirm::ClearQuarantine),
            Action::ToggleRehearsal => {
                self.state.settings.dry_run = !self.state.settings.dry_run;
                self.toast(if self.state.settings.dry_run {
                    "Rehearsal on — outputs are checked, originals stay untouched"
                } else {
                    "Live mode — a verified output replaces the original"
                });
                self.dirty = true;
            }
            Action::ToggleDark => {
                self.state.dark = !self.state.dark;
                self.apply_theme(ctx);
                self.dirty = true;
            }
            Action::NewLibrary => self.draft = Some(Draft::default()),
        }
    }

    // ── layout ───────────────────────────────────────────────────────────────

    fn sidebar(&mut self, ui: &mut egui::Ui, pal: &Palette, actions: &mut Vec<Action>) {
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(30.0, 30.0), Sense::hover());
            ui.painter()
                .rect_filled(rect, CornerRadius::same(9), pal.accent_fill);
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                "O",
                FontId::proportional(17.0),
                pal.on_accent,
            );
            ui.add_space(2.0);
            ui.vertical(|ui| {
                ui.label(RichText::new("Optimisarr").size(14.5).strong().color(pal.ink));
                ui.label(RichText::new("Desktop").size(10.5).color(pal.ink4));
            });
        });
        ui.add_space(18.0);

        let queue_badge = self
            .state
            .jobs
            .iter()
            .filter(|j| j.state == JobState::Queued || j.state.is_active())
            .count();
        let eligible_badge = self
            .state
            .inventory
            .iter()
            .filter(|i| i.verdict == Verdict::Eligible && !i.ignored)
            .count();

        let now = now_ms();
        let workers_online = if self.state.settings.remote_workers {
            self.host.view().workers.iter().filter(|w| w.online(now)).count()
        } else {
            0
        };

        for page in Page::all() {
            let badge = match page {
                Page::Queue => queue_badge,
                Page::Inventory => eligible_badge,
                Page::Quarantine => self.state.quarantine.len(),
                Page::Workers => workers_online,
                _ => 0,
            };
            let (rect, resp) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::click());
            let selected = self.page == page;
            if selected {
                ui.painter()
                    .rect_filled(rect, CornerRadius::same(8), pal.accent_soft);
            } else if resp.hovered() {
                ui.painter()
                    .rect_filled(rect, CornerRadius::same(8), pal.raised);
            }
            if selected {
                let bar = egui::Rect::from_min_size(
                    rect.left_top() + Vec2::new(0.0, 8.0),
                    Vec2::new(2.5, 18.0),
                );
                ui.painter()
                    .rect_filled(bar, CornerRadius::same(2), pal.accent);
            }
            ui.painter().text(
                rect.left_center() + Vec2::new(14.0, 0.0),
                Align2::LEFT_CENTER,
                page.label(),
                FontId::proportional(13.5),
                if selected { pal.accent } else { pal.ink2 },
            );
            if badge > 0 {
                let text = badge.to_string();
                let galley = ui.painter().layout_no_wrap(
                    text.clone(),
                    FontId::proportional(11.0),
                    pal.ink3,
                );
                let w = galley.size().x + 12.0;
                let badge_rect = egui::Rect::from_min_size(
                    egui::pos2(rect.right() - w - 8.0, rect.center().y - 9.0),
                    Vec2::new(w, 18.0),
                );
                ui.painter()
                    .rect_filled(badge_rect, CornerRadius::same(9), pal.sunken);
                ui.painter().text(
                    badge_rect.center(),
                    Align2::CENTER_CENTER,
                    text,
                    FontId::proportional(11.0),
                    pal.ink3,
                );
            }
            if resp.clicked() {
                self.page = page;
            }
        }

        ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
            ui.add_space(4.0);
            let version = concat!("Local app · v", env!("CARGO_PKG_VERSION"));
            ui.label(RichText::new(version).size(10.5).color(pal.ink5));
            ui.label(
                RichText::new(if self.state.settings.dry_run {
                    "Rehearsal mode: originals are never replaced"
                } else {
                    "Live mode: verified outputs replace originals"
                })
                .size(10.5)
                .color(if self.state.settings.dry_run { pal.warn } else { pal.ok }),
            );
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::new(7.0, 7.0), Sense::hover());
                ui.painter().circle_filled(
                    rect.center(),
                    3.5,
                    if self.caps.ffmpeg { pal.ok } else { pal.bad },
                );
                ui.label(
                    RichText::new(if self.caps.ffmpeg {
                        "FFmpeg ready"
                    } else {
                        "FFmpeg not found"
                    })
                    .size(11.5)
                    .color(pal.ink3),
                );
                if ui
                    .add(egui::Button::new(RichText::new("Refresh").size(11.0)).frame(false))
                    .clicked()
                {
                    let s = self.state.settings.clone();
                    self.check_engine(&s, ui.ctx());
                }
            });
            ui.add_space(6.0);
        });
        let _ = actions;
    }

    fn header(&mut self, ui: &mut egui::Ui, pal: &Palette, actions: &mut Vec<Action>) {
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new(self.page.label())
                        .size(19.0)
                        .strong()
                        .color(pal.ink),
                );
                ui.label(
                    RichText::new(self.page.subtitle())
                        .size(11.5)
                        .color(pal.ink4),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let dark = self.state.dark;
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(if dark { "Light mode" } else { "Dark mode" }).size(12.0),
                        )
                            .fill(pal.raised)
                            .corner_radius(8),
                    )
                    .on_hover_text(if dark { "Switch to the light theme" } else { "Switch to the dark theme" })
                    .clicked()
                {
                    actions.push(Action::ToggleDark);
                }
                let rehearsal = self.state.settings.dry_run;
                let (fg, bg) = if rehearsal {
                    (pal.warn, pal.warn_soft)
                } else {
                    (pal.ok, pal.ok_soft)
                };
                let mode = if rehearsal { "Rehearsal mode" } else { "Live mode" };
                if ui
                    .add(
                        egui::Button::new(RichText::new(mode).size(11.5).color(fg))
                            .fill(bg)
                            .corner_radius(7),
                    )
                    .on_hover_text(if rehearsal {
                        "Click to go live: a verified output then replaces the original"
                    } else {
                        "Click for rehearsal: encode and verify, but never replace an original"
                    })
                    .clicked()
                {
                    actions.push(Action::ToggleRehearsal);
                }
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("Scan all libraries").size(12.5).color(pal.on_accent),
                        )
                        .fill(pal.accent_fill)
                        .corner_radius(8),
                    )
                    .clicked()
                {
                    actions.push(Action::ScanAll);
                }
            });
        });
        ui.add_space(4.0);
    }

    // ── pages ────────────────────────────────────────────────────────────────

    fn dashboard(&mut self, ui: &mut egui::Ui, pal: &Palette, actions: &mut Vec<Action>) {
        if let Some(why) = crate::model::save_trouble() {
            notice(ui, pal, &why);
            ui.add_space(10.0);
        }
        if !self.caps.ffmpeg || !self.caps.ffprobe {
            notice(
                ui,
                pal,
                if !self.caps.ffmpeg {
                    "FFmpeg was not found on this computer. Set its full path in Settings — until then nothing can be encoded here."
                } else {
                    "FFprobe was not found, so files cannot be inspected. Set its path in Settings."
                },
            );
            ui.add_space(10.0);
        }

        let total_files = self.state.inventory.len();
        let eligible = self
            .state
            .inventory
            .iter()
            .filter(|i| i.verdict == Verdict::Eligible && !i.ignored)
            .count();
        let queued = self
            .state
            .jobs
            .iter()
            .filter(|j| j.state == JobState::Queued || j.state.is_active())
            .count();
        let quarantine_bytes: u64 = self.state.quarantine.iter().map(|q| q.size).sum();

        // Hero
        egui::Frame::NONE
            .fill(pal.panel)
            .corner_radius(14)
            .stroke(Stroke::new(1.0_f32, pal.divide))
            .inner_margin(Margin::same(20))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("SPACE SAVED")
                                .size(10.5)
                                .color(pal.ink4),
                        );
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(fmt_size(self.state.totals.saved_bytes.max(0) as u64))
                                .size(34.0)
                                .strong()
                                .color(pal.ink),
                        );
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(format!(
                                "{} files replaced · {} rehearsed ({} would have been saved)",
                                self.state.totals.replaced,
                                self.state.totals.files_optimised.saturating_sub(self.state.totals.replaced),
                                fmt_size(self.state.totals.projected_bytes.max(0) as u64)
                            ))
                            .size(11.5)
                            .color(pal.ink4),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let active = self
                            .state
                            .jobs
                            .iter()
                            .filter(|j| j.state.is_active())
                            .count();
                        ui.vertical(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                stat(ui, pal, "ENCODING", &active.to_string());
                            });
                            ui.add_space(6.0);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                stat(ui, pal, "WAITING", &queued.saturating_sub(active).to_string());
                            });
                        });
                    });
                });
            });

        ui.add_space(10.0);
        ui.horizontal(|ui| {
            stat_card(ui, pal, "Files found", &total_files.to_string(), "in all libraries");
            stat_card(ui, pal, "Will optimise", &eligible.to_string(), "pass every rule");
            stat_card(ui, pal, "In queue", &queued.to_string(), "waiting or encoding");
            stat_card(
                ui,
                pal,
                "Quarantine",
                &fmt_size(quarantine_bytes),
                "originals held aside",
            );
        });

        ui.add_space(14.0);
        section(ui, pal, "Encoding now", |ui| {
            let active: Vec<Job> = self
                .state
                .jobs
                .iter()
                .filter(|j| j.state.is_active())
                .cloned()
                .collect();
            if active.is_empty() {
                ui.label(
                    RichText::new("Nothing is encoding right now.")
                        .size(12.5)
                        .color(pal.ink4),
                );
                if eligible > 0 {
                    ui.add_space(4.0);
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(format!(
                                    "Queue the {eligible} {} that will optimise",
                                    if eligible == 1 { "file" } else { "files" }
                                ))
                                    .size(12.0)
                                    .color(pal.on_accent),
                            )
                            .fill(pal.accent_fill)
                            .corner_radius(8),
                        )
                        .clicked()
                    {
                        // Queue every library that has something to do, not just the first one.
                        let mut libs: Vec<u64> = self
                            .state
                            .inventory
                            .iter()
                            .filter(|i| i.verdict == Verdict::Eligible && !i.ignored)
                            .map(|i| i.library_id)
                            .collect();
                        libs.sort_unstable();
                        libs.dedup();
                        for id in libs {
                            actions.push(Action::OptimiseLibrary(id));
                        }
                    }
                }
            } else {
                for job in active {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(ellipsize(&job.rel, 46)).size(13.0).color(pal.ink));
                        if !job.worker.is_empty() {
                            pill(ui, pal, &job.worker, pal.ink3, pal.raised);
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{} · {}",
                                    if job.speed.is_empty() { "starting" } else { &job.speed },
                                    if job.eta.is_empty() { "…" } else { &job.eta }
                                ))
                                .size(11.0)
                                .color(pal.ink4),
                            );
                        });
                    });
                    ui.add(
                        egui::ProgressBar::new(job.progress)
                            .desired_width(ui.available_width())
                            .fill(if job.state == JobState::Verifying { pal.warn } else { pal.accent })
                            .text(RichText::new(format!("{:.0}%", job.progress * 100.0)).size(11.0)),
                    );
                    ui.add_space(6.0);
                }
            }
        });

        ui.add_space(14.0);
        section(ui, pal, "Libraries", |ui| {
            if self.state.libraries.is_empty() {
                ui.label(RichText::new("No folders have been added yet.").size(12.5).color(pal.ink4));
                if ui.button("Add a library").clicked() {
                    actions.push(Action::NewLibrary);
                }
            }
            let libs = self.state.libraries.clone();
            for lib in libs {
                let files = self
                    .state
                    .inventory
                    .iter()
                    .filter(|i| i.library_id == lib.id)
                    .count();
                let will = self
                    .state
                    .inventory
                    .iter()
                    .filter(|i| i.library_id == lib.id && i.verdict == Verdict::Eligible)
                    .count();
                // Two lines per folder: the name and its quality on top, the counts and the
                // buttons below. On one line the counts ran out of room and lost their tail.
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&lib.name).size(13.0).strong().color(pal.ink));
                    pill(ui, pal, lib.kind.label(), pal.ink3, pal.raised);
                    pill(ui, pal, &lib.kind.target_label(lib.profile), pal.accent, pal.accent_soft);
                });
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} · {will} will optimise · scanned {}",
                            count(files, "file"),
                            fmt_ago(lib.last_scan.unwrap_or(0))
                        ))
                        .size(11.5)
                        .color(pal.ink4),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button(if self.scanning.contains(&lib.id) { "Scanning…" } else { "Scan" }).clicked() {
                            actions.push(Action::Scan(lib.id));
                        }
                        if ui.small_button("Optimise").clicked() {
                            actions.push(Action::OptimiseLibrary(lib.id));
                        }
                    });
                });
                ui.add_space(2.0);
            }
        });

        ui.add_space(14.0);
        section(ui, pal, "Engine", |ui| {
            // Four to a line, always: a wrapping row measures each pill against the width
            // left over and cuts the last one instead of moving it down.
            let status = if self.caps.ffmpeg {
                format!("FFmpeg {} ready", self.caps.ffmpeg_version)
            } else {
                "FFmpeg not found".to_string()
            };
            let families = [
                ("HEVC (x265)", "libx265"),
                ("H.264 (x264)", "libx264"),
                ("AV1 (SVT)", "libsvtav1"),
                ("NVIDIA", "nvenc"),
                ("AMD", "amf"),
                ("Intel", "qsv"),
            ];
            let mut marks: Vec<(String, Color32, Color32)> = vec![(
                status,
                if self.caps.ffmpeg { pal.ok } else { pal.bad },
                if self.caps.ffmpeg { pal.ok_soft } else { pal.bad_soft },
            )];
            for (label, enc) in families {
                let has = self.caps.encoders.iter().any(|e| e.ends_with(enc));
                marks.push((
                    label.to_string(),
                    if has { pal.ink3 } else { pal.ink5 },
                    if has { pal.raised } else { pal.sunken },
                ));
            }
            marks.push((
                format!("{} at a time", self.state.settings.max_concurrent),
                pal.ink3,
                pal.raised,
            ));
            for row in marks.chunks(4) {
                ui.horizontal(|ui| {
                    for (text, fg, bg) in row {
                        pill(ui, pal, text, *fg, *bg);
                    }
                });
                ui.add_space(4.0);
            }
        });
    }

    fn libraries(&mut self, ui: &mut egui::Ui, pal: &Palette, actions: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("{} folders", self.state.libraries.len()))
                    .size(12.0)
                    .color(pal.ink4),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("Add library").size(12.5).color(pal.on_accent),
                        )
                        .fill(pal.accent_fill)
                        .corner_radius(8),
                    )
                    .clicked()
                {
                    actions.push(Action::NewLibrary);
                }
            });
        });
        ui.add_space(10.0);

        if self.state.libraries.is_empty() {
            empty(ui, pal, "No libraries yet", "Add the folder that holds your films, music or photos. Nothing is moved until a job passes every check.");
            return;
        }

        let libs = self.state.libraries.clone();
        for lib in libs {
            egui::Frame::NONE
                .fill(pal.panel)
                .corner_radius(14)
                .stroke(Stroke::new(1.0_f32, pal.divide))
                .inner_margin(Margin::same(16))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&lib.name).size(15.0).strong().color(pal.ink));
                                if lib.is_demo {
                                    pill(ui, pal, "sample", pal.ink4, pal.raised);
                                }
                                if !lib.enabled {
                                    pill(ui, pal, "paused", pal.warn, pal.warn_soft);
                                }
                            });
                            // The path can be long; it must clip inside the card rather
                            // than stretch the row and push the buttons off the edge.
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&lib.path)
                                        .size(10.5)
                                        .monospace()
                                        .color(pal.ink4),
                                )
                                .truncate(),
                            );
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Optimise all").size(12.0).color(pal.on_accent),
                                    )
                                    .fill(pal.accent_fill)
                                    .corner_radius(8),
                                )
                                .clicked()
                            {
                                actions.push(Action::OptimiseLibrary(lib.id));
                            }
                            let scan_label = if self.scanning.contains(&lib.id) {
                                "Scanning…"
                            } else {
                                "Scan now"
                            };
                            if ui.button(scan_label).clicked() {
                                actions.push(Action::Scan(lib.id));
                            }
                            if ui.button("Remove").clicked() {
                                self.confirm = Some(Confirm::RemoveLibrary(lib.id));
                            }
                        });
                    });
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        let files = self
                            .state
                            .inventory
                            .iter()
                            .filter(|i| i.library_id == lib.id)
                            .count();
                        let eligible = self
                            .state
                            .inventory
                            .iter()
                            .filter(|i| i.library_id == lib.id && i.verdict == Verdict::Eligible && !i.ignored)
                            .count();
                        ui.label(
                            RichText::new(format!("{} · {eligible} will optimise", count(files, "file")))
                                .size(11.5)
                                .color(pal.ink4),
                        );
                        ui.label(RichText::new("·").size(11.5).color(pal.ink5));
                        ui.label(
                            RichText::new(format!("last scan {}", fmt_ago(lib.last_scan.unwrap_or(0))))
                                .size(11.5)
                                .color(pal.ink4),
                        );
                        if !lib.last_error.is_empty() {
                            ui.label(RichText::new(&lib.last_error).size(11.5).color(pal.bad));
                        }
                    });
                    ui.add_space(8.0);
                    // Wraps instead of clipping: on a narrow window the target and the
                    // minimum size drop to a second line rather than being cut in half.
                    ui.horizontal_wrapped(|ui| {
                        if lib.kind.has_profiles() {
                            ui.label(RichText::new("Profile").size(11.5).color(pal.ink4));
                            let mut profile = lib.profile;
                            egui::ComboBox::from_id_salt(("profile", lib.id))
                                .selected_text(RichText::new(profile.label()).size(12.0))
                                .width(190.0)
                                .show_ui(ui, |ui| {
                                    for p in Profile::all() {
                                        ui.selectable_value(&mut profile, p, p.label());
                                    }
                                });
                            if profile != lib.profile {
                                if let Some(l) = self.state.libraries.iter_mut().find(|l| l.id == lib.id) {
                                    l.profile = profile;
                                }
                                self.dirty = true;
                                self.toast("Profile changed — scan again to re-check the files");
                            }
                        } else {
                            ui.label(RichText::new("Target").size(11.5).color(pal.ink4));
                            pill(
                                ui,
                                pal,
                                &lib.kind.target_label(lib.profile),
                                pal.accent,
                                pal.accent_soft,
                            );
                        }
                        ui.add_space(8.0);
                        ui.label(RichText::new("Minimum size").size(11.5).color(pal.ink4));
                        let mut min = lib.min_size_mb;
                        // A fixed box keeps "0.3 MB" readable instead of squeezing the
                        // widget down to a bare digit at the card's edge.
                        if ui
                            .add_sized(
                                [86.0, 20.0],
                                egui::DragValue::new(&mut min)
                                    .speed(5.0)
                                    .range(0.0..=100_000.0)
                                    .suffix(" MB"),
                            )
                            .changed()
                        {
                            if let Some(l) = self.state.libraries.iter_mut().find(|l| l.id == lib.id) {
                                l.min_size_mb = min;
                            }
                            self.dirty = true;
                        }
                        if self.state.settings.remote_workers && rules::can_travel(lib.kind, lib.profile) {
                            ui.add_space(8.0);
                            ui.label(RichText::new("Encode on").size(11.5).color(pal.ink4));
                            let mut place = lib.placement;
                            egui::ComboBox::from_id_salt(("placement", lib.id))
                                .selected_text(RichText::new(place.label()).size(12.0))
                                .width(190.0)
                                .show_ui(ui, |ui| {
                                    for p in Placement::all() {
                                        ui.selectable_value(&mut place, p, p.label()).on_hover_text(p.blurb());
                                    }
                                })
                                .response
                                .on_hover_text(place.blurb());
                            if place != lib.placement {
                                if let Some(l) = self.state.libraries.iter_mut().find(|l| l.id == lib.id) {
                                    l.placement = place;
                                }
                                self.dirty = true;
                            }
                        }
                    });
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(lib.kind.target_blurb(lib.profile))
                            .size(11.0)
                            .color(pal.ink4),
                    );
                    ui.add_space(6.0);
                    // One checkbox per line: the audio one carries a whole sentence and
                    // would otherwise be cut off at the card's edge.
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.vertical(|ui| {
                        let mut enabled = lib.enabled;
                        if ui.checkbox(&mut enabled, RichText::new("Enabled").size(12.0)).changed() {
                            if let Some(l) = self.state.libraries.iter_mut().find(|l| l.id == lib.id) {
                                l.enabled = enabled;
                            }
                            self.dirty = true;
                        }
                        let mut auto = lib.auto_optimise;
                        if ui
                            .checkbox(&mut auto, RichText::new("Optimise automatically after a scan").size(12.0))
                            .changed()
                        {
                            if let Some(l) = self.state.libraries.iter_mut().find(|l| l.id == lib.id) {
                                l.auto_optimise = auto;
                            }
                            self.dirty = true;
                        }
                        if lib.kind == MediaKind::Image {
                            let mut lossy = lib.reencode_lossy_images;
                            if ui
                                .checkbox(&mut lossy, RichText::new("Re-encode JPEGs too").size(12.0))
                                .changed()
                            {
                                if let Some(l) = self.state.libraries.iter_mut().find(|l| l.id == lib.id) {
                                    l.reencode_lossy_images = lossy;
                                }
                                self.dirty = true;
                            }
                        }
                        if lib.kind == MediaKind::Audio {
                            let mut lossy = lib.reencode_lossy_audio;
                            if ui
                                .checkbox(
                                    &mut lossy,
                                    RichText::new("Re-encode MP3/Opus too (only when it saves at least 25%)")
                                        .size(12.0),
                                )
                                .changed()
                            {
                                if let Some(l) = self.state.libraries.iter_mut().find(|l| l.id == lib.id) {
                                    l.reencode_lossy_audio = lossy;
                                }
                                self.dirty = true;
                            }
                        }
                    });
                });
            ui.add_space(10.0);
        }
    }

    fn inventory(&mut self, ui: &mut egui::Ui, pal: &Palette, actions: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text(hint(pal, "Search by name"))
                    .desired_width(240.0),
            );
            let counts = {
                let all = self.state.inventory.len();
                let eligible = self
                    .state
                    .inventory
                    .iter()
                    .filter(|i| i.verdict == Verdict::Eligible)
                    .count();
                let skipped = self
                    .state
                    .inventory
                    .iter()
                    .filter(|i| i.verdict == Verdict::Skipped)
                    .count();
                let optimised = self
                    .state
                    .inventory
                    .iter()
                    .filter(|i| i.verdict == Verdict::Optimised)
                    .count();
                [
                    (Filter::All, "All".to_string(), all),
                    (Filter::Eligible, "Will optimise".to_string(), eligible),
                    (Filter::Skipped, "Left alone".to_string(), skipped),
                    (Filter::Optimised, "Optimised".to_string(), optimised),
                ]
            };
            for (f, label, n) in counts {
                let selected = self.filter == f;
                let (fg, bg) = if selected {
                    (pal.on_accent, pal.accent_fill)
                } else {
                    (pal.ink3, pal.raised)
                };
                if ui
                    .add(
                        egui::Button::new(RichText::new(format!("{label} {n}")).size(11.5).color(fg))
                            .fill(bg)
                            .corner_radius(8),
                    )
                    .clicked()
                {
                    self.filter = f;
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("Optimise everything shown").size(12.0).color(pal.on_accent),
                        )
                        .fill(pal.accent_fill)
                        .corner_radius(8),
                    )
                    .clicked()
                {
                    let search = self.search.to_lowercase();
                    let paths: Vec<String> = self
                        .state
                        .inventory
                        .iter()
                        .filter(|i| i.verdict == Verdict::Eligible && !i.ignored)
                        .filter(|_| matches!(self.filter, Filter::All | Filter::Eligible))
                        .filter(|i| search.is_empty() || i.rel.to_lowercase().contains(&search))
                        .map(|i| i.path.clone())
                        .collect();
                    actions.push(Action::QueueMany(paths));
                }
            });
        });
        ui.add_space(10.0);

        let search = self.search.to_lowercase();
        let mut rows: Vec<MediaItem> = self
            .state
            .inventory
            .iter()
            .filter(|i| match self.filter {
                Filter::All => true,
                Filter::Eligible => i.verdict == Verdict::Eligible,
                Filter::Skipped => i.verdict == Verdict::Skipped,
                Filter::Optimised => i.verdict == Verdict::Optimised,
            })
            .filter(|i| search.is_empty() || i.rel.to_lowercase().contains(&search))
            .cloned()
            .collect();
        rows.sort_by(|a, b| a.rel.to_lowercase().cmp(&b.rel.to_lowercase()));

        if rows.is_empty() {
            empty(
                ui,
                pal,
                "Nothing here",
                "Scan a library, or change the filter. Files optimised in a rehearsal stay listed with their verdict.",
            );
            return;
        }

        let shown = rows.len().min(400);
        egui::Frame::NONE
            .fill(pal.panel)
            .corner_radius(12)
            .stroke(Stroke::new(1.0_f32, pal.divide))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                egui::Grid::new("inventory")
                    .num_columns(7)
                    .spacing([18.0, 9.0])
                    .min_col_width(56.0)
                    .show(ui, |ui| {
                        for h in ["Name", "Where", "Size", "Picture", "Verdict", "Why", "Do"] {
                            ui.label(RichText::new(h).size(10.5).color(pal.ink4));
                        }
                        ui.end_row();
                        for item in rows.iter().take(shown) {
                            ui.label(
                                RichText::new(ellipsize(&item.rel, 44))
                                    .size(12.5)
                                    .color(pal.ink),
                            );
                            ui.label(
                                RichText::new(
                                    self.state
                                        .libraries
                                        .iter()
                                        .find(|l| l.id == item.library_id)
                                        .map(|l| l.name.clone())
                                        .unwrap_or_else(|| "—".into()),
                                )
                                .size(11.0)
                                .color(pal.ink4),
                            );
                            ui.label(RichText::new(fmt_size(item.size)).size(11.5).color(pal.ink3));
                            ui.label(
                                RichText::new(match &item.probe {
                                    Some(p) if item.kind == MediaKind::Video => {
                                        format!("{} · {}", p.resolution(), p.video_codec)
                                    }
                                    Some(p) if item.kind == MediaKind::Audio => {
                                        format!("{} · {}", p.audio_codecs, rules::fmt_bitrate(p.bit_rate))
                                    }
                                    Some(p) => format!("{}×{}", p.width, p.height),
                                    None => "—".into(),
                                })
                                .size(11.0)
                                .color(pal.ink4),
                            );
                            let (fg, bg) = match item.verdict {
                                Verdict::Eligible => (pal.accent, pal.accent_soft),
                                Verdict::Optimised => (pal.ok, pal.ok_soft),
                                Verdict::Skipped => (pal.ink4, pal.raised),
                                Verdict::Settling | Verdict::Unprobed => (pal.warn, pal.warn_soft),
                            };
                            ui.horizontal(|ui| {
                                pill(ui, pal, item.verdict.label(), fg, bg);
                            });
                            ui.label(
                                RichText::new(ellipsize(&item.reason, 52))
                                    .size(11.0)
                                    .color(pal.ink4),
                            );
                            ui.horizontal(|ui| {
                                if item.verdict == Verdict::Eligible
                                    && ui.small_button("Queue").clicked()
                                {
                                    actions.push(Action::QueueOne(item.path.clone()));
                                }
                                if ui.small_button("Forget").clicked() {
                                    actions.push(Action::Forget(item.path.clone()));
                                }
                            });
                            ui.end_row();
                        }
                    });
                if rows.len() > shown {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!(
                            "Showing {shown} of {} files — narrow the search to see the rest.",
                            rows.len()
                        ))
                        .size(11.0)
                        .color(pal.ink4),
                    );
                }
            });
    }

    fn queue(&mut self, ui: &mut egui::Ui, pal: &Palette, actions: &mut Vec<Action>) {
        let active: Vec<Job> = self
            .state
            .jobs
            .iter()
            .filter(|j| j.state.is_active())
            .cloned()
            .collect();
        let waiting: Vec<Job> = self
            .state
            .jobs
            .iter()
            .filter(|j| j.state == JobState::Queued)
            .cloned()
            .collect();
        let mut done: Vec<Job> = self
            .state
            .jobs
            .iter()
            .filter(|j| j.state.is_finished())
            .cloned()
            .collect();
        done.sort_by_key(|j| -(j.finished.unwrap_or(0)));

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!(
                    "{} encoding · {} waiting · {} finished",
                    active.len(),
                    waiting.len(),
                    done.len()
                ))
                .size(12.0)
                .color(pal.ink4),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Clear finished").clicked() {
                    actions.push(Action::ClearFinished);
                }
                if !self.schedule_open() {
                    pill(ui, pal, "Paused by the schedule", pal.warn, pal.warn_soft);
                }
            });
        });
        ui.add_space(10.0);

        if active.is_empty() && waiting.is_empty() && done.is_empty() {
            empty(ui, pal, "The queue is empty", "Open the inventory and queue a file, or press Optimise on a library.");
            return;
        }

        for job in active.iter().chain(waiting.iter()) {
            egui::Frame::NONE
                .fill(pal.panel)
                .corner_radius(12)
                .stroke(Stroke::new(1.0_f32, pal.divide))
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(ellipsize(&job.rel, 54)).size(13.0).strong().color(pal.ink));
                            ui.label(
                                RichText::new(format!(
                                    "{} · {}{} · {} -> {}",
                                    job.kind.target_label(job.profile),
                                    job.engine,
                                    if job.worker.is_empty() { String::new() } else { format!(" on {}", job.worker) },
                                    fmt_size(job.source_size),
                                    if job.output_size > 0 { fmt_size(job.output_size) } else { "—".into() }
                                ))
                                .size(11.0)
                                .color(pal.ink4),
                            );
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("Stop").clicked() {
                                actions.push(Action::CancelJob(job.id));
                            }
                            pill(
                                ui,
                                pal,
                                job.state.label(),
                                if job.state == JobState::Running { pal.accent } else { pal.ink4 },
                                if job.state == JobState::Running { pal.accent_soft } else { pal.raised },
                            );
                            if job.dry_run {
                                pill(ui, pal, "rehearsal", pal.warn, pal.warn_soft);
                            }
                        });
                    });
                    ui.add_space(6.0);
                    ui.add(
                        egui::ProgressBar::new(job.progress)
                            .desired_width(ui.available_width())
                            .fill(if job.state == JobState::Verifying { pal.warn } else { pal.accent })
                            .text(RichText::new(format!(
                                "{:.0}%{}{}{}",
                                job.progress * 100.0,
                                if job.speed.is_empty() { "".into() } else { format!(" · {}", job.speed) },
                                if job.fps.is_empty() { "".into() } else { format!(" · {} fps", job.fps) },
                                if job.eta.is_empty() { "".into() } else { format!(" · {}", job.eta) }
                            ))
                            .size(11.0)),
                    );
                    ui.add_space(4.0);
                    ui.label(RichText::new(&job.message).size(11.0).color(pal.ink4));
                });
            ui.add_space(8.0);
        }

        if !done.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new("Finished").size(11.5).color(pal.ink4));
            ui.add_space(4.0);
            for job in done.iter().take(40) {
                egui::Frame::NONE
                    .fill(pal.panel)
                    .corner_radius(10)
                    .stroke(Stroke::new(1.0_f32, pal.divide))
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (fg, bg) = match job.state {
                                JobState::Done if job.dry_run => (pal.warn, pal.warn_soft),
                                JobState::Done => (pal.ok, pal.ok_soft),
                                JobState::Failed => (pal.bad, pal.bad_soft),
                                _ => (pal.ink4, pal.raised),
                            };
                            pill(ui, pal, job.state.label(), fg, bg);
                            ui.label(RichText::new(ellipsize(&job.rel, 48)).size(12.5).color(pal.ink));
                            if !job.worker.is_empty() {
                                pill(ui, pal, &job.worker, pal.ink3, pal.raised);
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if !job.checks.is_empty() {
                                    let open = self.details_open.contains(&job.id);
                                    if ui.small_button(if open { "Hide checks" } else { "Checks" }).clicked() {
                                        if open {
                                            self.details_open.remove(&job.id);
                                        } else {
                                            self.details_open.insert(job.id);
                                        }
                                    }
                                }
                                if job.saved > 0 {
                                    ui.label(
                                        RichText::new(format!("saved {}", fmt_size(job.saved as u64)))
                                            .size(11.5)
                                            .color(pal.ok),
                                    );
                                }
                            });
                        });
                        ui.label(RichText::new(ellipsize(&job.message, 118)).size(11.0).color(pal.ink4));
                        if self.details_open.contains(&job.id) {
                            ui.add_space(6.0);
                            for check in &job.checks {
                                ui.horizontal(|ui| {
                                    let (fg, bg) = match check.status {
                                        CheckStatus::Pass => (pal.ok, pal.ok_soft),
                                        CheckStatus::Fail => (pal.bad, pal.bad_soft),
                                        CheckStatus::Skipped => (pal.ink4, pal.raised),
                                    };
                                    pill(ui, pal, check.status.label(), fg, bg);
                                    ui.label(RichText::new(&check.name).size(11.5).color(pal.ink2));
                                    ui.label(RichText::new(&check.detail).size(11.0).color(pal.ink4));
                                });
                            }
                        }
                    });
                ui.add_space(6.0);
            }
        }
    }

    fn quarantine(&mut self, ui: &mut egui::Ui, pal: &Palette, actions: &mut Vec<Action>) {
        let total: u64 = self.state.quarantine.iter().map(|q| q.size).sum();
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!(
                    "{} originals · {} kept",
                    self.state.quarantine.len(),
                    fmt_size(total)
                ))
                .size(12.0)
                .color(pal.ink4),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !self.state.quarantine.is_empty() && ui.button("Clear quarantine").clicked() {
                    actions.push(Action::AskClearQuarantine);
                }
            });
        });
        ui.add_space(10.0);
        if self.state.quarantine.is_empty() {
            empty(
                ui,
                pal,
                "Quarantine is empty",
                "Nothing leaves quarantine on its own. When a verified output replaces an original, the original is moved here first — put it back whenever you like, and emptying it is always your choice.",
            );
            return;
        }
        egui::Frame::NONE
            .fill(pal.panel)
            .corner_radius(12)
            .stroke(Stroke::new(1.0_f32, pal.divide))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                egui::Grid::new("quarantine")
                    .num_columns(4)
                    .spacing([18.0, 9.0])
                    .show(ui, |ui| {
                        for h in ["Original", "Size", "Replaced", ""] {
                            ui.label(RichText::new(h).size(10.5).color(pal.ink4));
                        }
                        ui.end_row();
                        let entries = self.state.quarantine.clone();
                        for (idx, q) in entries.iter().enumerate() {
                            ui.label(RichText::new(ellipsize(&q.rel, 52)).size(12.5).color(pal.ink));
                            ui.label(RichText::new(fmt_size(q.size)).size(11.5).color(pal.ink3));
                            ui.label(RichText::new(fmt_ago(q.at)).size(11.0).color(pal.ink4));
                            if ui
                                .small_button("Put it back")
                                .on_hover_text("The original returns to its folder and the optimised copy is removed")
                                .clicked()
                            {
                                actions.push(Action::Restore(idx));
                            }
                            ui.end_row();
                        }
                    });
            });
    }

    fn schedule(&mut self, ui: &mut egui::Ui, pal: &Palette, _actions: &mut Vec<Action>) {
        let mut s = self.state.settings.clone();
        section(ui, pal, "Working hours", |ui| {
            ui.checkbox(
                &mut s.schedule_enabled,
                RichText::new("Only work between these hours").size(12.5),
            );
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("From").size(11.5).color(pal.ink4));
                ui.add(
                    egui::DragValue::new(&mut s.schedule_start_hour)
                        .range(0..=23)
                        .suffix(":00"),
                );
                ui.label(RichText::new("until").size(11.5).color(pal.ink4));
                ui.add(
                    egui::DragValue::new(&mut s.schedule_end_hour)
                        .range(0..=23)
                        .suffix(":00"),
                );
            });
            ui.label(
                RichText::new("Jobs already encoding always finish; the window only decides when a waiting job may start.")
                    .size(11.0)
                    .color(pal.ink4),
            );
            if s.schedule_enabled && s.schedule_start_hour > s.schedule_end_hour {
                ui.label(
                    RichText::new(format!(
                        "{} comes after {}, so the window runs past midnight.",
                        s.schedule_start_hour, s.schedule_end_hour
                    ))
                    .size(11.0)
                    .color(pal.ink4),
                );
            }
            if !s.schedule_enabled {
                ui.label(
                    RichText::new("Off — the queue may start a job at any hour.")
                        .size(11.0)
                        .color(pal.ink4),
                );
            }
        });
        ui.add_space(12.0);
        section(ui, pal, "Automatic scanning", |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Scan every").size(11.5).color(pal.ink4));
                ui.add(
                    egui::DragValue::new(&mut s.scan_interval_hours)
                        .range(1..=168)
                        .suffix(" h"),
                );
            });
            ui.label(
                RichText::new("A scan runs when the app starts and then at this interval, as long as the window is open.")
                    .size(11.0)
                    .color(pal.ink4),
            );
        });
        ui.add_space(12.0);
        section(ui, pal, "Right now", |ui| {
            let hour = local_hour();
            ui.label(
                RichText::new(format!(
                    "It is {}:00 local time — the queue is {}",
                    hour,
                    if self.schedule_open() { "allowed to work" } else { "paused" }
                ))
                .size(12.0)
                .color(if self.schedule_open() { pal.ok } else { pal.warn }),
            );
        });
        if s != self.state.settings {
            self.state.settings = s;
            self.dirty = true;
        }
    }

    fn settings(&mut self, ui: &mut egui::Ui, pal: &Palette, _actions: &mut Vec<Action>) {
        let mut s = self.state.settings.clone();

        section(ui, pal, "Engine", |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Encoder").size(11.5).color(pal.ink4));
                egui::ComboBox::from_id_salt("encoder_mode")
                    .selected_text(s.encoder_mode.label())
                    .width(180.0)
                    .show_ui(ui, |ui| {
                        for m in EncoderMode::all() {
                            ui.selectable_value(&mut s.encoder_mode, m, m.label());
                        }
                    });
                ui.add_space(12.0);
                ui.label(RichText::new("Speed").size(11.5).color(pal.ink4));
                egui::ComboBox::from_id_salt("preset")
                    .selected_text(s.preset.label())
                    .width(140.0)
                    .show_ui(ui, |ui| {
                        for p in Preset::all() {
                            ui.selectable_value(&mut s.preset, p, p.label());
                        }
                    });
                ui.add_space(12.0);
                ui.label(RichText::new("Threads").size(11.5).color(pal.ink4));
                ui.add(egui::DragValue::new(&mut s.cpu_threads).range(0..=128));
                ui.label(RichText::new("0 = all cores").size(10.5).color(pal.ink5));
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("FFmpeg").size(11.5).color(pal.ink4));
                ui.add(
                    egui::TextEdit::singleline(&mut s.ffmpeg_path)
                        .desired_width(320.0)
                        .font(egui::TextStyle::Monospace),
                );
                ui.label(RichText::new("FFprobe").size(11.5).color(pal.ink4));
                ui.add(
                    egui::TextEdit::singleline(&mut s.ffprobe_path)
                        .desired_width(320.0)
                        .font(egui::TextStyle::Monospace),
                );
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("Check again").clicked() {
                    self.check_engine(&s, ui.ctx());
                    self.toast(if self.caps.ffmpeg {
                        format!("Found FFmpeg {}", self.caps.ffmpeg_version)
                    } else {
                        "FFmpeg was not found at that path".into()
                    });
                }
                ui.label(
                    RichText::new(format!(
                        "{} · {}",
                        if self.caps.ffmpeg { "FFmpeg found" } else { "FFmpeg missing" },
                        if self.caps.ffprobe { "FFprobe found" } else { "FFprobe missing" }
                    ))
                    .size(11.0)
                    .color(if self.caps.ffmpeg && self.caps.ffprobe { pal.ok } else { pal.bad }),
                );
            });
        });

        ui.add_space(12.0);
        section(ui, pal, "Queue", |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Jobs at once").size(11.5).color(pal.ink4));
                ui.add(egui::DragValue::new(&mut s.max_concurrent).range(1..=8));
            });
            ui.label(
                RichText::new("Quarantine: replaced originals stay there until you clear them; nothing is purged on a timer.")
                    .size(10.5)
                    .color(pal.ink4),
            );
            ui.add_space(6.0);
            ui.checkbox(
                &mut s.dry_run,
                RichText::new("Rehearsal mode — encode and verify, but never replace an original").size(12.5),
            );
            ui.horizontal(|ui| {
                ui.label(RichText::new("Keep free on this disk").size(11.5).color(pal.ink4));
                ui.add(
                    egui::DragValue::new(&mut s.min_free_gb)
                        .range(0..=10_000)
                        .suffix(" GB"),
                );
                ui.label(
                    RichText::new("No encode starts with less than this left.")
                        .size(10.5)
                        .color(pal.ink4),
                );
            });
        });

        ui.add_space(12.0);
        section(ui, pal, "Verification", |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Duration may differ by").size(11.5).color(pal.ink4));
                ui.add(
                    egui::DragValue::new(&mut s.verify_duration_tolerance_percent)
                        .speed(0.05)
                        .range(0.0..=20.0)
                        .suffix(" %"),
                );
            });
            ui.checkbox(&mut s.verify_require_audio, RichText::new("Keep every audio track").size(12.5));
            ui.checkbox(&mut s.verify_require_size_reduction, RichText::new("The output must be smaller").size(12.5));
            ui.checkbox(&mut s.verify_full_decode, RichText::new("Decode the whole output before replacing").size(12.5));
            ui.horizontal(|ui| {
                ui.checkbox(&mut s.verify_ssim_enabled, RichText::new("Compare photos (SSIM)").size(12.5));
                ui.add(
                    egui::DragValue::new(&mut s.verify_ssim)
                        .speed(0.005)
                        .range(0.5..=1.0),
                );
            });
            ui.checkbox(
                &mut s.verify_vmaf_enabled,
                RichText::new("Score video quality with VMAF (needs libvmaf)").size(12.5),
            );
        });

        ui.add_space(12.0);
        section(ui, pal, "Scanning", |ui| {
            ui.checkbox(
                &mut s.hdr_exclude,
                RichText::new("Also skip HDR files for profiles that would keep them (AV1, Remux)")
                    .size(12.5),
            );
            ui.horizontal(|ui| {
                ui.label(RichText::new("Files must be untouched for").size(11.5).color(pal.ink4));
                ui.label(
                    RichText::new("2 minutes before a scan takes them")
                        .size(11.5)
                        .color(pal.ink),
                );
            });
        });

        ui.add_space(12.0);
        section(ui, pal, "About", |ui| {
            ui.label(
                RichText::new("Optimisarr Desktop — a native build of the Optimisarr idea: scan a library, encode with FFmpeg, verify every gate, and only then replace the original. It runs on your computer without Docker, and paired machines can share the work. Free software under the GNU GPL, version 3, like the project it follows.")
                    .size(11.5)
                    .color(pal.ink4),
            );
        });

        if s != self.state.settings {
            self.state.settings = s;
            self.dirty = true;
        }
    }

    // ── modals ───────────────────────────────────────────────────────────────

    fn modals(&mut self, ctx: &egui::Context, pal: &Palette) {
        if let Some(mut draft) = self.draft.take() {
            let mut open = true;
            let mut submit = false;
            let mut cancelled = false;
            egui::Window::new("Add a library")
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.set_width(460.0);
                    ui.label(RichText::new("Name").size(11.5).color(pal.ink4));
                    ui.add(
                        egui::TextEdit::singleline(&mut draft.name)
                            .hint_text(hint(pal, "Films, Music, Photos…"))
                            .desired_width(f32::INFINITY),
                    );
                    ui.add_space(6.0);
                    ui.label(RichText::new("Folder").size(11.5).color(pal.ink4));
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut draft.path)
                                .hint_text(hint(pal, if cfg!(windows) { "D:\\Media\\Films" } else { "/home/you/Films" }))
                                .desired_width(300.0)
                                .font(egui::TextStyle::Monospace),
                        );
                        if ui.button("Browse…").clicked() {
                            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                                draft.path = dir.to_string_lossy().to_string();
                                if draft.name.trim().is_empty() {
                                    draft.name = dir
                                        .file_name()
                                        .map(|s| s.to_string_lossy().to_string())
                                        .unwrap_or_default();
                                }
                            }
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Holds").size(11.5).color(pal.ink4));
                        egui::ComboBox::from_id_salt("draft_kind")
                            .selected_text(draft.kind.label())
                            .width(130.0)
                            .show_ui(ui, |ui| {
                                for k in MediaKind::all() {
                                    ui.selectable_value(&mut draft.kind, k, k.label());
                                }
                            });
                        ui.add_space(10.0);
                        ui.label(RichText::new("Minimum size").size(11.5).color(pal.ink4));
                        ui.add(
                            egui::DragValue::new(&mut draft.min_size_mb)
                                .speed(10.0)
                                .range(0.0..=100_000.0)
                                .suffix(" MB"),
                        );
                    });
                    ui.add_space(6.0);
                    if draft.kind.has_profiles() {
                        ui.label(RichText::new("Profile").size(11.5).color(pal.ink4));
                        egui::ComboBox::from_id_salt("draft_profile")
                            .selected_text(RichText::new(draft.profile.label()).size(12.0))
                            .width(240.0)
                            .show_ui(ui, |ui| {
                                for p in Profile::all() {
                                    ui.selectable_value(&mut draft.profile, p, p.label());
                                }
                            });
                    } else {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Target").size(11.5).color(pal.ink4));
                            pill(
                                ui,
                                pal,
                                &draft.kind.target_label(draft.profile),
                                pal.accent,
                                pal.accent_soft,
                            );
                        });
                    }
                    ui.label(
                        RichText::new(draft.kind.target_blurb(draft.profile))
                            .size(10.5)
                            .color(pal.ink4),
                    );
                    ui.add_space(6.0);
                    ui.checkbox(
                        &mut draft.auto_optimise,
                        RichText::new("Optimise automatically after a scan").size(12.0),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Add library").size(12.5).color(pal.on_accent),
                                )
                                .fill(pal.accent_fill)
                                .corner_radius(8),
                            )
                            .clicked()
                        {
                            submit = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancelled = true;
                        }
                    });
                });
            if submit {
                let path = std::path::Path::new(draft.path.trim());
                if draft.path.trim().is_empty() || !path.exists() {
                    self.toast("That folder does not exist");
                    self.draft = Some(draft);
                } else {
                    let id = self.state.alloc_id();
                    let name = if draft.name.trim().is_empty() {
                        path.file_name()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_else(|| "Library".into())
                    } else {
                        draft.name.trim().to_string()
                    };
                    let lib = Library {
                        id,
                        name,
                        path: draft.path.trim().to_string(),
                        kind: draft.kind,
                        profile: draft.profile,
                        enabled: true,
                        auto_optimise: draft.auto_optimise,
                        min_size_mb: draft.min_size_mb,
                        reencode_lossy_images: false,
                        reencode_lossy_audio: false,
                        settle_seconds: 120,
                        is_demo: false,
                        last_scan: None,
                        last_error: String::new(),
                        placement: Placement::Anywhere,
                    };
                    self.state.libraries.push(lib);
                    self.dirty = true;
                    self.start_scan(id, false);
                }
            } else if open && !cancelled {
                self.draft = Some(draft);
            }
        }

        if let Some(confirm) = self.confirm.take() {
            let (title, body, ok) = match confirm {
                Confirm::RemoveLibrary(id) => {
                    let name = self
                        .state
                        .libraries
                        .iter()
                        .find(|l| l.id == id)
                        .map(|l| l.name.clone())
                        .unwrap_or_else(|| "this library".into());
                    (
                        "Remove this library?".to_string(),
                        format!("{name} will be forgotten. No file on disk is deleted, and its inventory rows go away."),
                        "Remove".to_string(),
                    )
                }
                Confirm::Revoke(id) => {
                    let view = self.host.view();
                    let name = view
                        .workers
                        .iter()
                        .find(|w| w.id == id)
                        .map(|w| w.name.clone())
                        .unwrap_or_else(|| "This machine".into());
                    (
                        "Disconnect this machine?".to_string(),
                        format!("{name} can no longer reach this computer. Any film it is working on goes back in the queue. It can join again with a new code."),
                        "Disconnect".to_string(),
                    )
                }
                Confirm::Leave => (
                    "Stop helping the other computer?".to_string(),
                    "Any film being worked on here is handed back. You can join again with a new code.".to_string(),
                    "Leave".to_string(),
                ),
                Confirm::ClearQuarantine => (
                    "Clear the quarantine?".to_string(),
                    format!(
                        "{} originals will be deleted from disk. This cannot be undone.",
                        self.state.quarantine.len()
                    ),
                    "Delete them".to_string(),
                ),
            };
            let mut open = true;
            let mut confirmed = false;
            let mut cancelled = false;
            egui::Window::new(title.clone())
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.set_width(380.0);
                    ui.label(RichText::new(body).size(12.0).color(pal.ink3));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add(
                                egui::Button::new(RichText::new(&ok).size(12.0).color(pal.on_accent))
                                    .fill(pal.bad)
                                    .corner_radius(8),
                            )
                            .clicked()
                        {
                            confirmed = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancelled = true;
                        }
                    });
                });
            if confirmed {
                match confirm {
                    Confirm::RemoveLibrary(id) => {
                        self.state.libraries.retain(|l| l.id != id);
                        self.state.inventory.retain(|i| i.library_id != id);
                        self.toast("Library removed — no files were deleted");
                    }
                    Confirm::Revoke(id) => {
                        self.host.revoke(id);
                        self.toast("Disconnected — it needs a new code to come back");
                    }
                    Confirm::Leave => {
                        self.helper.leave();
                        self.toast("This computer no longer helps the other one");
                    }
                    Confirm::ClearQuarantine => {
                        for entry in self.state.quarantine.iter() {
                            let _ = std::fs::remove_file(&entry.stored);
                        }
                        self.state.quarantine.clear();
                        self.toast("Quarantine cleared");
                    }
                }
                self.dirty = true;
            } else if open && !cancelled {
                self.confirm = Some(confirm);
            }
        }
    }

    fn toast_ui(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some((text, at)) = self.toast.clone() else {
            return;
        };
        if at.elapsed() > Duration::from_secs(6) {
            self.toast = None;
            return;
        }
        egui::TopBottomPanel::bottom("toast")
            .frame(
                egui::Frame::NONE
                    .fill(pal.sunken)
                    .inner_margin(Margin::symmetric(18, 8)),
            )
            .show(ctx, |ui| {
                ui.label(RichText::new(text).size(11.5).color(pal.ink3));
            });
        ctx.request_repaint_after(Duration::from_millis(200));
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_scans();
        self.drain_proof();
        self.drain_jobs();
        self.tick(ctx);

        if self.live && self.dirty && self.last_save.elapsed() > Duration::from_millis(700) {
            model::save(&self.state);
            self.dirty = false;
            self.last_save = Instant::now();
        }

        let pal = self.palette();
        let mut actions: Vec<Action> = Vec::new();

        egui::SidePanel::left("nav")
            .exact_width(214.0)
            .resizable(false)
            .frame(
                egui::Frame::NONE
                    .fill(pal.panel)
                    .inner_margin(Margin::symmetric(12, 16)),
            )
            .show(ctx, |ui| {
                self.sidebar(ui, &pal, &mut actions);
            });

        egui::TopBottomPanel::top("head")
            .frame(
                egui::Frame::NONE
                    .fill(pal.ground)
                    .inner_margin(Margin::symmetric(22, 14)),
            )
            .show(ctx, |ui| {
                self.header(ui, &pal, &mut actions);
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(pal.ground)
                    .inner_margin(Margin::symmetric(22, 6)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add_space(6.0);
                        match self.page {
                            Page::Dashboard => self.dashboard(ui, &pal, &mut actions),
                            Page::Libraries => self.libraries(ui, &pal, &mut actions),
                            Page::Inventory => self.inventory(ui, &pal, &mut actions),
                            Page::Queue => self.queue(ui, &pal, &mut actions),
                            Page::Workers => self.workers(ui, &pal, &mut actions),
                            Page::Quarantine => self.quarantine(ui, &pal, &mut actions),
                            Page::Schedule => self.schedule(ui, &pal, &mut actions),
                            Page::Settings => self.settings(ui, &pal, &mut actions),
                        }
                        ui.add_space(24.0);
                    });
            });

        for action in actions {
            self.apply(action, ctx);
        }

        self.toast_ui(ctx, &pal);
        self.modals(ctx, &pal);
        self.screenshot_step(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if !self.live {
            return;
        }
        // Stop the encoders, tell the other machine its film is free again, and let a
        // replacement that is half way through reach its end.
        crate::proc::shut_down(Duration::from_secs(3));
        self.helper.close(Duration::from_secs(4));
        self.host.close();
        jobs::wait_for_moves(Duration::from_secs(120));
        std::thread::sleep(Duration::from_millis(50));
        self.drain_jobs();
        model::save(&self.state);
    }
}

    // ── small building blocks ────────────────────────────────────────────────

fn section(
    ui: &mut egui::Ui,
    pal: &Palette,
    title: &str,
    add: impl FnOnce(&mut egui::Ui),
) {
        ui.label(RichText::new(title).size(12.5).strong().color(pal.ink2));
        ui.add_space(6.0);
        egui::Frame::NONE
            .fill(pal.panel)
            .corner_radius(14)
            .stroke(Stroke::new(1.0_f32, pal.divide))
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                add(ui);
            });
    }

fn stat(ui: &mut egui::Ui, pal: &Palette, label: &str, value: &str) {
        // Never wrap: squeezed into a corner of the card, a label would otherwise break
        // between every letter and read as a column of single characters.
        ui.vertical(|ui| {
            ui.add(egui::Label::new(RichText::new(value).size(20.0).strong().color(pal.ink)).wrap_mode(egui::TextWrapMode::Extend));
            ui.add(egui::Label::new(RichText::new(label).size(9.5).color(pal.ink4)).wrap_mode(egui::TextWrapMode::Extend));
        });
    }

fn stat_card(ui: &mut egui::Ui, pal: &Palette, label: &str, value: &str, sub: &str) {
        let w = (ui.available_width() - 30.0) / 4.0;
        egui::Frame::NONE
            .fill(pal.panel)
            .corner_radius(12)
            .stroke(Stroke::new(1.0_f32, pal.divide))
            .inner_margin(Margin::same(14))
            .show(ui, |ui| {
                ui.set_width(w.max(120.0));
                ui.label(RichText::new(label.to_uppercase()).size(9.5).color(pal.ink4));
                ui.add_space(2.0);
                ui.label(RichText::new(value).size(21.0).strong().color(pal.ink));
                ui.label(RichText::new(sub).size(10.5).color(pal.ink4));
            });
    }

fn pill(ui: &mut egui::Ui, _pal: &Palette, text: &str, fg: Color32, bg: Color32) {
        egui::Frame::NONE
            .fill(bg)
            .corner_radius(6)
            .inner_margin(Margin::symmetric(7, 2))
            .show(ui, |ui| {
                // A pill is one word; letting it extend means the row wraps instead of
                // squeezing the last pill into an unreadable stump.
                ui.add(egui::Label::new(RichText::new(text).size(10.5).color(fg)).wrap_mode(egui::TextWrapMode::Extend));
            });
    }

fn notice(ui: &mut egui::Ui, pal: &Palette, text: &str) {
        egui::Frame::NONE
            .fill(pal.warn_soft)
            .corner_radius(10)
            .stroke(Stroke::new(1.0_f32, pal.warn))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.label(RichText::new(text).size(11.5).color(pal.warn));
            });
    }

fn empty(ui: &mut egui::Ui, pal: &Palette, title: &str, body: &str) {
        egui::Frame::NONE
            .fill(pal.panel)
            .corner_radius(14)
            .stroke(Stroke::new(1.0_f32, pal.divide))
            .inner_margin(Margin::same(28))
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(10.0);
                    ui.label(RichText::new(title).size(15.0).strong().color(pal.ink));
                    ui.add_space(4.0);
                    ui.label(RichText::new(body).size(11.5).color(pal.ink4));
                    ui.add_space(10.0);
                });
            });
    }


/// Example text in an empty box, pale enough not to pass for something already typed.
fn hint(pal: &Palette, text: &str) -> RichText {
    RichText::new(text).color(pal.ink5)
}

fn count(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

// ── helpers ───────────────────────────────────────────────────────────────────

fn ellipsize(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Local wall-clock hour, without pulling in a date library.
fn local_hour() -> u32 {
    #[cfg(windows)]
    {
        // GetLocalTime through the C runtime keeps this dependency-free and correct across DST.
        #[repr(C)]
        struct SystemTime {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            milliseconds: u16,
        }
        extern "system" {
            fn GetLocalTime(time: *mut SystemTime);
        }
        let mut t = SystemTime {
            year: 0,
            month: 0,
            day_of_week: 0,
            day: 0,
            hour: 0,
            minute: 0,
            second: 0,
            milliseconds: 0,
        };
        unsafe {
            GetLocalTime(&mut t);
        }
        t.hour as u32
    }
    #[cfg(not(windows))]
    {
        // `date +%H` knows the time zone and every Unix has it. Asked for on every frame, so
        // the answer is kept for a few seconds.
        use std::sync::atomic::AtomicI64;
        static HOUR: AtomicI64 = AtomicI64::new(12);
        static ASKED: AtomicI64 = AtomicI64::new(0);
        let now = now_secs();
        if now - ASKED.load(Ordering::Relaxed) >= 20 {
            ASKED.store(now, Ordering::Relaxed);
            let hour = std::process::Command::new("date")
                .arg("+%H")
                .output()
                .ok()
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .and_then(|s| s.trim().parse::<i64>().ok());
            if let Some(h) = hour {
                HOUR.store(h, Ordering::Relaxed);
            }
        }
        HOUR.load(Ordering::Relaxed) as u32
    }
}
