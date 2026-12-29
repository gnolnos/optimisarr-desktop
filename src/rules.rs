//! The original's decision rules, re-derived from its own source (see MECHANICS.md).

use crate::model::*;

pub const DEFAULT_MIN_SIZE_MB: f64 = 200.0;
pub const HEVC_FLOOR: f64 = 1.0;
pub const H264_FLOOR: f64 = 2.0;
pub const AUDIO_MIN_BYTES: u64 = 4 * 1024 * 1024;
pub const IMAGE_MIN_BYTES: u64 = 200 * 1024;
pub const IMAGE_QUALITY: u32 = 80;
pub const AUDIO_BITRATE_KBPS: u32 = 128;
pub const VIDEO_AUDIO_BITRATE_KBPS: u32 = 160;

#[derive(Clone, Copy, Debug)]
pub struct ProfileSpec {
    /// Target video codec; empty means "copy".
    pub codec: &'static str,
    pub encoder_name: &'static str,
    pub container: &'static str,
    pub crf: Option<u32>,
    pub bpp_floor: Option<f64>,
    pub hdr_exclude: bool,
    /// Audio codec written by a re-encode; empty means "copy the source audio".
    pub audio_codec: &'static str,
    pub audio_bitrate: u32,
    pub downmix_stereo: bool,
}

pub fn spec(profile: Profile) -> ProfileSpec {
    match profile {
        Profile::ConservativeHevc => ProfileSpec {
            codec: "hevc",
            encoder_name: "libx265",
            container: "mp4",
            crf: Some(24),
            bpp_floor: Some(HEVC_FLOOR),
            hdr_exclude: true,
            audio_codec: "aac",
            audio_bitrate: VIDEO_AUDIO_BITRATE_KBPS,
            downmix_stereo: false,
        },
        Profile::CompatibilityH264 => ProfileSpec {
            codec: "h264",
            encoder_name: "libx264",
            container: "mp4",
            crf: Some(20),
            bpp_floor: Some(H264_FLOOR),
            hdr_exclude: true,
            audio_codec: "aac",
            audio_bitrate: VIDEO_AUDIO_BITRATE_KBPS,
            downmix_stereo: false,
        },
        Profile::ExperimentalAv1 => ProfileSpec {
            codec: "av1",
            encoder_name: "libsvtav1",
            container: "mkv",
            crf: Some(30),
            bpp_floor: None,
            // HdrHandling.Preserve: AV1 keeps HDR (only profiles 0 and 1 exclude it).
            hdr_exclude: false,
            // RuleSettings.VideoAudioCodec stays null for this profile, so audio is copied.
            audio_codec: "",
            audio_bitrate: VIDEO_AUDIO_BITRATE_KBPS,
            downmix_stereo: false,
        },
        Profile::ScottsSettings => ProfileSpec {
            codec: "hevc",
            encoder_name: "libx265",
            container: "mp4",
            crf: Some(24),
            bpp_floor: Some(HEVC_FLOOR),
            hdr_exclude: false,
            audio_codec: "aac",
            audio_bitrate: 96,
            downmix_stereo: true,
        },
        Profile::RemuxCleanup => ProfileSpec {
            codec: "",
            encoder_name: "",
            container: "mkv",
            crf: None,
            bpp_floor: None,
            hdr_exclude: false,
            audio_codec: "",
            audio_bitrate: 0,
            downmix_stereo: false,
        },
    }
}

pub fn preset_for(preset: Preset, encoder: &str) -> String {
    if encoder.contains("svtav1") {
        match preset {
            Preset::Quick => "10",
            Preset::Balanced => "8",
            Preset::Efficient => "6",
        }
        .to_string()
    } else if encoder.contains("nvenc") {
        match preset {
            Preset::Quick => "p2",
            Preset::Balanced => "p4",
            Preset::Efficient => "p7",
        }
        .to_string()
    } else if encoder.contains("amf") {
        // Balanced means "let the encoder choose": AMF has no "balanced" preset name.
        match preset {
            Preset::Quick => "speed",
            Preset::Balanced => "",
            Preset::Efficient => "quality",
        }
        .to_string()
    } else if encoder.contains("vaapi") || encoder.contains("videotoolbox") {
        String::new()
    } else {
        match preset {
            Preset::Quick => "fast",
            Preset::Balanced => "medium",
            Preset::Efficient => "slow",
        }
        .to_string()
    }
}

