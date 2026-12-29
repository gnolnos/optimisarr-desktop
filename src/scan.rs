//! Looking at the filesystem: which files a library holds, and what is inside them.

use crate::model::*;
use crate::rules::{self, EngineCaps};
use serde_json::Value;
use std::path::{Path, PathBuf};
use crate::proc::command;
use std::process::Stdio;
use std::sync::mpsc::{channel, Receiver};

pub const VIDEO_EXTS: &[&str] = &[
    "mkv", "mp4", "m4v", "avi", "mov", "wmv", "ts", "m2ts", "mts", "flv", "webm", "mpg", "mpeg",
];
pub const AUDIO_EXTS: &[&str] = &[
    "flac", "mp3", "m4a", "m4b", "aac", "opus", "ogg", "oga", "wav", "wma", "aiff", "aif", "ape",
    "wv", "mka", "dsf", "dff",
];
pub const IMAGE_EXTS: &[&str] = &["jpg", "jpeg", "png", "bmp", "tif", "tiff", "webp", "heic", "avif"];

pub fn accepts(kind: MediaKind, ext: &str) -> bool {
    let set: &[&str] = match kind {
        MediaKind::Video => VIDEO_EXTS,
        MediaKind::Audio => AUDIO_EXTS,
        MediaKind::Image => IMAGE_EXTS,
    };
    set.contains(&ext)
}

pub fn detect_engine(settings: &Settings) -> EngineCaps {
    let mut caps = EngineCaps::default();
    let version = command(&settings.ffmpeg_path)
        .arg("-version")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output();
    if let Ok(out) = version {
        if out.status.success() {
            caps.ffmpeg = true;
            let text = String::from_utf8_lossy(&out.stdout).to_string();
            // "ffmpeg version 8.1.1-essentials_build-www.gyan.dev" -> "8.1.1"
            let raw = text
                .lines()
                .next()
                .unwrap_or("FFmpeg")
                .trim()
                .trim_start_matches("ffmpeg version ")
                .split_whitespace()
                .next()
                .unwrap_or("");
            caps.ffmpeg_version = raw
                .split(['-', '+', ' '])
                .next()
                .unwrap_or(raw)
                .to_string();
        }
    }
    caps.ffprobe = command(&settings.ffprobe_path)
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if caps.ffmpeg {
        if let Ok(out) = command(&settings.ffmpeg_path)
            .args(["-hide_banner", "-encoders"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout).to_string();
            for line in text.lines() {
                let mut parts = line.split_whitespace();
                if let (Some(_flags), Some(name)) = (parts.next(), parts.next()) {
                    // Graphics encoders are listed whether or not the card is there, so those
                    // are added later, by `helper::prove`, once they have really run.
                    if matches!(name, "libx264" | "libx265" | "libsvtav1") {
                        caps.encoders.push(name.to_string());
                    }
                }
            }
        }
    }
    caps
}

fn rate_to_f64(v: &Value) -> f64 {
    v.as_str()
        .and_then(|s| {
            let mut it = s.split('/');
            let num = it.next().and_then(|x| x.parse::<f64>().ok());
            let den = it.next().and_then(|x| x.parse::<f64>().ok());
            match (num, den) {
                (Some(n), Some(d)) if d > 0.0 => Some(n / d),
                (Some(n), None) => Some(n),
                _ => None,
            }
        })
        .unwrap_or(0.0)
}

fn bit_depth_from_pix_fmt(pix: &str) -> u8 {
    let digits: String = pix.chars().rev().take_while(|c| c.is_ascii_digit()).collect();
    let digits: String = digits.chars().rev().collect();
    match digits.parse::<u8>() {
        Ok(d) if d >= 8 => d,
        _ => 8,
    }
}

