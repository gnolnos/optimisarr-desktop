//! Pairing and hand-over with real files, real FFmpeg and real connections, all on this
//! computer. Each test is skipped, with a remark, where FFmpeg is not installed.

use super::helper::{Engine, Helper, Status};
use super::host::{Host, Offer};
use super::protocol::*;
use crate::jobs::{self, JobSpec, Outbox, Update};
use crate::model::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// One test at a time: they share a home folder, as the real app does.
static TURN: Mutex<()> = Mutex::new(());

struct Bench {
    host: Host,
    rx: Receiver<Update>,
    port: u16,
    home: PathBuf,
    _turn: MutexGuard<'static, ()>,
}

fn bench(name: &str) -> Option<Bench> {
    let turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let home = std::env::temp_dir().join(format!("optimisarr-test-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    std::env::set_var("OPTIMISARR_HOME", &home);
    std::env::set_var("OPTIMISARR_BIND", "127.0.0.1");
    if !crate::scan::detect_engine(&Settings::default()).ffmpeg {
        eprintln!("skipped: FFmpeg is not installed here");
        return None;
    }
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let (tx, rx) = channel();
    let out = Outbox { tx, ctx: egui::Context::default() };
    let mut host = Host::new(out, true, true);
    host.sync_door(true, port);
    assert!(host.is_open(), "{}", host.error);
    Some(Bench { host, rx, port, home, _turn: turn })
}

impl Drop for Bench {
    fn drop(&mut self) {
        self.host.close();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

/// A short film that is easy to shrink, with sound and one text subtitle track.
fn film(home: &Path, seconds: u32) -> PathBuf {
    let folder = home.join("Films");
    std::fs::create_dir_all(&folder).unwrap();
    let words = folder.join("words.srt");
    std::fs::write(&words, "1\n00:00:00,200 --> 00:00:01,500\nHello\n").unwrap();
    let path = folder.join("A film, with a comma.mkv");
    let ok = crate::proc::command("ffmpeg")
        .args(["-y", "-v", "error", "-nostdin", "-f", "lavfi", "-i"])
        .arg(format!("testsrc2=size=640x360:rate=25:duration={seconds}"))
        .args(["-f", "lavfi", "-i"])
        .arg(format!("sine=frequency=440:duration={seconds}"))
        .arg("-i")
        .arg(&words)
        .args(["-map", "0:v", "-map", "1:a", "-map", "2:s", "-c:v", "libx264", "-preset", "ultrafast"])
        .args(["-crf", "8", "-pix_fmt", "yuv420p", "-c:a", "aac", "-c:s", "srt"])
        .arg(&path)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    path
}

/// Whether this computer's HEVC encoder finishes a few small frames in a sensible time. Some
/// FFmpeg builds on some machines spend twenty seconds before writing a single frame; a test that
/// waits for a whole film there measures the machine, not the app, so it uses H.264 instead.
fn hevc_is_quick_enough() -> bool {
    let started = Instant::now();
    let ok = crate::proc::command("ffmpeg")
        .args(["-y", "-v", "error", "-nostdin", "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=10:duration=0.5"])
        .args(["-c:v", "libx265", "-preset", "ultrafast", "-x265-params", "log-level=none", "-f", "null", "-"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    let took = started.elapsed();
    if !ok || took > Duration::from_secs(12) {
        eprintln!(
            "note: this computer's HEVC encoder took {:.1}s for five small frames, so the hand-over test uses H.264",
            took.as_secs_f64()
        );
        return false;
    }
    true
}

fn spec(path: &Path, id: u64, profile: &str) -> JobSpec {
    // Graphics hardware differs from one computer to the next, so it is tried only when asked for.
    let encoder_mode = match std::env::var_os("OPTIMISARR_TEST_HARDWARE") {
        Some(_) => EncoderMode::Auto,
        None => EncoderMode::Software,
    };
    let settings = Settings { min_free_gb: 0, preset: Preset::Quick, encoder_mode, ..Default::default() };
    let text = path.to_string_lossy().to_string();
    let job: Job = serde_json::from_value(json!({
        "id": id, "library_id": 1, "path": text, "rel": "film.mkv", "kind": "Video", "profile": profile,
        "probe": null, "engine": "", "state": "Queued", "progress": 0.0, "speed": "", "fps": "", "eta": "",
        "source_size": std::fs::metadata(path).unwrap().len(), "output_size": 0, "saved": 0, "checks": [],
        "message": "", "dry_run": false, "started": null, "finished": null
    }))
    .unwrap();
    JobSpec { probe: crate::scan::probe(&settings, &text).unwrap(), job, settings, encoder: String::new(), stamp: None }
}

fn until(what: &str, seconds: u64, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(seconds);
    while !done() {
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_second_copy_of_the_app_joins_encodes_and_delivers() {
    let Some(b) = bench("pair") else { return };
    let hevc = hevc_is_quick_enough();
    let (profile, codec, software) = if hevc {
        ("ConservativeHevc", "hevc", "libx265")
    } else {
        ("CompatibilityH264", "h264", "libx264")
    };
    let path = film(&b.home, 3);
    let original = sha256_file(&path, || true).unwrap();
    let engine = Engine { ffmpeg: "ffmpeg".into(), ffprobe: "ffprobe".into(), keep_free: 0 };
    let helper = Helper::new(egui::Context::default(), engine, true);

    b.host.issue_code();
    let code = b.host.view().code.unwrap().grouped();
    helper.join(&format!("127.0.0.1:{}", b.port), "0000 0000", 1);
    until("a wrong code is refused", 60, || helper.view().status == Status::NotPaired && helper.view().detail.contains("not right"));
    helper.join(&format!("127.0.0.1:{}", b.port), &code, 1);
    until("pairing", 60, || helper.view().status == Status::Online);
    let w = &b.host.view().workers[0];
    assert_eq!(w.protocol, WORKER_PROTOCOL);
    assert!(w.caps.video_encoders.contains(&"libx265".to_string()));
    let saved = std::fs::read_to_string(b.home.join("workers.json")).unwrap();
    assert!(!saved.contains(&helper.view().link.unwrap().credential), "the secret itself must not be kept here");

    let s = spec(&path, 7, profile);
    assert!(b.host.could_take(&s));
    b.host.set_offers(vec![Offer { spec: s, placement: Placement::Anywhere }]);
    helper.pause(false, false); // Ask now rather than at the next half minute.

    let (mut taken, mut finished) = (false, None);
    until("the film to come back", 180, || {
        while let Ok(u) = b.rx.try_recv() {
            match u {
                Update::Taken { job_id, encoder, .. } => {
                    println!("encoding with {encoder}");
                    let expected = std::env::var_os("OPTIMISARR_TEST_HARDWARE").is_some() || encoder == software;
                    assert!(job_id == 7 && expected, "{encoder}");
                    assert!(!b.host.take_for_this_computer(7), "a film must never be encoded twice");
                    taken = true;
                }
                Update::Requeued { message, .. } => panic!("handed back: {message}"),
                Update::Finished { .. } => finished = Some(u),
                _ => {}
            }
        }
        finished.is_some()
    });
    assert!(taken);
    let Some(Update::Finished { state, message, checks, entry, replaced, new_path, .. }) = finished else { unreachable!() };
    assert_eq!(state, JobState::Done, "{message} {checks:?}");
    assert!(replaced && new_path.ends_with(".mp4") && Path::new(&new_path).exists() && !path.exists());
    let new = crate::scan::probe(&Settings::default(), &new_path).unwrap();
    assert_eq!((new.video_codec.as_str(), new.audio_streams, new.subtitle_streams), (codec, 1, 1));

    // The original is whole, in quarantine, and can go back.
    let entry = entry.unwrap();
    assert_eq!(sha256_file(Path::new(&entry.stored), || true).unwrap(), original);
    jobs::put_back(&entry).unwrap();
    assert_eq!(sha256_file(&path, || true).unwrap(), original);
    assert!(!Path::new(&new_path).exists());

    until("the helper to tidy up", 10, || helper.view().jobs.is_empty());
    assert!(helper.view().past[0].ok);
    let left = std::fs::read_dir(b.home.join("borrowed-work")).map(|d| d.count()).unwrap_or(0);
    assert_eq!(left, 0, "no film may stay behind on the helper");

    // Disconnecting takes effect at once on this side, and the other side notices.
    b.host.revoke(w.id);
    helper.pause(false, false);
    until("the helper to notice", 15, || helper.view().status == Status::NotPaired);
    assert!(!b.home.join("helper.json").exists());
}

#[test]
fn a_paused_helper_hands_its_film_back() {
    let Some(b) = bench("stop") else { return };
    let path = film(&b.home, 40);
    let engine = Engine { ffmpeg: "ffmpeg".into(), ffprobe: "ffprobe".into(), keep_free: 0 };
    let helper = Helper::new(egui::Context::default(), engine, true);
    b.host.issue_code();
    helper.join(&format!("127.0.0.1:{}", b.port), &b.host.view().code.unwrap().digits, 1);
    until("pairing", 60, || helper.view().status == Status::Online);
    // The helper proves its encoder with a few real frames before it takes work, and this
    // computer spends up to twenty seconds on three HEVC frames, so use the fast codec when
    // HEVC is slow here: the test is about handing the film back, not about encoder speed.
    let profile = if hevc_is_quick_enough() { "ConservativeHevc" } else { "CompatibilityH264" };
    let mut s = spec(&path, 8, profile);
    s.settings.preset = Preset::Efficient;
    b.host.set_offers(vec![Offer { spec: s.clone(), placement: Placement::Anywhere }]);
    helper.pause(false, false);
    until("encoding", 120, || helper.view().jobs.iter().any(|j| j.stage == Stage::Encoding));
    helper.pause(true, true);
    until("the film to be free again", 20, || !b.host.holds(8));
    let back = b.rx.try_iter().find_map(|u| match u {
        Update::Requeued { message, .. } => Some(message),
        _ => None,
    });
    assert!(back.unwrap().contains("interrupted"));
    assert!(b.host.take_for_this_computer(8) && path.exists());
}

#[test]
fn a_stranger_or_a_muddled_worker_gets_nowhere() {
    let Some(b) = bench("rude") else { return };
    let path = film(&b.home, 2);
    let base = format!("http://127.0.0.1:{}/api/workers", b.port);
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).build();
    let call = |method: &str, to: &str, who: &str, headers: &[(&str, &str)], body: &[u8]| -> (u16, Value) {
        let mut r = agent.request(method, &format!("{base}/{to}")).set("Authorization", &format!("Bearer {who}"));
        for (k, v) in headers {
            r = r.set(k, v);
        }
        let r = match r.send_bytes(body) {
            Ok(r) | Err(ureq::Error::Status(_, r)) => r,
            Err(e) => panic!("{method} {to}: {e}"),
        };
        (r.status(), serde_json::from_str(&r.into_string().unwrap_or_default()).unwrap_or(Value::Null))
    };
    let join = |code: &str| {
        let body = json!({ "code": code, "name": "T", "operatingSystem": "x", "architecture": "x", "protocolMinimum": 1,
            "protocolMaximum": 16, "videoEncoders": ["libx265"], "audioEncoders": ["aac"], "hardwareDecoders": null,
            "vmaf": "None", "freeScratchBytes": 1u64 << 40, "maxConcurrency": 1 });
        call("POST", "pair", "", &[], body.to_string().as_bytes())
    };

    // Without a code on screen nobody gets in, and five wrong guesses use a code up.
    assert_eq!(join("12345678").0, 401);
    b.host.issue_code();
    let right = b.host.view().code.unwrap().digits;
    let wrong = if right == "11111111" { "22222222" } else { "11111111" };
    for _ in 0..5 {
        assert_eq!(join(wrong).0, 401);
    }
    assert_eq!(join(&right).0, 401);

    let pair = || {
        b.host.issue_code();
        let (status, v) = join(&b.host.view().code.unwrap().digits);
        assert_eq!(status, 200, "{v}");
        v["credential"].as_str().unwrap().to_string()
    };
    let (ann, bob) = (pair(), pair());

    b.host.set_offers(vec![Offer { spec: spec(&path, 9, "ConservativeHevc"), placement: Placement::Anywhere }]);
    assert_eq!(call("POST", "claim", "nobody", &[], b"").0, 401);
    let (status, a) = call("POST", "claim", &ann, &[], b"");
    assert_eq!(status, 200);
    assert!(!a.to_string().contains("Films"), "a worker must not learn where films are kept");
    assert_eq!(call("POST", "claim", &bob, &[], b"").0, 204, "one film, one worker");

    let lease = a["leaseId"].as_str().unwrap();
    let at = |action: &str| format!("leases/{lease}/{action}");
    assert_eq!(call("GET", &at("source"), &bob, &[], b"").0, 403);
    assert_eq!(call("GET", "leases/../../../state.json/source", &ann, &[], b"").0, 404);
    assert_eq!(call("POST", &at("renew"), &ann, &[], br#"{"stage":"Dancing"}"#).0, 400);

    // A piece in the wrong place is refused, and the reply says where to go on.
    assert_eq!(call("PATCH", &at("result"), &ann, &[(H_OFFSET, "0")], b"half").0, 200);
    let (status, v) = call("PATCH", &at("result"), &ann, &[(H_OFFSET, "0")], b"half");
    assert_eq!((status, v["bytes"].as_u64()), (409, Some(4)));
    assert_eq!(call("GET", &at("result/offset"), &ann, &[], b"").1["bytes"], 4);

    // Junk with the wrong checksum is thrown away; junk with the right one fails the checks.
    let source = sha256_file(&path, || true).unwrap();
    let done = |sha: &str| call("POST", &at("result/complete"), &ann, &[(H_SOURCE_SHA, &source), (H_CANDIDATE_SHA, sha)], b"").0;
    assert_eq!(done("abcd"), 409);
    assert_eq!(call("GET", &at("result/offset"), &ann, &[], b"").1["bytes"], 0);
    let junk = b.home.join("junk");
    std::fs::write(&junk, b"not a film").unwrap();
    assert_eq!(call("PATCH", &at("result"), &ann, &[(H_OFFSET, "0")], b"not a film").0, 200);
    assert_eq!(done(&sha256_file(&junk, || true).unwrap()), 202);
    let mut end = None;
    until("the checks to turn it down", 30, || {
        for u in b.rx.try_iter() {
            if let Update::Finished { state, replaced, .. } = u {
                end = Some((state, replaced));
            }
        }
        end.is_some()
    });
    assert_eq!(end, Some((JobState::Failed, false)));
    assert_eq!(sha256_file(&path, || true).unwrap(), source, "the original must be untouched");
}

/// The other way round: this app joins the original's own server (ci/try-original-server.ps1).
#[test]
#[ignore]
fn help_a_real_server() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let get = |k: &str| std::env::var(k).unwrap();
    let home = std::env::temp_dir().join(format!("optimisarr-test-server-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    std::env::set_var("OPTIMISARR_HOME", &home);
    let engine = Engine { ffmpeg: "ffmpeg".into(), ffprobe: "ffprobe".into(), keep_free: 0 };
    let helper = Helper::new(egui::Context::default(), engine, true);
    helper.join(&get("OPTIMISARR_TEST_SERVER"), &get("OPTIMISARR_TEST_CODE"), 1);
    until("pairing", 30, || {
        let v = helper.view();
        assert!(v.status != Status::NotPaired, "{}", v.detail);
        v.status == Status::Online
    });
    println!("paired as worker {}", helper.view().link.unwrap().worker_id);
    let mut stage = None;
    let mut asked = Instant::now();
    until("a film to be done", get("OPTIMISARR_TEST_SECONDS").parse().unwrap(), || {
        let v = helper.view();
        if let Some(j) = v.jobs.first().filter(|j| stage != Some(j.stage)) {
            stage = Some(j.stage);
            println!("{} · {} · {}", j.title, j.encoder, j.stage.label());
        }
        if asked.elapsed() > Duration::from_secs(2) {
            asked = Instant::now();
            helper.pause(false, false);
        }
        !v.past.is_empty()
    });
    println!("{:?}", helper.view().past[0]);
    assert!(helper.view().past[0].ok);
    helper.leave();
    let _ = std::fs::remove_dir_all(&home);
}

/// For trying the original's own sidecar against this app. Not part of the normal run: it
/// waits for one to join, using OPTIMISARR_TEST_PORT and writing the code to a file.
#[test]
#[ignore]
fn wait_for_a_real_sidecar() {
    let Some(mut b) = bench("sidecar") else { return };
    let port: u16 = std::env::var("OPTIMISARR_TEST_PORT").unwrap().parse().unwrap();
    b.host.sync_door(true, port);
    let path = film(&b.home, 6);
    // Offered before anyone joins, because a sidecar asks at once and then only now and again.
    b.host.set_offers(vec![Offer { spec: spec(&path, 11, "ConservativeHevc"), placement: Placement::Anywhere }]);
    b.host.issue_code();
    std::fs::write(std::env::var("OPTIMISARR_TEST_CODE").unwrap(), b.host.view().code.unwrap().digits).unwrap();
    until("a sidecar to join", 25, || !b.host.view().workers.is_empty());
    println!("joined: {:?}", b.host.view().workers[0]);
    let mut end = None;
    until("its result", 40, || {
        for u in b.rx.try_iter() {
            match u {
                Update::Phase { message, .. } => println!("phase: {message}"),
                Update::Requeued { message, .. } => println!("handed back: {message}"),
                Update::Finished { state, message, checks, .. } => {
                    println!("finished {state:?}: {message}\n{checks:#?}");
                    end = Some(state);
                }
                _ => {}
            }
        }
        end.is_some()
    });
    assert_eq!(end, Some(JobState::Done));
}