/// JPEG quantiser scale FFmpeg expects for a percentage quality.
/// Mirrors FfmpegCommandBuilder.JpegQuantizer: round(31 + (2 - 31) * quality / 100).
pub fn jpeg_qscale(quality: u32) -> i64 {
    (31.0 + (2.0 - 31.0) * (quality.min(100) as f64) / 100.0).round() as i64
}

/// What FFmpeg on this machine can actually do.
#[derive(Clone, Debug, Default)]
pub struct EngineCaps {
    pub ffmpeg: bool,
    pub ffprobe: bool,
    pub ffmpeg_version: String,
    /// Software encoders FFmpeg was built with, and graphics encoders that have really run.
    pub encoders: Vec<String>,
}

impl EngineCaps {
    pub fn has(&self, name: &str) -> bool {
        self.encoders.iter().any(|e| e == name)
    }
    pub fn encoder_for(&self, profile: Profile, mode: EncoderMode) -> Option<String> {
        if profile == Profile::RemuxCleanup {
            return Some("copy".to_string());
        }
        // Graphics hardware first, the processor last — the same order as
        // Optimisarr.Core.Queue.EncoderSelector.Select, where Auto prefers
        // NVIDIA NVENC, then AMD AMF, Intel QSV, VAAPI, VideoToolbox, and CPU only as a last
        // resort. Software-first would quietly turn a fast card into a slow CPU encode.
        worker_encoders(profile, mode, &self.encoders)
            .into_iter()
            .next()
    }
}

pub fn is_lossless_audio(codec: &str) -> bool {
    matches!(
        codec,
        "flac" | "alac" | "wav" | "pcm_s16le" | "pcm_s24le" | "ape" | "truehd" | "mlp" | "dsd" | "wv"
    )
}

pub fn is_lossy_image(ext: &str) -> bool {
    matches!(
        ext,
        "jpg" | "jpeg" | "webp" | "heic" | "avif" | "jxl" | "gif"
    )
}