pub fn probe(settings: &Settings, path: &str) -> Option<Probe> {
    let out = command(&settings.ffprobe_path)
        .args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ])
        .arg(path)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let json: Value = serde_json::from_slice(&out.stdout).ok()?;
    let mut p = Probe::default();

    if let Some(fmt) = json.get("format") {
        p.container = fmt
            .get("format_name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        p.duration_s = fmt
            .get("duration")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0);
        p.bit_rate = fmt
            .get("bit_rate")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
    }

    if let Some(streams) = json.get("streams").and_then(|v| v.as_array()) {
        let mut audio: Vec<String> = Vec::new();
        for s in streams {
            let kind = s.get("codec_type").and_then(|v| v.as_str()).unwrap_or("");
            match kind {
                "video" => {
                    if p.width > 0 {
                        continue; // cover art or second video track
                    }
                    p.video_codec = s
                        .get("codec_name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    p.width = s.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                    p.height = s.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                    p.pix_fmt = s
                        .get("pix_fmt")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    p.bit_depth = bit_depth_from_pix_fmt(&p.pix_fmt);
                    if let Some(raw) = s
                        .get("bits_per_raw_sample")
                        .and_then(|v| v.as_str())
                        .and_then(|x| x.parse::<u8>().ok())
                    {
                        if raw > 0 {
                            p.bit_depth = raw;
                        }
                    }
                    p.fps = rate_to_f64(s.get("avg_frame_rate").unwrap_or(&Value::Null));
                    if let Some(br) = s
                        .get("bit_rate")
                        .and_then(|v| v.as_str())
                        .and_then(|x| x.parse::<u64>().ok())
                    {
                        if br > 0 {
                            p.bit_rate = br;
                        }
                    }
                    let transfer = s
                        .get("color_transfer")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    p.hdr = matches!(transfer, "smpte2084" | "arib-std-b67");
                    if p.duration_s <= 0.0 {
                        p.duration_s = s
                            .get("duration")
                            .and_then(|v| v.as_str())
                            .and_then(|x| x.parse::<f64>().ok())
                            .unwrap_or(0.0);
                    }
                }
                "audio" => {
                    if p.audio_streams == 0 {
                        p.channels = s.get("channels").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                    }
                    p.audio_streams += 1;
                    audio.push(
                        s.get("codec_name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    );
                }
                "subtitle" => {
                    p.subtitle_streams += 1;
                    p.subtitle_codecs.push(
                        s.get("codec_name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    );
                }
                _ => {}
            }
        }
        p.audio_codecs = audio.join(",");
    }
    Some(p)
}

pub struct ScanOutcome {
    pub library_id: u64,
    pub items: Vec<MediaItem>,
    pub unsettled: u32,
    pub non_media: u32,
    pub probed: u32,
    pub reused: u32,
    pub error: Option<String>,
}

fn walk(
    root: &Path,
    dir: &Path,
    kind: MediaKind,
    depth: usize,
    settle: i64,
    out: &mut Vec<(PathBuf, u64, i64)>,
    unsettled: &mut u32,
    non_media: &mut u32,
) {
    if depth > 12 || out.len() > 50_000 {
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name == "@eaDir" || name == "#recycle" {
            continue;
        }
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.is_dir() {
            walk(root, &path, kind, depth + 1, settle, out, unsettled, non_media);
            continue;
        }
        let ext = rules::extension(&name);
        if !accepts(kind, &ext) {
            *non_media += 1;
            continue;
        }
        let modified = meta
            .modified()
            .ok()
            .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        if settle > 0 && now_secs() - modified < settle {
            *unsettled += 1;
            continue;
        }
        out.push((path, meta.len(), modified));
    }
}

/// Walk a library, probing files it has not seen at this size and timestamp before.
pub fn scan_library(
    lib: &Library,
    settings: &Settings,
    known: &[MediaItem],
    probe_budget: u32,
) -> ScanOutcome {
    let mut outcome = ScanOutcome {
        library_id: lib.id,
        items: Vec::new(),
        unsettled: 0,
        non_media: 0,
        probed: 0,
        reused: 0,
        error: None,
    };
    let root = PathBuf::from(&lib.path);
    if !root.exists() {
        outcome.error = Some(format!("{} cannot be read", lib.path));
        return outcome;
    }
    let mut found: Vec<(PathBuf, u64, i64)> = Vec::new();
    walk(
        &root,
        &root,
        lib.kind,
        0,
        lib.settle_seconds as i64,
        &mut found,
        &mut outcome.unsettled,
        &mut outcome.non_media,
    );

    let mut cache: std::collections::HashMap<String, (u64, i64, Probe)> =
        std::collections::HashMap::new();
    for item in known {
        if let Some(p) = &item.probe {
            // Looked at by an older version that did not note the kind of subtitles: look again.
            if p.subtitle_codecs.len() < p.subtitle_streams as usize {
                continue;
            }
            cache.insert(item.path.clone(), (item.size, item.modified, p.clone()));
        }
    }

    let mut budget = probe_budget;
    for (path, size, modified) in found {
        let path_str = path.to_string_lossy().to_string();
        let rel = path
            .strip_prefix(&root)
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| path_str.clone());
        let mut item = MediaItem {
            library_id: lib.id,
            path: path_str.clone(),
            rel,
            kind: lib.kind,
            size,
            modified,
            probe: None,
            verdict: Verdict::Unprobed,
            reason: String::new(),
            ignored: false,
            seen_at: now_secs(),
        };
        if let Some((csize, cmod, cprobe)) = cache.get(&path_str) {
            if *csize == size && *cmod == modified {
                item.probe = Some(cprobe.clone());
                outcome.reused += 1;
            }
        }
        if item.probe.is_none() && budget > 0 {
            item.probe = probe(settings, &path_str);
            if item.probe.is_some() {
                budget -= 1;
                outcome.probed += 1;
            }
        }
        outcome.items.push(item);
    }
    outcome
}

pub fn spawn_scan(
    lib: Library,
    settings: Settings,
    known: Vec<MediaItem>,
) -> Receiver<ScanOutcome> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let out = scan_library(&lib, &settings, &known, 400);
        let _ = tx.send(out);
    });
    rx
}


/// Fold a finished scan into the app state: verdicts are recomputed with the library's
/// current profile, so changing a profile re-labels the library on the next scan.
pub fn apply_scan(state: &mut AppState, out: ScanOutcome) {
    let Some(lib) = state
        .libraries
        .iter()
        .find(|l| l.id == out.library_id)
        .cloned()
    else {
        return;
    };
    let settings = state.settings.clone();
    state.inventory.retain(|i| i.library_id != out.library_id);
    let mut items = out.items;
    for item in items.iter_mut() {
        let (verdict, reason) = rules::evaluate(item, &lib, &settings);
        item.verdict = verdict;
        item.reason = reason;
    }
    state.inventory.extend(items);
    if let Some(l) = state.libraries.iter_mut().find(|l| l.id == out.library_id) {
        l.last_scan = Some(now_secs());
        l.last_error = out.error.unwrap_or_default();
    }
}

