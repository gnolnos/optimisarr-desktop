//! Running one job: encode, verify every gate, and only then touch the original.
//!
//! The encode may happen here or on a paired machine. What happens afterwards is the same
//! function either way (`finish`), so a file that came over the network has to pass exactly
//! the checks a local one does, on this computer, before the original moves.

use crate::model::*;
use crate::proc::{self, command, Ended};
use crate::rules;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub enum Update {
    Phase {
        job_id: u64,
        state: JobState,
        message: String,
    },
    Progress {
        job_id: u64,
        progress: f32,
        speed: String,
        fps: String,
        eta: String,
    },
    Checks {
        job_id: u64,
        checks: Vec<Check>,
    },
    /// A paired machine took the job.
    Taken {
        job_id: u64,
        worker: String,
        encoder: String,
    },
    /// A paired machine gave the job back, or went quiet: it waits in the queue again.
    Requeued {
        job_id: u64,
        message: String,
    },
    Finished {
        job_id: u64,
        state: JobState,
        output_size: u64,
        saved: i64,
        message: String,
        checks: Vec<Check>,
        entry: Option<QuarantineEntry>,
        replaced: bool,
        dry_run: bool,
        new_path: String,
    },
}

/// Size and modification time, to notice an original that changed while it was being encoded.
pub type Stamp = (u64, i64);

pub fn stamp(path: &str) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Some((meta.len(), modified.as_millis() as i64))
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct JobSpec {
    pub job: Job,
    pub probe: Probe,
    pub settings: Settings,
    pub encoder: String,
    pub stamp: Option<Stamp>,
}

/// Where updates go: the window's inbox, and a nudge so it is read at once.
#[derive(Clone)]
pub struct Outbox {
    pub tx: Sender<Update>,
    pub ctx: egui::Context,
}

impl Outbox {
    pub fn send(&self, update: Update) {
        let _ = self.tx.send(update);
        self.ctx.request_repaint();
    }

    pub fn ended(&self, spec: &JobSpec, state: JobState, output_size: u64, message: String, checks: Vec<Check>) {
        self.send(Update::Finished {
            job_id: spec.job.id,
            state,
            output_size,
            saved: 0,
            message,
            checks,
            entry: None,
            replaced: false,
            dry_run: spec.settings.dry_run,
            new_path: spec.job.path.clone(),
        });
    }
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' })
        .collect()
}

/// The file this job will leave behind next to (or in place of) the original.
pub fn destination(job: &Job, probe: &Probe) -> PathBuf {
    Path::new(&job.path).with_extension(rules::output_extension(job.kind, job.profile, probe))
}

/// Replacing `film.mkv` with `film.mp4` must never land on somebody else's `film.mp4`.
pub fn destination_taken(job: &Job, probe: &Probe) -> Option<String> {
    let dest = destination(job, probe);
    let original = Path::new(&job.path);
    if dest == original || !dest.exists() {
        return None;
    }
    // "Film.MP4" and "Film.mp4" are the same file on Windows and macOS.
    if let (Ok(a), Ok(b)) = (dest.canonicalize(), original.canonicalize()) {
        if a == b {
            return None;
        }
    }
    let name = dest.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    Some(format!(
        "Another file called {name} is already in that folder, so nothing was replaced. Rename or move it, then try again"
    ))
}

// ── verification ──────────────────────────────────────────────────────────────

