//! A small sample library, generated on this machine with FFmpeg, so the first window
//! shows real files with real verdicts instead of an empty table. It is a normal library:
//! it can be removed, and nothing in the app treats it as special beyond its label.

use crate::model::*;
use std::path::PathBuf;
use crate::proc::command;
use std::process::Stdio;

pub fn demo_dir() -> PathBuf {
    data_dir().join("Sample library")
}

fn make(settings: &Settings, args: &[&str]) -> bool {
    command(&settings.ffmpeg_path)
        .args(["-y", "-hide_banner", "-loglevel", "error", "-nostdin"])
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Build the sample files if they are not there yet. Returns false when FFmpeg is missing.
pub fn ensure_files(settings: &Settings) -> bool {
    let dir = demo_dir();
    let _ = std::fs::create_dir_all(&dir);
    let video = dir.join("Sample film 720p H264.mp4");
    if video.exists() {
        return true;
    }
    let mut ok = false;

    // A deliberately wasteful H.264 file: 10 Mbps for a testsrc pattern. Synthetic noise is
    // hard to compress, so a re-encode only shows a saving when the source is this wasteful —
    // which is exactly the case this sample exists to demonstrate.
    ok |= make(
        settings,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=1280x720:rate=25:duration=8",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=8",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-b:v",
            "10M",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "160k",
            "-shortest",
            video.to_string_lossy().as_ref(),
        ],
    );

    let hevc = dir.join("Sample film already HEVC.mp4");
    // It only has to *be* HEVC so the app can show "left alone". The graphics cards get
    // first try: a software x265 pass on a busy processor can take longer than everything
    // else this app does in a day, and nobody waits for a sample file.
    let target = hevc.to_string_lossy().to_string();
    let mut made = false;
    for encoder in ["hevc_amf", "hevc_nvenc", "hevc_qsv"] {
        if make(
            settings,
            &[
                "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=25:duration=3", "-c:v",
                encoder, "-an", "-pix_fmt", "yuv420p", &target,
            ],
        ) {
            made = true;
            break;
        }
    }
    if !made {
        made = make(
            settings,
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x180:rate=15:duration=2",
                "-c:v",
                "libx265",
                "-preset",
                "ultrafast",
                "-crf",
                "30",
                "-an",
                "-pix_fmt",
                "yuv420p",
                &target,
            ],
        );
    }
    ok |= made;

    // Pink noise instead of a bare sine: a real recording-sized file after FLAC.
    let audio = dir.join("Sample concert.flac");
    ok |= make(
        settings,
        &[
            "-f",
            "lavfi",
            "-i",
            "anoisesrc=duration=60:color=pink:sample_rate=44100:amplitude=0.3",
            "-ac",
            "2",
            "-c:a",
            "flac",
            audio.to_string_lossy().as_ref(),
        ],
    );

    let photo = dir.join("Sample photo.png");
    ok |= make(
        settings,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=3840x2160:duration=1",
            "-frames:v",
            "1",
            photo.to_string_lossy().as_ref(),
        ],
    );

    ok
}

fn library(id: u64, name: &str, kind: MediaKind, profile: Profile) -> Library {
    Library {
        id,
        name: name.to_string(),
        path: demo_dir().to_string_lossy().to_string(),
        kind,
        profile,
        enabled: true,
        auto_optimise: false,
        // The samples are a few megabytes, so the 200 MB default would skip all of them.
        min_size_mb: 0.3,
        reencode_lossy_images: false,
        reencode_lossy_audio: false,
        settle_seconds: 0,
        is_demo: true,
        last_scan: None,
        last_error: String::new(),
        placement: Placement::Anywhere,
    }
}

/// Three sample libraries over the same folder, one per media kind, so every page has
/// something real to show. They are ordinary libraries and can be deleted.
pub fn demo_libraries(base_id: u64) -> Vec<Library> {
    vec![
        library(
            base_id,
            "Sample films",
            MediaKind::Video,
            Profile::ConservativeHevc,
        ),
        library(base_id + 1, "Sample music", MediaKind::Audio, Profile::ConservativeHevc),
        library(base_id + 2, "Sample photos", MediaKind::Image, Profile::ConservativeHevc),
    ]
}

