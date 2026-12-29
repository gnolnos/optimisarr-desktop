//! Optimisarr Desktop — a native media optimiser in the shape of the arr suite.
//!
//! `optimisarr-desktop --screenshot <file.png>` draws the window off to the side
//! (no focus, and on Windows behind other windows), saves a PNG and exits.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod demo;
mod jobs;
mod model;
mod proc;
mod rules;
mod scan;
mod ui;
mod workers;

use std::path::PathBuf;

/// Two copies would fight over one queue. The lock goes away with the process, however it ends.
fn only_copy() -> Option<std::fs::File> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(model::data_dir().join("app.lock"))
        .ok()?;
    file.try_lock().ok()?;
    Some(file)
}

fn main() -> eframe::Result<()> {
    let mut shot: Option<PathBuf> = None;
    let mut selftest = false;
    let args: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--screenshot" {
            if let Some(path) = args.get(i + 1) {
                shot = Some(PathBuf::from(path));
                i += 1;
            }
        } else if args[i] == "--selftest" {
            selftest = true;
        }
        i += 1;
    }
    if selftest {
        std::process::exit(selftest_run());
    }

    let shot_mode = shot.is_some();
    let _lock = if shot_mode {
        None
    } else {
        let lock = only_copy();
        if lock.is_none() {
            rfd::MessageDialog::new()
                .set_title("Optimisarr Desktop")
                .set_description("Optimisarr Desktop is already open on this computer.")
                .show();
            return Ok(());
        }
        lock
    };
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1340.0, 880.0])
        .with_min_inner_size([1010.0, 640.0])
        .with_title("Optimisarr Desktop")
        // A check must never steal focus from what the person is doing.
        .with_active(!shot_mode);
    if shot_mode && cfg!(windows) {
        viewport = viewport.with_window_level(egui::WindowLevel::AlwaysOnBottom);
    }

    #[allow(unused_mut)]
    let mut options = eframe::NativeOptions {
        viewport,
        vsync: true,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    #[cfg(target_os = "macos")]
    if shot_mode {
        options.event_loop_builder = Some(Box::new(|builder| {
            use winit::platform::macos::EventLoopBuilderExtMacOS;
            builder.with_activate_ignoring_other_apps(false);
        }));
    }

    eframe::run_native(
        "Optimisarr Desktop",
        options,
        Box::new(move |cc| Ok(Box::new(ui::App::new(cc, shot)))),
    )
}

/// `--selftest`: scan the sample libraries and run one real encode end to end, then
/// print what happened. Used to verify the pipeline without clicking anything.
fn selftest_run() -> i32 {
    use model::{Job, JobState, MediaKind, Verdict};
    use std::sync::atomic::AtomicBool;
    use std::sync::{mpsc::channel, Arc};

    let mut state = model::load();
    let settings = state.settings.clone();
    if !demo::ensure_files(&settings) {
        println!("FAIL: FFmpeg was not found at {}", settings.ffmpeg_path);
        return 2;
    }
    let mut caps = scan::detect_engine(&settings);
    // The window tries each graphics encoder with a few real frames before it picks one;
    // the self-test does the same, so it exercises the encoder the person would really get
    // instead of always falling back to the processor.
    if caps.ffmpeg {
        for encoder in workers::helper::prove(&settings.ffmpeg_path).video_encoders {
            if !caps.has(&encoder) {
                caps.encoders.push(encoder);
            }
        }
    }
    let base = state.alloc_id();
    for lib in demo::demo_libraries(base) {
        let out = scan::scan_library(&lib, &settings, &[], 100);
        let error = out.error.clone();
        state.libraries.push(lib.clone());
        scan::apply_scan(&mut state, out);
        // Print the judged rows: a raw scan only probes, apply_scan decides the verdict.
        for item in state.inventory.iter().filter(|i| i.library_id == lib.id) {
            println!(
                "scan {} :: {} [{}] {}",
                lib.name,
                item.rel,
                item.verdict.label(),
                item.reason
            );
        }
        if let Some(err) = error {
            println!("scan error in {}: {err}", lib.name);
        }
    }

    let mut code = 0;
    for kind in [MediaKind::Video, MediaKind::Audio, MediaKind::Image] {
        let picked = state
            .inventory
            .iter()
            .find(|i| i.verdict == Verdict::Eligible && i.kind == kind)
            .cloned();
        let Some(item) = picked else {
            println!("skip: no eligible {:?} candidate", kind);
            continue;
        };
        let Some(probe) = item.probe.clone() else {
            println!("FAIL: {} was not probed", item.rel);
            code = 4;
            continue;
        };
        let Some(lib) = state
            .libraries
            .iter()
            .find(|l| l.id == item.library_id)
            .cloned()
        else {
            println!("FAIL: the library for {} is gone", item.rel);
            code = 5;
            continue;
        };
        let encoder = if kind == MediaKind::Video {
            caps.encoder_for(lib.profile, settings.encoder_mode)
        } else {
            Some(rules::encoder_label(kind, lib.profile))
        };
        let Some(encoder) = encoder else {
            println!("FAIL: no encoder for {}", lib.profile.label());
            code = 6;
            continue;
        };

        let id = state.alloc_id();
        let job = Job {
            id,
            library_id: lib.id,
            path: item.path.clone(),
            rel: item.rel.clone(),
            kind: item.kind,
            profile: lib.profile,
            probe: Some(probe.clone()),
            engine: rules::encoder_label(kind, lib.profile),
            state: JobState::Queued,
            progress: 0.0,
            speed: String::new(),
            fps: String::new(),
            eta: String::new(),
            source_size: item.size,
            output_size: 0,
            saved: 0,
            checks: Vec::new(),
            message: "selftest".into(),
            dry_run: false,
            started: None,
            finished: None,
            worker: String::new(),
            queued_at: 0,
        };

        println!(
            "job {} :: {} -> {} ({})",
            id,
            item.rel,
            encoder,
            lib.kind.target_label(lib.profile)
        );
        let (tx, rx) = channel();
        let spec = jobs::JobSpec {
            job: job.clone(),
            probe,
            settings: settings.clone(),
            encoder,
            stamp: None,
        };
        let out = jobs::Outbox {
            tx,
            ctx: egui::Context::default(),
        };
        jobs::spawn(spec, out, Arc::new(AtomicBool::new(false)));

        while let Ok(update) = rx.recv() {
            match update {
                jobs::Update::Phase { state, message, .. } => {
                    println!("phase {:?}: {}", state, message);
                }
                jobs::Update::Progress { .. }
                | jobs::Update::Taken { .. }
                | jobs::Update::Requeued { .. } => {}
                jobs::Update::Checks { checks, .. } => {
                    for c in &checks {
                        println!("check {} :: {} :: {}", c.name, c.status.label(), c.detail);
                    }
                }
                jobs::Update::Finished {
                    state,
                    output_size,
                    saved,
                    message,
                    replaced,
                    new_path,
                    ..
                } => {
                    println!(
                        "finished {:?} :: {message} :: output {} bytes, saved {} bytes, replaced {}, path {}",
                        state, output_size, saved, replaced, new_path
                    );
                    if state != JobState::Done {
                        code = 7;
                    }
                    if replaced {
                        let exists = std::path::Path::new(&new_path).exists();
                        println!("new file exists: {exists}");
                    }
                    break;
                }
            }
        }
    }
    code
}
