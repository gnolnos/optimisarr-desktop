//! Persistent state: libraries, inventory, jobs, quarantine and settings.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum MediaKind {
    Video,
    Audio,
    Image,
}

impl MediaKind {
    pub fn label(self) -> &'static str {
        match self {
            MediaKind::Video => "Film & TV",
            MediaKind::Audio => "Music",
            MediaKind::Image => "Photos",
        }
    }
    pub fn all() -> [MediaKind; 3] {
        [MediaKind::Video, MediaKind::Audio, MediaKind::Image]
    }

    /// What a job in this library actually produces. Video libraries follow the
    /// profile chosen for them; music and photo libraries have one target each
    /// (see `Queue/AudioTarget.cs` and `Queue/ImageTarget.cs` in the original).
    pub fn target_label(self, profile: Profile) -> String {
        match self {
            MediaKind::Video => profile.label().to_string(),
            MediaKind::Audio => "AAC 128 kbps".to_string(),
            MediaKind::Image => "JPEG quality 80".to_string(),
        }
    }

    pub fn target_blurb(self, profile: Profile) -> String {
        match self {
            MediaKind::Video => profile.blurb().to_string(),
            MediaKind::Audio => "Music goes to AAC 128 kbps in m4a. Lossless files are always worth it; lossy ones are only re-encoded when that saves at least 25 %.".to_string(),
            MediaKind::Image => "PNG, TIFF and WebP go to JPEG at quality 80, and must shrink to count. Already-lossy photos stay untouched unless the library allows it.".to_string(),
        }
    }

    /// A profile only shapes video work, so the picker is hidden elsewhere.
    pub fn has_profiles(self) -> bool {
        self == MediaKind::Video
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Profile {
    ConservativeHevc,
    CompatibilityH264,
    ExperimentalAv1,
    ScottsSettings,
    RemuxCleanup,
}

impl Profile {
    pub fn label(self) -> &'static str {
        match self {
            Profile::ConservativeHevc => "Conservative HEVC",
            Profile::CompatibilityH264 => "Compatibility H.264",
            Profile::ExperimentalAv1 => "Experimental AV1",
            Profile::ScottsSettings => "Scott's settings",
            Profile::RemuxCleanup => "Remux / cleanup",
        }
    }
    pub fn blurb(self) -> &'static str {
        match self {
            Profile::ConservativeHevc => "HEVC in MP4 at CRF 24 with AAC 160 kbps — plays on phones, TVs and Apple devices. Films with Blu-ray or DVD picture subtitles become MKV, so no subtitles are lost.",
            Profile::CompatibilityH264 => "H.264 in MP4 at CRF 20 with AAC 160 kbps — maximum compatibility, larger files. Films with picture subtitles become MKV.",
            Profile::ExperimentalAv1 => "AV1 in MKV at CRF 30 — smallest files, needs an AV1-capable FFmpeg build.",
            Profile::ScottsSettings => "HEVC at CRF 24, downmixed stereo AAC 96 kbps, HDR tonemapped to SDR.",
            Profile::RemuxCleanup => "No re-encode: copies the streams into an MKV container.",
        }
    }
    pub fn all() -> [Profile; 5] {
        [
            Profile::ConservativeHevc,
            Profile::CompatibilityH264,
            Profile::ExperimentalAv1,
            Profile::ScottsSettings,
            Profile::RemuxCleanup,
        ]
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum EncoderMode {
    Auto,
    Software,
    Hardware,
}

impl EncoderMode {
    pub fn label(self) -> &'static str {
        match self {
            EncoderMode::Auto => "Auto",
            EncoderMode::Software => "Software (CPU)",
            EncoderMode::Hardware => "Hardware (GPU)",
        }
    }
    pub fn all() -> [EncoderMode; 3] {
        [EncoderMode::Auto, EncoderMode::Software, EncoderMode::Hardware]
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Preset {
    Quick,
    Balanced,
    Efficient,
}

impl Preset {
    pub fn label(self) -> &'static str {
        match self {
            Preset::Quick => "Quick",
            Preset::Balanced => "Balanced",
            Preset::Efficient => "Efficient",
        }
    }
    pub fn all() -> [Preset; 3] {
        [Preset::Quick, Preset::Balanced, Preset::Efficient]
    }
}

/// Where a library's encodes may run. Same four choices, and the same meaning, as the original.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Placement {
    #[default]
    Anywhere,
    LocalOnly,
    PreferWorker,
    WorkerOnly,
}