pub fn extension(path: &str) -> String {
    std::path::Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// Decide what should happen to one file. Returns the verdict plus the sentence shown in
/// the inventory, worded like the original's own reasons.
pub fn evaluate(item: &MediaItem, lib: &Library, settings: &Settings) -> (Verdict, String) {
    let probe = match &item.probe {
        Some(p) => p,
        None => return (Verdict::Unprobed, "Not inspected yet — scan the library again".into()),
    };
    let s = spec(lib.profile);
    let lib_min_bytes = (lib.min_size_mb.max(0.0) * 1024.0 * 1024.0) as u64;

    match item.kind {
        MediaKind::Video => {
            // Order matters: the original refuses HDR before it looks at size.
            if probe.hdr && (s.hdr_exclude || settings.hdr_exclude) {
                return (
                    Verdict::Skipped,
                    "HDR / Dolby Vision excluded by this profile's rules".into(),
                );
            }
            // Remux has MinFileSizeBytes = 0, so it never says "below minimum".
            let min_bytes = if s.codec.is_empty() { 0 } else { lib_min_bytes };
            if item.size < min_bytes {
                return (
                    Verdict::Skipped,
                    format!("Below minimum size ({})", fmt_size(min_bytes)),
                );
            }
            if s.codec.is_empty() {
                let already = probe.container.contains("matroska");
                return if already {
                    (Verdict::Skipped, "Already in the target container (mkv)".into())
                } else {
                    (Verdict::Eligible, format!("Remux to mkv ({} -> mkv)", probe.container))
                };
            }
            if s.codec == "h264" && probe.bit_depth > 8 {
                return (
                    Verdict::Skipped,
                    format!(
                        "Compatibility H.264 is limited to 8-bit sources; this source is {}-bit. Choose Balanced HEVC or Efficiency AV1 to keep its bit depth",
                        probe.bit_depth
                    ),
                );
            }
            if probe.video_codec.eq_ignore_ascii_case(s.codec) {
                return (
                    Verdict::Skipped,
                    format!("Already {} (no expected saving)", s.codec),
                );
            }
            if let Some(floor) = s.bpp_floor {
                let density = probe.bpp();
                if density > 0.0 && density < floor {
                    return (
                        Verdict::Skipped,
                        format!(
                            "Already efficiently encoded ({} at {}p) — re-encoding is unlikely to save space",
                            fmt_bitrate(probe.bit_rate),
                            probe.height
                        ),
                    );
                }
            }
            (Verdict::Eligible, format!("{} -> {}", probe.video_codec, s.codec))
        }
        MediaKind::Audio => {
            // AudioTarget.MinFileSizeBytes: 4,194,304 bytes, fixed for every audio library.
            if item.size < AUDIO_MIN_BYTES {
                return (
                    Verdict::Skipped,
                    format!("Below minimum size ({})", fmt_size(AUDIO_MIN_BYTES)),
                );
            }
            if probe.audio_codecs.trim().eq_ignore_ascii_case("aac") {
                return (Verdict::Skipped, "Already aac (no expected saving)".into());
            }
            if is_lossless_audio(&probe.audio_codecs) {
                return (
                    Verdict::Eligible,
                    format!("{} -> AAC {} kbps", probe.audio_codecs, AUDIO_BITRATE_KBPS),
                );
            }
            if !lib.reencode_lossy_audio {
                return (
                    Verdict::Skipped,
                    format!(
                        "{} is already a space-efficient (lossy) codec — left untouched",
                        probe.audio_codecs
                    ),
                );
            }
            if probe.bit_rate == 0 {
                return (
                    Verdict::Skipped,
                    format!(
                        "{} source bitrate unknown — cannot confirm a saving, left untouched",
                        probe.audio_codecs
                    ),
                );
            }
            // AudioTarget.EffectiveBitrateKbps: extra channel pairs get extra bitrate.
            let steps = if probe.channels > 2 {
                (probe.channels as u64).div_ceil(2)
            } else {
                1
            };
            let target_kbps = AUDIO_BITRATE_KBPS as u64 * steps;
            // AudioTarget.LossyReencodeSaves: source >= target * 1.25
            if probe.bit_rate * 100 >= target_kbps * 1000 * 125 {
                return (
                    Verdict::Eligible,
                    format!(
                        "{} at {} -> AAC {} kbps",
                        probe.audio_codecs,
                        fmt_bitrate(probe.bit_rate),
                        target_kbps
                    ),
                );
            }
            (
                Verdict::Skipped,
                format!(
                    "{} at {} is not far enough above the {} kbps target to save space — left untouched",
                    probe.audio_codecs,
                    fmt_bitrate(probe.bit_rate),
                    target_kbps
                ),
            )
        }
        MediaKind::Image => {
            // ImageTarget.MinFileSizeBytes: 204,800 bytes, fixed for every photo library.
            if item.size < IMAGE_MIN_BYTES {
                return (
                    Verdict::Skipped,
                    format!("Below minimum size ({})", fmt_size(IMAGE_MIN_BYTES)),
                );
            }
            let ext = extension(&item.path);
            let already_target = matches!(ext.as_str(), "jpg" | "jpeg");
            if already_target && !lib.reencode_lossy_images {
                return (Verdict::Skipped, "Already jpeg (no expected saving)".into());
            }
            if !already_target && is_lossy_image(&ext) && !lib.reencode_lossy_images {
                return (
                    Verdict::Skipped,
                    format!("{ext} is already a compressed (lossy) image — left untouched"),
                );
            }
            if already_target {
                return (
                    Verdict::Eligible,
                    format!("JPEG -> re-encode at quality {IMAGE_QUALITY}"),
                );
            }
            (
                Verdict::Eligible,
                format!("{} -> JPEG quality {}", ext.to_uppercase(), IMAGE_QUALITY),
            )
        }
    }
}

pub fn fmt_bitrate(bits: u64) -> String {
    let mbps = bits as f64 / 1_000_000.0;
    if mbps >= 1.0 {
        format!("{mbps:.1} Mbps")
    } else {
        format!("{:.0} kbps", bits as f64 / 1000.0)
    }
}

/// Text subtitles can become MP4 timed text. Picture subtitles (Blu-ray, DVD) cannot.
fn is_text_subtitle(codec: &str) -> bool {
    matches!(
        codec,
        "subrip" | "srt" | "ass" | "ssa" | "mov_text" | "webvtt" | "text"
    )
}

/// Constant quality, spelled the way each encoder family understands it.
/// (`FfmpegCommandBuilder.AppendQualityArguments` in the original.)
pub fn quality_args(encoder: &str, crf: u32) -> Vec<String> {
    let q = crf.to_string();
    let list: Vec<String> = if encoder.ends_with("_nvenc") {
        vec!["-rc".into(), "vbr".into(), "-cq".into(), q, "-b:v".into(), "0".into()]
    } else if encoder.ends_with("_amf") {
        vec!["-rc".into(), "cqp".into(), "-qp_i".into(), q.clone(), "-qp_p".into(), q]
    } else if encoder.ends_with("_qsv") {
        vec!["-global_quality".into(), q]
    } else if encoder == "av1_vaapi" {
        let index = (crf * 4).clamp(1, 255).to_string();
        vec!["-rc_mode".into(), "CQP".into(), "-global_quality".into(), index]
    } else if encoder.ends_with("_vaapi") {
        vec!["-rc_mode".into(), "CQP".into(), "-qp".into(), q]
    } else if encoder.ends_with("_videotoolbox") {
        // Apple counts the other way: 100 is best.
        let apple = (100 - 2 * crf as i64).clamp(1, 100).to_string();
        vec!["-q:v".into(), apple]
    } else {
        vec!["-crf".into(), q]
    };
    list
}

/// HDR to ordinary colour, in software, for the one profile that asks for it.
const TONEMAP: &str = "zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=tonemap=hable,zscale=t=bt709:m=bt709:r=tv,format=yuv420p";

/// Everything a video job says to FFmpeg, apart from the file names. `portable` leaves out the
/// two options another machine's worker would refuse; this computer adds the Apple tag itself
/// once the file is back. `windows` is about the machine that will run it: there Intel's encoder
/// takes ordinary frames, and uploading them first fails beside another make of graphics.
fn video_args(
    profile: Profile,
    probe: &Probe,
    settings: &Settings,
    encoder: &str,
    portable: bool,
    windows: bool,
) -> (Vec<String>, Vec<String>) {
    let s = spec(profile);
    let ext = output_extension(MediaKind::Video, profile, probe);
    let mut before: Vec<String> = Vec::new();
    let mut a: Vec<String> = Vec::new();
    let mut push = |items: &[&str]| a.extend(items.iter().map(|i| i.to_string()));

    push(&["-map", "0:v:0"]);
    if probe.audio_streams > 0 {
        push(&["-map", "0:a"]);
    }
    let subtitles = probe.subtitle_streams > 0;
    if subtitles {
        push(&["-map", "0:s"]);
    }

    if encoder == "copy" {
        push(&["-c", "copy"]);
    } else {
        let tonemap = profile == Profile::ScottsSettings && probe.hdr;
        let deep = probe.bit_depth > 8 && !tonemap;
        let mut filters: Vec<&str> = Vec::new();
        if tonemap {
            filters.push(TONEMAP);
        }
        if encoder.ends_with("_vaapi") {
            before.extend(["-vaapi_device".to_string(), "/dev/dri/renderD128".to_string()]);
            filters.push(if deep { "format=p010le,hwupload" } else { "format=nv12,hwupload" });
        } else if encoder.ends_with("_qsv") && windows {
            filters.push(if deep { "format=p010le" } else { "format=nv12" });
        } else if encoder.ends_with("_qsv") {
            before.extend(["-init_hw_device", "qsv=hw", "-filter_hw_device", "hw"].map(String::from));
            filters.push(if deep {
                "format=p010le,hwupload=extra_hw_frames=64,format=qsv"
            } else {
                "format=nv12,hwupload=extra_hw_frames=64,format=qsv"
            });
        } else if !deep && !tonemap {
            filters.push("format=yuv420p");
        }
        if !filters.is_empty() {
            push(&["-filter:v:0", &filters.join(",")]);
        }
        push(&["-c:v:0", encoder]);
        if let Some(crf) = s.crf {
            let q = quality_args(encoder, crf);
            push(&q.iter().map(String::as_str).collect::<Vec<_>>());
        }
        let preset = preset_for(settings.preset, encoder);
        if !preset.is_empty() {
            push(&["-preset", &preset]);
        }
        if encoder.ends_with("_videotoolbox") {
            // FFmpeg otherwise gives Apple's encoder a keyframe twice a second.
            push(&["-g", "250"]);
        }
        if s.codec == "hevc" && ext == "mp4" && !portable {
            push(&["-tag:v:0", "hvc1"]);
        }
        if probe.audio_streams > 0 {
            if s.audio_codec.is_empty() {
                // AV1 and Remux leave RuleSettings.VideoAudioCodec null: audio is copied.
                push(&["-c:a", "copy"]);
            } else {
                let steps = if s.downmix_stereo || probe.channels <= 2 {
                    1
                } else {
                    probe.channels.div_ceil(2)
                };
                push(&["-c:a", s.audio_codec, "-b:a", &format!("{}k", s.audio_bitrate * steps)]);
                if s.downmix_stereo {
                    push(&["-ac", "2"]);
                }
            }
        }
    }

    if subtitles {
        if ext == "mp4" {
            push(&["-c:s", "mov_text"]);
        } else {
            push(&["-c:s", "copy"]);
            // Matroska cannot hold MP4 timed text, so those tracks become ASS text.
            let from_mp4 = probe.container.contains("mp4") || probe.container.contains("mov");
            for n in 0..probe.subtitle_streams as usize {
                let timed_text = match probe.subtitle_codecs.get(n) {
                    Some(c) => c == "mov_text",
                    None => from_mp4,
                };
                if timed_text {
                    push(&[&format!("-c:s:{n}"), "ass"]);
                }
            }
        }
    }
    // Frame timing is passed through, never resampled (the original does the same).
    push(&["-fps_mode", "passthrough"]);
    if ext == "mp4" {
        push(&["-movflags", "+faststart"]);
    }
    (before, a)
}

pub fn build_args(
    job: &Job,
    probe: &Probe,
    settings: &Settings,
    out_path: &str,
    encoder: &str,
) -> Vec<String> {
    let mut a: Vec<String> = ["-y", "-hide_banner", "-nostdin", "-nostats", "-progress", "pipe:1"]
        .map(String::from)
        .to_vec();
    let mut add = |items: &[&str]| a.extend(items.iter().map(|i| i.to_string()));
    match job.kind {
        MediaKind::Video => {
            let (before, after) = video_args(job.profile, probe, settings, encoder, false, cfg!(windows));
            a.extend(before);
            a.extend(["-i".to_string(), job.path.clone()]);
            a.extend(after);
        }
        MediaKind::Audio => {
            let rate = format!("{AUDIO_BITRATE_KBPS}k");
            add(&["-i", &job.path, "-vn", "-c:a", "aac", "-b:a", &rate]);
        }
        MediaKind::Image => {
            let q = jpeg_qscale(IMAGE_QUALITY).to_string();
            add(&["-i", &job.path, "-frames:v", "1", "-c:v", "mjpeg", "-q:v", &q]);
        }
    }
    if settings.cpu_threads > 0 && encoder != "copy" {
        a.push("-threads".into());
        a.push(settings.cpu_threads.to_string());
    }
    a.push(out_path.to_string());
    a
}

/// The same video job, written for another machine: placeholders instead of file names, and
/// only options a worker accepts.
pub fn build_remote_args(
    profile: Profile,
    probe: &Probe,
    settings: &Settings,
    encoder: &str,
    windows: bool,
) -> Vec<String> {
    use crate::workers::protocol::{INPUT, OUTPUT};
    let (before, after) = video_args(profile, probe, settings, encoder, true, windows);
    let mut a: Vec<String> = ["-y", "-progress", "pipe:1", "-nostats"].map(String::from).to_vec();
    a.extend(before);
    a.extend(["-i".to_string(), INPUT.to_string()]);
    a.extend(after);
    a.push(format!(
        "{OUTPUT}.{}",
        output_extension(MediaKind::Video, profile, probe)
    ));
    a
}

/// Only a real video encode is worth sending to another machine; the original draws the same line.
pub fn can_travel(kind: MediaKind, profile: Profile) -> bool {
    kind == MediaKind::Video && profile != Profile::RemuxCleanup
}

/// Encoders for this codec in the order the original prefers them for a worker: graphics
/// hardware first, the processor last. "Software" in Settings binds every machine.
pub fn worker_encoders(profile: Profile, mode: EncoderMode, advertised: &[String]) -> Vec<String> {
    let s = spec(profile);
    let mut wanted: Vec<String> = Vec::new();
    if mode != EncoderMode::Software {
        for family in ["nvenc", "amf", "qsv", "vaapi", "videotoolbox"] {
            // av1_amf reads its quality number on another scale, so it is never chosen.
            if !(s.codec == "av1" && family == "amf") {
                wanted.push(format!("{}_{family}", s.codec));
            }
        }
    }
    wanted.push(s.encoder_name.to_string());
    wanted.retain(|w| advertised.iter().any(|a| a.eq_ignore_ascii_case(w)));
    wanted
}

/// The encoder a job of this kind really runs, for labels and messages.
pub fn encoder_label(kind: MediaKind, profile: Profile) -> String {
    match kind {
        MediaKind::Audio => "aac".to_string(),
        MediaKind::Image => "mjpeg".to_string(),
        MediaKind::Video if profile == Profile::RemuxCleanup => "copy".to_string(),
        MediaKind::Video => spec(profile).encoder_name.to_string(),
    }
}

/// The extension the finished file gets. An MP4 profile falls back to MKV when the film carries
/// picture subtitles, which MP4 cannot hold and which would otherwise be lost.
pub fn output_extension(kind: MediaKind, profile: Profile, probe: &Probe) -> &'static str {
    match kind {
        MediaKind::Video => {
            let known = probe.subtitle_codecs.len() >= probe.subtitle_streams as usize;
            let text_only = known && probe.subtitle_codecs.iter().all(|c| is_text_subtitle(c));
            if spec(profile).container == "mp4" && (probe.subtitle_streams == 0 || text_only) {
                "mp4"
            } else {
                "mkv"
            }
        }
        MediaKind::Audio => "m4a",
        MediaKind::Image => "jpg",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: MediaKind, size: u64, path: &str) -> MediaItem {
        MediaItem {
            library_id: 1,
            path: path.into(),
            rel: path.into(),
            kind,
            size,
            modified: 0,
            probe: Some(Probe::default()),
            verdict: Verdict::Unprobed,
            reason: String::new(),
            ignored: false,
            seen_at: 0,
        }
    }

    fn lib(kind: MediaKind, profile: Profile) -> Library {
        Library {
            id: 1,
            name: "t".into(),
            path: ".".into(),
            kind,
            profile,
            enabled: true,
            auto_optimise: false,
            min_size_mb: 200.0,
            reencode_lossy_images: false,
            reencode_lossy_audio: false,
            settle_seconds: 0,
            is_demo: false,
            last_scan: None,
            last_error: String::new(),
            placement: Placement::Anywhere,
        }
    }

    fn film(subtitles: &[&str]) -> Probe {
        Probe {
            video_codec: "h264".into(),
            width: 1920,
            height: 1080,
            bit_depth: 8,
            audio_streams: 1,
            channels: 2,
            subtitle_streams: subtitles.len() as u32,
            subtitle_codecs: subtitles.iter().map(|s| s.to_string()).collect(),
            container: "matroska,webm".into(),
            ..Default::default()
        }
    }

    #[test]
    fn every_command_sent_out_is_one_a_worker_accepts() {
        use crate::workers::protocol::check_command;
        let s = Settings::default();
        let encoders = [
            "libx264", "libx265", "libsvtav1", "hevc_nvenc", "h264_nvenc", "av1_nvenc", "hevc_amf",
            "h264_amf", "hevc_qsv", "h264_qsv", "hevc_vaapi", "av1_vaapi", "hevc_videotoolbox",
        ];
        for profile in Profile::all() {
            for subs in [&[][..], &["subrip"], &["hdmv_pgs_subtitle"], &["mov_text", "mov_text"]] {
                for hdr in [false, true] {
                    let mut p = film(subs);
                    p.hdr = hdr;
                    p.bit_depth = if hdr { 10 } else { 8 };
                    for enc in encoders {
                        let ext = output_extension(MediaKind::Video, profile, &p);
                        for windows in [false, true] {
                            let args = build_remote_args(profile, &p, &s, enc, windows);
                            assert_eq!(check_command(&args, ext, true), Ok(()), "{args:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn picture_subtitles_move_an_mp4_profile_to_mkv() {
        let ext = |subs: &[&str]| output_extension(MediaKind::Video, Profile::ConservativeHevc, &film(subs));
        assert_eq!(ext(&[]), "mp4");
        assert_eq!(ext(&["subrip", "ass"]), "mp4");
        assert_eq!(ext(&["subrip", "hdmv_pgs_subtitle"]), "mkv");
    }

    #[test]
    fn workers_get_graphics_hardware_first_unless_software_is_chosen() {
        let has: Vec<String> = ["libx265", "hevc_qsv", "hevc_nvenc", "av1_amf"].map(String::from).to_vec();
        let pick = |p, m| worker_encoders(p, m, &has);
        assert_eq!(
            pick(Profile::ConservativeHevc, EncoderMode::Auto),
            ["hevc_nvenc", "hevc_qsv", "libx265"]
        );
        assert_eq!(pick(Profile::ConservativeHevc, EncoderMode::Software), ["libx265"]);
        assert!(pick(Profile::ExperimentalAv1, EncoderMode::Auto).is_empty());
    }

    #[test]
    fn this_computer_only_uses_graphics_it_has() {
        let caps = |list: &[&str]| EngineCaps {
            ffmpeg: true,
            encoders: list.iter().map(|e| e.to_string()).collect(),
            ..Default::default()
        };
        let pick = |c: &EngineCaps, m| c.encoder_for(Profile::ConservativeHevc, m).unwrap_or_default();
        let amd = caps(&["libx265", "hevc_amf"]);
        assert_eq!(pick(&amd, EncoderMode::Hardware), "hevc_amf");
        // EncoderSelector.Select puts the card first in Auto: NVENC, AMF, QSV, VAAPI, VT, CPU.
        assert_eq!(pick(&amd, EncoderMode::Auto), "hevc_amf");
        assert_eq!(pick(&amd, EncoderMode::Software), "libx265");
        assert_eq!(pick(&caps(&["libx265"]), EncoderMode::Hardware), "libx265");
        assert_eq!(pick(&caps(&["hevc_amf"]), EncoderMode::Software), "");
    }

    #[test]
    fn each_encoder_family_gets_its_own_quality_words() {
        assert_eq!(quality_args("libx265", 24), ["-crf", "24"]);
        assert_eq!(quality_args("hevc_nvenc", 24), ["-rc", "vbr", "-cq", "24", "-b:v", "0"]);
        assert_eq!(quality_args("hevc_videotoolbox", 24), ["-q:v", "52"]);
        assert_eq!(quality_args("av1_vaapi", 30), ["-rc_mode", "CQP", "-global_quality", "120"]);
    }

    #[test]
    fn jpeg_quantiser_matches_the_original() {
        // FfmpegCommandBuilder.JpegQuantizer: round(31 + (2 - 31) * quality / 100)
        assert_eq!(jpeg_qscale(100), 2);
        assert_eq!(jpeg_qscale(80), 8);
        assert_eq!(jpeg_qscale(0), 31);
    }

    #[test]
    fn av1_keeps_hdr_but_hevc_profiles_exclude_it() {
        let s = Settings::default();
        let mut hdr = item(MediaKind::Video, 900 * 1024 * 1024, "a.mkv");
        if let Some(p) = hdr.probe.as_mut() {
            p.video_codec = "h264".into();
            p.hdr = true;
            p.duration_s = 3600.0;
            p.width = 1920;
            p.height = 1080;
            p.bit_rate = 6_000_000;
        }
        assert_eq!(
            evaluate(&hdr, &lib(MediaKind::Video, Profile::ExperimentalAv1), &s).0,
            Verdict::Eligible
        );
        assert_eq!(
            evaluate(&hdr, &lib(MediaKind::Video, Profile::ConservativeHevc), &s).0,
            Verdict::Skipped
        );
    }

    #[test]
    fn remux_has_no_minimum_size() {
        let s = Settings::default();
        let mut tiny = item(MediaKind::Video, 1_000, "a.mp4");
        if let Some(p) = tiny.probe.as_mut() {
            p.video_codec = "h264".into();
            p.container = "mov".into();
        }
        let (v, why) = evaluate(&tiny, &lib(MediaKind::Video, Profile::RemuxCleanup), &s);
        assert_eq!(v, Verdict::Eligible);
        assert!(why.starts_with("Remux to mkv"), "{why}");
    }

    #[test]
    fn audio_needs_a_quarter_of_the_bitrate_to_be_saved() {
        let s = Settings::default();
        let mut lossy = item(MediaKind::Audio, 6 * 1024 * 1024, "a.mp3");
        if let Some(p) = lossy.probe.as_mut() {
            p.audio_codecs = "mp3".into();
            p.bit_rate = 320_000;
            p.channels = 2;
        }
        let mut l = lib(MediaKind::Audio, Profile::ConservativeHevc);
        // Off by default: lossy audio is left alone.
        assert_eq!(evaluate(&lossy, &l, &s).0, Verdict::Skipped);
        l.reencode_lossy_audio = true;
        // 320 kbps vs a 128 kbps target is 2.5x: far enough.
        assert_eq!(evaluate(&lossy, &l, &s).0, Verdict::Eligible);
        if let Some(p) = lossy.probe.as_mut() {
            p.bit_rate = 150_000; // 150 < 128 * 1.25 = 160
        }
        assert_eq!(evaluate(&lossy, &l, &s).0, Verdict::Skipped);
    }

    #[test]
    fn audio_below_four_mib_is_skipped_even_with_a_low_library_minimum() {
        let s = Settings::default();
        let mut small = item(MediaKind::Audio, 3 * 1024 * 1024, "a.flac");
        if let Some(p) = small.probe.as_mut() {
            p.audio_codecs = "flac".into();
        }
        let mut l = lib(MediaKind::Audio, Profile::ConservativeHevc);
        l.min_size_mb = 0.0;
        let (v, why) = evaluate(&small, &l, &s);
        assert_eq!(v, Verdict::Skipped);
        assert!(why.contains("4.0 MB"), "{why}");
    }

    #[test]
    fn images_below_two_hundred_kib_are_skipped() {
        let s = Settings::default();
        let mut photo = item(MediaKind::Image, 100 * 1024, "a.png");
        if let Some(p) = photo.probe.as_mut() {
            p.video_codec = "png".into();
        }
        let (v, why) = evaluate(&photo, &lib(MediaKind::Image, Profile::ConservativeHevc), &s);
        assert_eq!(v, Verdict::Skipped);
        assert!(why.contains("200 KB"), "{why}");
    }

    #[test]
    fn amf_balanced_sends_no_preset() {
        assert_eq!(preset_for(Preset::Balanced, "hevc_amf"), "");
        assert_eq!(preset_for(Preset::Quick, "hevc_amf"), "speed");
        assert_eq!(preset_for(Preset::Efficient, "hevc_amf"), "quality");
        assert_eq!(preset_for(Preset::Balanced, "libx265"), "medium");
    }
}