/// A decode pass over the whole output: this is what proves the file is playable.
fn decodes_cleanly(settings: &Settings, path: &str) -> Result<(), String> {
    let out = command(&settings.ffmpeg_path)
        .args(["-v", "error", "-xerror", "-nostdin", "-i", path, "-f", "null", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("could not start FFmpeg: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let text = String::from_utf8_lossy(&out.stderr);
        Err(text.lines().take(2).collect::<Vec<_>>().join(" · "))
    }
}

/// Compare two files with one of FFmpeg's own metrics and return what it printed.
fn compare(settings: &Settings, out_path: &str, src_path: &str, metric: &str) -> Result<String, String> {
    let graph = format!("[0:v:0][1:v:0]{metric}");
    let out = command(&settings.ffmpeg_path)
        .args(["-hide_banner", "-nostdin", "-i", out_path, "-i", src_path, "-lavfi", &graph, "-f", "null", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("could not start FFmpeg: {e}"))?;
    Ok(String::from_utf8_lossy(&out.stderr).to_string())
}

fn number_after(text: &str, label: &str) -> Option<f64> {
    let rest = text[text.rfind(label)? + label.len()..].trim_start();
    let end = rest
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

fn check(name: &str, passed: bool, detail: String) -> Check {
    Check {
        name: name.into(),
        status: if passed { CheckStatus::Pass } else { CheckStatus::Fail },
        detail,
    }
}

fn not_checked(name: &str, why: &str) -> Check {
    Check {
        name: name.into(),
        status: CheckStatus::Skipped,
        detail: why.into(),
    }
}

fn verify(spec: &JobSpec, out_path: &str) -> Vec<Check> {
    let mut checks: Vec<Check> = Vec::new();
    let s = &spec.settings;
    let src = &spec.probe;

    if s.verify_full_decode {
        let result = decodes_cleanly(s, out_path);
        let detail = result.clone().err().unwrap_or("read from first frame to last".into());
        checks.push(check("Output decodes cleanly", result.is_ok(), detail));
    }

    let Some(op) = crate::scan::probe(s, out_path) else {
        checks.push(check(
            "Output can be read",
            false,
            "FFprobe could not read the encoded file".into(),
        ));
        return checks;
    };

    if spec.job.kind != MediaKind::Image {
        let drift = if src.duration_s > 0.0 {
            (op.duration_s - src.duration_s).abs() / src.duration_s * 100.0
        } else {
            0.0
        };
        checks.push(check(
            "Duration kept",
            drift <= s.verify_duration_tolerance_percent,
            format!("{drift:.1}% difference (limit {:.1}%)", s.verify_duration_tolerance_percent),
        ));

        if s.verify_require_audio {
            if src.audio_streams == 0 {
                checks.push(not_checked("Audio tracks kept", "the source has no audio"));
            } else {
                checks.push(check(
                    "Audio tracks kept",
                    op.audio_streams >= src.audio_streams,
                    format!("{} of {} tracks", op.audio_streams, src.audio_streams),
                ));
            }
        }
    }

    if spec.job.kind == MediaKind::Video {
        let wanted = rules::spec(spec.job.profile).codec;
        if !wanted.is_empty() {
            checks.push(check(
                "Video is in the chosen format",
                op.video_codec.eq_ignore_ascii_case(wanted),
                format!("{} (wanted {wanted})", op.video_codec),
            ));
        }
        checks.push(check(
            "Picture size unchanged",
            op.width == src.width && op.height == src.height,
            format!("{} -> {}", src.resolution(), op.resolution()),
        ));
        if src.subtitle_streams > 0 {
            checks.push(check(
                "Subtitles kept",
                op.subtitle_streams >= src.subtitle_streams,
                format!("{} of {} tracks", op.subtitle_streams, src.subtitle_streams),
            ));
        }
    }

    let out_size = std::fs::metadata(out_path).map(|m| m.len()).unwrap_or(0);
    if s.verify_require_size_reduction {
        checks.push(check(
            "Smaller than the original",
            out_size < spec.job.source_size,
            format!("{} -> {}", fmt_size(spec.job.source_size), fmt_size(out_size)),
        ));
    }

    if spec.job.kind == MediaKind::Image && s.verify_ssim_enabled {
        let name = "Picture similarity (SSIM)";
        checks.push(
            match compare(s, out_path, &spec.job.path, "ssim").map(|t| number_after(&t, "All:")) {
                Ok(Some(v)) => check(name, v >= s.verify_ssim, format!("{v:.4} (limit {:.2})", s.verify_ssim)),
                Ok(None) => not_checked(name, "SSIM could not be read from FFmpeg"),
                Err(e) => not_checked(name, &e),
            },
        );
    }

    if spec.job.kind == MediaKind::Video && s.verify_vmaf_enabled {
        let name = "Visual quality (VMAF)";
        checks.push(
            match compare(s, out_path, &spec.job.path, "libvmaf").map(|t| number_after(&t, "VMAF score:")) {
                Ok(Some(v)) => check(name, v >= 93.0, format!("{v:.2} (target 93)")),
                Ok(None) => not_checked(name, "this FFmpeg could not give a VMAF score"),
                Err(e) => not_checked(name, &e),
            },
        );
    }

    checks
}

pub fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(parent) = to.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(_) => {
            // Another disk. Copy under a temporary name first, so a full disk or a pulled cable
            // never leaves half a film under the real name.
            let mut name = to.file_name().unwrap_or_default().to_os_string();
            name.push(".part");
            let part = to.with_file_name(name);
            let copied = std::fs::copy(from, &part).and_then(|_| std::fs::rename(&part, to));
            if let Err(e) = copied {
                let _ = std::fs::remove_file(&part);
                return Err(e);
            }
            std::fs::remove_file(from)
        }
    }
}

static MOVES: AtomicUsize = AtomicUsize::new(0);

/// Held while an original and its replacement change places. The app waits for it when closing,
/// so a film is never left with neither of the two in its folder.
struct Moving;
impl Moving {
    fn new() -> Self {
        MOVES.fetch_add(1, Ordering::SeqCst);
        Moving
    }
}
impl Drop for Moving {
    fn drop(&mut self) {
        MOVES.fetch_sub(1, Ordering::SeqCst);
    }
}

pub fn wait_for_moves(wait: Duration) {
    let until = Instant::now() + wait;
    while MOVES.load(Ordering::SeqCst) > 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(40));
    }
}

