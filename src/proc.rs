//! Running FFmpeg and FFprobe. Always an argument list, never a shell line, and never a
//! console window popping up over what the person is doing.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Set when the window closes, so no encoder is left running with nobody to collect it.
pub static SHUTDOWN: AtomicBool = AtomicBool::new(false);
static CHILDREN: AtomicUsize = AtomicUsize::new(0);
const STUCK: Duration = Duration::from_secs(30 * 60);
/// A process caught inside a hung graphics driver cannot be ended, not even by the system.
/// After this long it is left behind, so the app itself never hangs with it.
const LET_GO: Duration = Duration::from_secs(5);

pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Ask every running encode to stop and give them a moment to do it.
pub fn shut_down(wait: Duration) {
    SHUTDOWN.store(true, Ordering::SeqCst);
    let until = Instant::now() + wait;
    while CHILDREN.load(Ordering::SeqCst) > 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(40));
    }
}

#[derive(Default, Clone, Debug)]
pub struct Progress {
    pub seconds: f64,
    pub speed: String,
    pub fps: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Ended {
    Ok,
    /// Stopped because the caller's flag was raised, or because the app is closing.
    Stopped,
    /// The output grew past the byte limit it was given.
    TooBig(u64),
    Failed(String),
}

struct Counted;
impl Counted {
    fn new() -> Self {
        CHILDREN.fetch_add(1, Ordering::SeqCst);
        Counted
    }
}
impl Drop for Counted {
    fn drop(&mut self) {
        CHILDREN.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Run one encode to its end, reporting progress and honouring a stop flag and a size limit.
pub fn encode(
    ffmpeg: &str,
    args: &[String],
    stop: &AtomicBool,
    limit: Option<(PathBuf, u64)>,
    mut on_progress: impl FnMut(&Progress),
) -> Ended {
    let mut child = match command(ffmpeg)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return Ended::Failed(format!("FFmpeg could not start: {e}")),
    };
    let _counted = Counted::new();

    let tail = Arc::new(Mutex::new(Vec::<String>::new()));
    let err_thread = child.stderr.take().map(|err| {
        let tail = tail.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(err).split(b'\n').map_while(Result::ok) {
                let text = String::from_utf8_lossy(&line).trim().to_string();
                if text.is_empty() {
                    continue;
                }
                if let Ok(mut t) = tail.lock() {
                    if t.last() == Some(&text) {
                        continue;
                    }
                    t.push(text);
                    if t.len() > 12 {
                        t.remove(0);
                    }
                }
            }
        })
    });

    let (tx, rx) = channel::<String>();
    if let Some(out) = child.stdout.take() {
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
    }

    let mut progress = Progress::default();
    let mut last_size_check = Instant::now();
    let mut reached = (0.0, Instant::now());
    let mut ended: Option<Ended> = None;
    let mut open = true;
    let mut told_to_stop: Option<Instant> = None;
    let status = loop {
        if ended.is_some() {
            if told_to_stop.get_or_insert_with(Instant::now).elapsed() > LET_GO {
                return ended.unwrap_or(Ended::Stopped);
            }
        }
        if open {
            match rx.recv_timeout(Duration::from_millis(150)) {
                Ok(line) => {
                    if let Some((key, value)) = line.split_once('=') {
                        match key.trim() {
                            // Both keys hold microseconds, whatever the second one is called.
                            "out_time_us" | "out_time_ms" => {
                                if let Ok(us) = value.trim().parse::<f64>() {
                                    progress.seconds = (us / 1_000_000.0).max(0.0);
                                }
                            }
                            "speed" => progress.speed = value.trim().to_string(),
                            "fps" => progress.fps = value.trim().to_string(),
                            "progress" => on_progress(&progress),
                            _ => {}
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => open = false,
            }
        } else {
            std::thread::sleep(Duration::from_millis(50));
        }
        if ended.is_none() && (stop.load(Ordering::Relaxed) || SHUTDOWN.load(Ordering::Relaxed)) {
            ended = Some(Ended::Stopped);
            let _ = child.kill();
        }
        if progress.seconds > reached.0 {
            reached = (progress.seconds, Instant::now());
        }
        if ended.is_none() && reached.1.elapsed() > STUCK {
            // A graphics driver can hang without FFmpeg ever noticing.
            ended = Some(Ended::Failed("FFmpeg made no progress for half an hour, so it was stopped".into()));
            let _ = child.kill();
        }
        if ended.is_none() && last_size_check.elapsed() > Duration::from_secs(2) {
            last_size_check = Instant::now();
            if let Some((path, max)) = &limit {
                let now = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
                if now > *max {
                    ended = Some(Ended::TooBig(now));
                    let _ = child.kill();
                }
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(_) => break None,
        }
    };
    if let Some(t) = err_thread {
        let _ = t.join();
    }
    if let Some(e) = ended {
        return e;
    }
    if status.map(|s| s.success()).unwrap_or(false) {
        if let Some((path, max)) = &limit {
            let now = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            if now > *max {
                return Ended::TooBig(now);
            }
        }
        return Ended::Ok;
    }
    let text = tail.lock().map(|t| t.join("\n")).unwrap_or_default();
    Ended::Failed(if text.is_empty() {
        "FFmpeg stopped without saying why".into()
    } else {
        text
    })
}

pub struct Captured {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Run a short tool and keep what it printed. Stops with the flag, with the app, or after
/// `limit` for something that ought to be quick.
pub fn capture(
    program: &str,
    args: &[String],
    dir: Option<&std::path::Path>,
    stop: &AtomicBool,
    limit: Option<Duration>,
) -> Captured {
    let started = Instant::now();
    let failed = |why: String| Captured {
        ok: false,
        stdout: String::new(),
        stderr: why,
    };
    let mut cmd = command(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(d) = dir {
        cmd.current_dir(d);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return failed(format!("could not start {program}: {e}")),
    };
    let _counted = Counted::new();
    let read = |mut pipe: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).to_string()
        })
    };
    let out = child.stdout.take().map(|p| read(Box::new(p)));
    let err = child.stderr.take().map(|p| read(Box::new(p)));
    let mut stopped: Option<Instant> = None;
    let status = loop {
        let late = limit.is_some_and(|l| started.elapsed() > l);
        if stopped.is_none() && (late || stop.load(Ordering::Relaxed) || SHUTDOWN.load(Ordering::Relaxed)) {
            stopped = Some(Instant::now());
            let _ = child.kill();
        }
        if stopped.is_some_and(|t| t.elapsed() > LET_GO) {
            return failed(format!("{program} would not stop"));
        }
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) => std::thread::sleep(Duration::from_millis(15)),
            Err(_) => break None,
        }
    };
    let join = |t: Option<std::thread::JoinHandle<String>>| t.and_then(|t| t.join().ok()).unwrap_or_default();
    Captured {
        ok: stopped.is_none() && status.map(|s| s.success()).unwrap_or(false),
        stdout: join(out),
        stderr: join(err),
    }
}

/// Free space where this folder lives, or `None` when the system will not say.
pub fn free_bytes(path: &std::path::Path) -> Option<u64> {
    let mut at = path.to_path_buf();
    loop {
        if at.exists() {
            return fs4::available_space(&at).ok();
        }
        if !at.pop() {
            return None;
        }
    }
}