impl Placement {
    pub fn label(self) -> &'static str {
        match self {
            Placement::Anywhere => "This computer or a worker",
            Placement::LocalOnly => "This computer only",
            Placement::PreferWorker => "A worker first",
            Placement::WorkerOnly => "Workers only",
        }
    }
    pub fn blurb(self) -> &'static str {
        match self {
            Placement::Anywhere => "Whichever is free first takes the next file.",
            Placement::LocalOnly => "These files are never sent to another machine.",
            Placement::PreferWorker => "A file waits up to 10 minutes for a worker before this computer takes it.",
            Placement::WorkerOnly => "This computer never encodes these; they wait until a worker can.",
        }
    }
    pub fn all() -> [Placement; 4] {
        [
            Placement::Anywhere,
            Placement::LocalOnly,
            Placement::PreferWorker,
            Placement::WorkerOnly,
        ]
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub encoder_mode: EncoderMode,
    pub preset: Preset,
    pub max_concurrent: u32,
    pub min_free_gb: u64,
    pub dry_run: bool,
    pub scan_interval_hours: u32,
    pub verify_duration_tolerance_percent: f64,
    pub verify_require_audio: bool,
    pub verify_require_size_reduction: bool,
    pub verify_ssim: f64,
    pub verify_ssim_enabled: bool,
    pub verify_vmaf_enabled: bool,
    pub verify_full_decode: bool,
    pub hdr_exclude: bool,
    pub cpu_threads: u32,
    pub ffmpeg_path: String,
    pub ffprobe_path: String,
    pub schedule_enabled: bool,
    pub schedule_start_hour: u32,
    pub schedule_end_hour: u32,
    /// Let paired machines encode for this computer. Off until the person turns it on.
    pub remote_workers: bool,
    pub worker_port: u16,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            encoder_mode: EncoderMode::Auto,
            preset: Preset::Balanced,
            max_concurrent: 1,
            min_free_gb: 10,
            // The original ships with DryRunMode off; replaced files still go to quarantine first.
            dry_run: false,
            scan_interval_hours: 1,
            verify_duration_tolerance_percent: 1.0,
            verify_require_audio: true,
            verify_require_size_reduction: true,
            verify_ssim: 0.95,
            // VerificationPolicy.ImageQualityGateEnabled = true: the photo gate is on by default.
            verify_ssim_enabled: true,
            verify_vmaf_enabled: false,
            verify_full_decode: true,
            // Extra app-level switch, off by default so each profile's own HDR rule governs.
            hdr_exclude: false,
            cpu_threads: 0,
            ffmpeg_path: "ffmpeg".to_string(),
            ffprobe_path: "ffprobe".to_string(),
            schedule_enabled: false,
            schedule_start_hour: 1,
            schedule_end_hour: 7,
            remote_workers: false,
            worker_port: crate::workers::protocol::DEFAULT_PORT,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Library {
    pub id: u64,
    pub name: String,
    pub path: String,
    pub kind: MediaKind,
    pub profile: Profile,
    pub enabled: bool,
    pub auto_optimise: bool,
    pub min_size_mb: f64,
    pub reencode_lossy_images: bool,
    /// RuleSettings.ReencodeLossyAudio: re-encode MP3/Opus/etc, not just lossless sources.
    #[serde(default)]
    pub reencode_lossy_audio: bool,
    pub settle_seconds: u64,
    pub is_demo: bool,
    pub last_scan: Option<i64>,
    pub last_error: String,
    #[serde(default)]
    pub placement: Placement,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Probe {
    pub duration_s: f64,
    pub width: u32,
    pub height: u32,
    pub video_codec: String,
    pub pix_fmt: String,
    pub bit_rate: u64,
    pub fps: f64,
    pub bit_depth: u8,
    pub hdr: bool,
    pub audio_streams: u32,
    pub audio_codecs: String,
    pub subtitle_streams: u32,
    #[serde(default)]
    pub subtitle_codecs: Vec<String>,
    pub channels: u32,
    pub container: String,
}

impl Probe {
    pub fn resolution(&self) -> String {
        if self.width == 0 || self.height == 0 {
            "—".to_string()
        } else {
            format!("{}×{}", self.width, self.height)
        }
    }
    pub fn bpp(&self) -> f64 {
        if self.width == 0 || self.height == 0 {
            return 0.0;
        }
        self.bit_rate as f64 / (self.width as f64 * self.height as f64)
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    Eligible,
    Skipped,
    Optimised,
    Settling,
    Unprobed,
}

impl Verdict {
    pub fn label(self) -> &'static str {
        match self {
            Verdict::Eligible => "Will optimise",
            Verdict::Skipped => "Left alone",
            Verdict::Optimised => "Optimised",
            Verdict::Settling => "Still copying",
            Verdict::Unprobed => "Not inspected",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct MediaItem {
    pub library_id: u64,
    pub path: String,
    pub rel: String,
    pub kind: MediaKind,
    pub size: u64,
    pub modified: i64,
    pub probe: Option<Probe>,
    pub verdict: Verdict,
    pub reason: String,
    pub ignored: bool,
    pub seen_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum JobState {
    Queued,
    Running,
    Verifying,
    Done,
    Failed,
    Cancelled,
}

impl JobState {
    pub fn label(self) -> &'static str {
        match self {
            JobState::Queued => "Queued",
            JobState::Running => "Encoding",
            JobState::Verifying => "Checking",
            JobState::Done => "Done",
            JobState::Failed => "Failed",
            JobState::Cancelled => "Cancelled",
        }
    }
    pub fn is_active(self) -> bool {
        matches!(self, JobState::Running | JobState::Verifying)
    }
    pub fn is_finished(self) -> bool {
        matches!(self, JobState::Done | JobState::Failed | JobState::Cancelled)
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum CheckStatus {
    Pass,
    Fail,
    Skipped,
}

impl CheckStatus {
    pub fn label(self) -> &'static str {
        match self {
            CheckStatus::Pass => "pass",
            CheckStatus::Fail => "fail",
            CheckStatus::Skipped => "not checked",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Check {
    pub name: String,
    pub status: CheckStatus,
    pub detail: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Job {
    pub id: u64,
    pub library_id: u64,
    pub path: String,
    pub rel: String,
    pub kind: MediaKind,
    pub profile: Profile,
    pub probe: Option<Probe>,
    pub engine: String,
    pub state: JobState,
    pub progress: f32,
    pub speed: String,
    pub fps: String,
    pub eta: String,
    pub source_size: u64,
    pub output_size: u64,
    pub saved: i64,
    pub checks: Vec<Check>,
    pub message: String,
    pub dry_run: bool,
    pub started: Option<i64>,
    pub finished: Option<i64>,
    /// The paired machine doing the encode, or empty when it is this computer.
    #[serde(default)]
    pub worker: String,
    #[serde(default)]
    pub queued_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct QuarantineEntry {
    pub job_id: u64,
    pub original: String,
    pub stored: String,
    pub size: u64,
    pub at: i64,
    pub rel: String,
    /// The optimised copy that took its place; it makes way when the original goes back.
    #[serde(default)]
    pub replaced_by: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Totals {
    pub saved_bytes: i64,
    pub projected_bytes: i64,
    pub replaced: u64,
    pub files_optimised: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AppState {
    pub version: u32,
    pub libraries: Vec<Library>,
    pub inventory: Vec<MediaItem>,
    pub jobs: Vec<Job>,
    pub quarantine: Vec<QuarantineEntry>,
    pub totals: Totals,
    pub settings: Settings,
    pub next_id: u64,
    pub first_run: bool,
    pub dark: bool,
}

/// 2: "Optimise automatically after a scan" now really does something. Earlier versions
/// showed the tick box without acting on it, so it starts off for libraries saved by them.
pub const STATE_VERSION: u32 = 2;

impl Default for AppState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            libraries: Vec::new(),
            inventory: Vec::new(),
            jobs: Vec::new(),
            quarantine: Vec::new(),
            totals: Totals::default(),
            settings: Settings::default(),
            next_id: 1,
            first_run: true,
            dark: false,
        }
    }
}

impl AppState {
    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }
}

pub fn data_dir() -> PathBuf {
    // OPTIMISARR_HOME keeps a whole installation portable: state, work files and
    // quarantine all live under that folder. A check or a test can point it at a
    // scratch folder so it never sees (or changes) the person's real queue.
    if let Some(custom) = std::env::var_os("OPTIMISARR_HOME") {
        let dir = PathBuf::from(custom);
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }
    let base = std::env::var("APPDATA")
        .map(PathBuf::from)
        .ok()
        .or_else(|| std::env::var("XDG_CONFIG_HOME").map(PathBuf::from).ok())
        .or_else(|| {
            std::env::var("HOME")
                .map(|h| PathBuf::from(h).join(".config"))
                .ok()
        })
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("OptimisarrDesktop");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn work_dir() -> PathBuf {
    let dir = data_dir().join("work");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn quarantine_dir() -> PathBuf {
    let dir = data_dir().join("quarantine");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn state_path() -> PathBuf {
    data_dir().join("state.json")
}

pub fn load() -> AppState {
    let path = state_path();
    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Ok(mut state) = serde_json::from_str::<AppState>(&text) {
            if state.version < 2 {
                for lib in state.libraries.iter_mut() {
                    lib.auto_optimise = false;
                }
                state.version = STATE_VERSION;
            }
            return state;
        }
        // Keep the unreadable file rather than overwrite it.
        let _ = std::fs::rename(&path, path.with_extension("json.broken"));
    }
    AppState::default()
}

/// The last reason the state file could not be written, if it could not be written. A full disk
/// or a folder the app may not write to used to fail silently: the window kept working, the work
/// was gone after a restart. The window reads this and says so out loud.
static SAVE_TROUBLE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub fn save(state: &AppState) {
    let trouble = match serde_json::to_string_pretty(state) {
        Ok(text) => {
            let tmp = state_path().with_extension("json.tmp");
            let written = std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, state_path()));
            match written {
                Ok(()) => None,
                Err(e) => Some(format!(
                    "This computer refused to save your settings to {}. Anything you change now is lost when the window closes. The system said: {e}. Free some space, or start the app with OPTIMISARR_HOME pointing at a folder with room.",
                    state_path().display()
                )),
            }
        }
        Err(e) => Some(format!("Your settings could not be prepared for saving: {e}.")),
    };
    if let Ok(mut held) = SAVE_TROUBLE.lock() {
        *held = trouble;
    }
}

/// Why the state file could not be saved, if the last save failed.
pub fn save_trouble() -> Option<String> {
    SAVE_TROUBLE.lock().ok().and_then(|held| held.clone())
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn now_secs() -> i64 {
    now_ms() / 1000
}

pub fn fmt_size(bytes: u64) -> String {
    let b = bytes as f64;
    const K: f64 = 1024.0;
    if b >= K * K * K * K {
        format!("{:.2} TB", b / (K * K * K * K))
    } else if b >= K * K * K {
        format!("{:.2} GB", b / (K * K * K))
    } else if b >= K * K {
        format!("{:.1} MB", b / (K * K))
    } else if b >= K {
        format!("{:.0} KB", b / K)
    } else {
        format!("{b:.0} B")
    }
}

pub fn fmt_duration(secs: f64) -> String {
    if secs <= 0.0 {
        return "—".to_string();
    }
    let total = secs.round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

pub fn fmt_ago(ts: i64) -> String {
    if ts <= 0 {
        return "never".to_string();
    }
    let secs = (now_secs() - ts).max(0);
    if secs < 60 {
        format!("{secs}s ago")
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86400)
    }
}

pub fn file_stem(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}