/// What an original is called while it sits in quarantine.
pub fn quarantine_name(job: &Job) -> String {
    format!("{}_{}", job.id, sanitize(&file_stem(&job.path)))
}

/// Put a quarantined original back. The optimised copy steps aside first and is only deleted
/// once the original is in its place.
pub fn put_back(entry: &QuarantineEntry) -> Result<(), String> {
    let _moving = Moving::new();
    let (original, stored) = (Path::new(&entry.original), Path::new(&entry.stored));
    if !stored.exists() {
        return Err("That file is no longer in quarantine".into());
    }
    let copy = Path::new(&entry.replaced_by);
    let mut aside = None;
    if !entry.replaced_by.is_empty() && copy.exists() {
        let mut name = copy.file_name().unwrap_or_default().to_os_string();
        name.push(".going-away");
        let to = copy.with_file_name(name);
        std::fs::rename(copy, &to).map_err(|e| format!("The optimised copy could not be moved aside: {e}"))?;
        aside = Some(to);
    }
    let result = if original.exists() {
        Err("Another file already has that name, so nothing was changed".to_string())
    } else {
        move_file(stored, original).map_err(|e| format!("Could not put it back: {e}"))
    };
    if let Some(aside) = aside {
        let _ = match result {
            Ok(()) => std::fs::remove_file(&aside),
            Err(_) => std::fs::rename(&aside, copy),
        };
    }
    result
}

/// Check an encoded file and, if every gate passes, put it in the original's place.
pub fn finish(spec: &JobSpec, out_path: &Path, cancel: &AtomicBool, out: &Outbox) {
    let id = spec.job.id;
    let discard = |state, size, message: String, checks| {
        let _ = std::fs::remove_file(out_path);
        out.ended(spec, state, size, message, checks);
    };

    out.send(Update::Phase {
        job_id: id,
        state: JobState::Verifying,
        message: "Checking the output against the gates".into(),
    });
    let checks = verify(spec, &out_path.to_string_lossy());
    out.send(Update::Checks {
        job_id: id,
        checks: checks.clone(),
    });

    let out_size = std::fs::metadata(out_path).map(|m| m.len()).unwrap_or(0);
    if cancel.load(Ordering::SeqCst) || proc::SHUTDOWN.load(Ordering::SeqCst) {
        return discard(
            JobState::Cancelled,
            0,
            "Stopped by you — the original was never touched".into(),
            checks,
        );
    }
    if let Some(bad) = checks.iter().find(|c| c.status == CheckStatus::Fail) {
        let message = format!(
            "{} failed: {} — the original was left in place",
            bad.name, bad.detail
        );
        return discard(JobState::Failed, out_size, message, checks);
    }

    let saving = spec.job.source_size as i64 - out_size as i64;
    if spec.settings.dry_run {
        // Keep the evidence, drop the file: a rehearsal must not fill the disk.
        let _ = std::fs::remove_file(out_path);
        out.send(Update::Finished {
            job_id: id,
            state: JobState::Done,
            output_size: out_size,
            saved: saving,
            message: format!(
                "Rehearsal: every check passed and it would have saved {} — the original was not touched",
                fmt_size(saving.max(0) as u64)
            ),
            checks,
            entry: None,
            replaced: false,
            dry_run: true,
            new_path: spec.job.path.clone(),
        });
        return;
    }

    if spec.stamp.is_some() && spec.stamp != stamp(&spec.job.path) {
        let why = "The original changed while it was being encoded, so it was left alone";
        return discard(JobState::Failed, out_size, why.into(), checks);
    }
    if let Some(why) = destination_taken(&spec.job, &spec.probe) {
        return discard(JobState::Failed, out_size, why, checks);
    }

    // Quarantine first: the original is only ever moved, never deleted.
    let _moving = Moving::new();
    let original = PathBuf::from(&spec.job.path);
    let new_dest = destination(&spec.job, &spec.probe);
    let kept_name = quarantine_name(&spec.job);
    let mut stored = quarantine_dir().join(&kept_name);
    let mut n = 1;
    while stored.exists() {
        n += 1;
        stored = quarantine_dir().join(format!("{n}-{kept_name}"));
    }
    if let Err(e) = move_file(&original, &stored) {
        let message = format!("Could not move the original to quarantine: {e}");
        return discard(JobState::Failed, out_size, message, checks);
    }
    if let Err(e) = move_file(out_path, &new_dest) {
        // Put the original back exactly where it was.
        let message = match move_file(&stored, &original) {
            Ok(()) => format!("Could not place the optimised file: {e} — the original is back in place"),
            Err(back) => format!(
                "Could not place the optimised file: {e}. The original is safe in the quarantine folder but could not be moved back: {back}"
            ),
        };
        return discard(JobState::Failed, out_size, message, checks);
    }

    out.send(Update::Finished {
        job_id: id,
        state: JobState::Done,
        output_size: out_size,
        saved: saving,
        message: if saving >= 0 {
            format!("Replaced — {} saved, original kept in quarantine", fmt_size(saving as u64))
        } else {
            "Replaced — original kept in quarantine".into()
        },
        checks,
        entry: Some(QuarantineEntry {
            job_id: id,
            original: spec.job.path.clone(),
            stored: stored.to_string_lossy().to_string(),
            size: spec.job.source_size,
            at: now_secs(),
            rel: spec.job.rel.clone(),
            replaced_by: new_dest.to_string_lossy().to_string(),
        }),
        replaced: true,
        dry_run: false,
        new_path: new_dest.to_string_lossy().to_string(),
    });
}

/// Where a job's encoded file waits while it is checked.
pub fn work_file(job: &Job, probe: &Probe) -> PathBuf {
    let stem = Path::new(&job.path)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "output".into());
    work_dir().join(format!(
        "{}_{}.{}",
        job.id,
        sanitize(&stem),
        rules::output_extension(job.kind, job.profile, probe)
    ))
}

pub fn time_left(progress: f64, duration: f64, speed: f64) -> String {
    if speed > 0.02 {
        format!("{} left", fmt_duration((1.0 - progress) * duration / speed))
    } else {
        String::new()
    }
}

/// Encode on this computer.
pub fn spawn(mut spec: JobSpec, out: Outbox, cancel: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let id = spec.job.id;
        spec.stamp = stamp(&spec.job.path);
        let gone = match spec.stamp {
            None => Some("The original is no longer there. Scan the library again".to_string()),
            Some((size, _)) if size != spec.job.source_size => {
                Some("The file has changed since the last scan. Scan the library again".to_string())
            }
            Some(_) => destination_taken(&spec.job, &spec.probe),
        };
        if let Some(why) = gone {
            return out.ended(&spec, JobState::Failed, 0, why, vec![]);
        }
        let floor = spec.settings.min_free_gb * 1024 * 1024 * 1024;
        if let Some(free) = proc::free_bytes(&work_dir()) {
            if free < floor {
                let why = format!(
                    "Only {} is free on this disk and the limit is {}. Free some space, or lower the limit in Settings",
                    fmt_size(free),
                    fmt_size(floor)
                );
                return out.ended(&spec, JobState::Failed, 0, why, vec![]);
            }
        }

        let out_path = work_file(&spec.job, &spec.probe);
        let args = rules::build_args(
            &spec.job,
            &spec.probe,
            &spec.settings,
            &out_path.to_string_lossy(),
            &spec.encoder,
        );
        let label = if spec.job.kind == MediaKind::Video {
            spec.encoder.clone()
        } else {
            rules::encoder_label(spec.job.kind, spec.job.profile)
        };
        out.send(Update::Phase {
            job_id: id,
            state: JobState::Running,
            message: format!("Encoding with {label}"),
        });

        let duration = spec.probe.duration_s.max(0.01);
        let mut last_sent = Instant::now();
        let ended = proc::encode(&spec.settings.ffmpeg_path, &args, &cancel, None, |p| {
            if last_sent.elapsed() < Duration::from_millis(180) {
                return;
            }
            last_sent = Instant::now();
            let progress = (p.seconds / duration).clamp(0.0, 0.999);
            let speed = p.speed.trim_end_matches('x').parse::<f64>().unwrap_or(0.0);
            out.send(Update::Progress {
                job_id: id,
                progress: progress as f32,
                speed: p.speed.clone(),
                fps: p.fps.clone(),
                eta: time_left(progress, duration, speed),
            });
        });
        match ended {
            Ended::Ok => finish(&spec, &out_path, &cancel, &out),
            Ended::Stopped | Ended::TooBig(_) => {
                let _ = std::fs::remove_file(&out_path);
                let why = "Stopped by you — the original was never touched".to_string();
                out.ended(&spec, JobState::Cancelled, 0, why, vec![]);
            }
            Ended::Failed(text) => {
                let _ = std::fs::remove_file(&out_path);
                let last = text.lines().last().unwrap_or("FFmpeg stopped").to_string();
                out.ended(&spec, JobState::Failed, 0, last, vec![]);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metric_lines_are_read_from_ffmpeg_output() {
        assert_eq!(number_after("x SSIM Y:0.9 All:0.995412 (23.4)", "All:"), Some(0.995412));
        assert_eq!(number_after("[lib] VMAF score: 96.51\n", "VMAF score:"), Some(96.51));
        assert_eq!(number_after("nothing", "All:"), None);
    }

    #[test]
    fn a_neighbour_with_the_new_name_is_never_overwritten() {
        let dir = std::env::temp_dir().join(format!("optimisarr-neighbour-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let film = dir.join("film.mkv");
        std::fs::write(&film, b"a").unwrap();
        let job: Job = serde_json::from_value(serde_json::json!({
            "id": 1, "library_id": 1, "path": film.to_string_lossy(), "rel": "film.mkv", "kind": "Video",
            "profile": "ConservativeHevc", "probe": null, "engine": "", "state": "Queued", "progress": 0.0,
            "speed": "", "fps": "", "eta": "", "source_size": 1, "output_size": 0, "saved": 0, "checks": [],
            "message": "", "dry_run": false, "started": null, "finished": null
        }))
        .unwrap();
        let probe = Probe::default();
        assert_eq!(destination(&job, &probe), dir.join("film.mp4"));
        assert!(destination_taken(&job, &probe).is_none());
        std::fs::write(dir.join("film.mp4"), b"someone else's").unwrap();
        assert!(destination_taken(&job, &probe).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
