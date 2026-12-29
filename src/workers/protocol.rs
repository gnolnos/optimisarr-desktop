//! What two machines agree on: pairing codes, credentials, leases, versions, and the
//! short list of things an encode command is allowed to say. Pure rules, no networking.
//! The numbers come from the original's own worker protocol (see MECHANICS.md, section 8).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;

pub const DEFAULT_PORT: u16 = 8787;

/// Newest contract the original speaks, and the oldest either side accepts.
pub const HOST_PROTOCOL: u32 = 16;
pub const PROTOCOL_MINIMUM: u32 = 1;
/// What this app claims when it is the helper. Everything up to 9 is implemented here for
/// video; later versions add soundtrack and picture scoring tools this app does not carry.
pub const WORKER_PROTOCOL: u32 = 9;

pub const CODE_DIGITS: usize = 8;
pub const CODE_LIFE_MS: i64 = 5 * 60_000;
pub const CODE_MAX_ATTEMPTS: u32 = 5;

pub const HEARTBEAT_SECS: u64 = 30;
pub const OFFLINE_AFTER_MS: i64 = 2 * 60_000;
pub const LEASE_MS: i64 = OFFLINE_AFTER_MS + 3 * 60_000;

pub const COOLDOWN_MS: i64 = 10 * 60_000;
pub const COOLDOWN_MAX_MS: i64 = 6 * 3_600_000;
pub const MAX_REFUSING_WORKERS: usize = 3;
pub const PREFER_WORKER_HOLD_MS: i64 = 10 * 60_000;

pub const CHUNK_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_CONCURRENCY: u32 = 4;
pub const MAX_FAILURE_CHARS: usize = 8_000;
pub const REMOTE_PROGRESS_CEILING: f64 = 0.99;

pub const INPUT: &str = "{{input}}";
pub const OUTPUT: &str = "{{output}}";

pub const H_SOURCE_SHA: &str = "X-Optimisarr-Source-Sha256";
pub const H_CANDIDATE_SHA: &str = "X-Optimisarr-Candidate-Sha256";
pub const H_OFFSET: &str = "X-Optimisarr-Offset";
pub const H_JOB: &str = "X-Optimisarr-Job-Id";

// ── secrets ───────────────────────────────────────────────────────────────────

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).expect("the operating system must be able to supply random numbers");
    buf
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16
            | (*chunk.get(1).unwrap_or(&0) as u32) << 8
            | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..=chunk.len() {
            out.push(ALPHABET[(n >> (18 - 6 * i)) as usize & 63] as char);
        }
    }
    out
}

/// 32 random bytes. Shown to the worker once; only its fingerprint is ever stored here.
pub fn new_credential() -> String {
    base64url(&random_bytes::<32>())
}

pub fn fingerprint(credential: &str) -> String {
    hex(&Sha256::digest(credential.as_bytes())).to_uppercase()
}

pub fn same_secret(a: &str, b: &str) -> bool {
    let (a, b) = (Sha256::digest(a.as_bytes()), Sha256::digest(b.as_bytes()));
    a.iter().zip(b.iter()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// A random identifier in the shape of a UUID, which is what the original's workers expect.
pub fn new_lease_id() -> String {
    let mut b = random_bytes::<16>();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex(&b);
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

pub fn sha256_file(path: &Path, keep_going: impl Fn() -> bool) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        if !keep_going() {
            return Err(std::io::Error::other("stopped"));
        }
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(hex(&hasher.finalize()));
        }
        hasher.update(&buf[..n]);
    }
}

// ── pairing ───────────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct PairingCode {
    pub digits: String,
    pub expires_ms: i64,
    failed: u32,
    redeemed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Redemption {
    Accepted,
    Incorrect,
    Expired,
    AlreadyUsed,
    TooManyAttempts,
}

impl PairingCode {
    pub fn issue(now_ms: i64) -> Self {
        // Rejection keeps every code equally likely.
        let space = 10u32.pow(CODE_DIGITS as u32);
        let limit = u32::MAX - u32::MAX % space;
        let n = loop {
            let n = u32::from_le_bytes(random_bytes::<4>());
            if n < limit {
                break n % space;
            }
        };
        Self::with_digits(format!("{n:0width$}", width = CODE_DIGITS), now_ms)
    }

    fn with_digits(digits: String, now_ms: i64) -> Self {
        Self {
            digits,
            expires_ms: now_ms + CODE_LIFE_MS,
            failed: 0,
            redeemed: false,
        }
    }

    pub fn usable(&self, now_ms: i64) -> bool {
        !self.redeemed && self.failed < CODE_MAX_ATTEMPTS && now_ms < self.expires_ms
    }

    pub fn grouped(&self) -> String {
        format!("{} {}", &self.digits[..4], &self.digits[4..])
    }

    pub fn redeem(&mut self, typed: &str, now_ms: i64) -> Redemption {
        if self.redeemed {
            return Redemption::AlreadyUsed;
        }
        if self.failed >= CODE_MAX_ATTEMPTS {
            return Redemption::TooManyAttempts;
        }
        if now_ms >= self.expires_ms {
            return Redemption::Expired;
        }
        let digits: String = typed.chars().filter(char::is_ascii_digit).collect();
        if same_secret(&digits, &self.digits) {
            self.redeemed = true;
            Redemption::Accepted
        } else {
            self.failed += 1;
            Redemption::Incorrect
        }
    }
}

// ── versions ──────────────────────────────────────────────────────────────────

pub fn negotiate(worker_min: u32, worker_max: u32) -> Result<u32, String> {
    if worker_min > worker_max {
        return Err(format!("The worker reported a backwards version range ({worker_min} to {worker_max})."));
    }
    if worker_max < PROTOCOL_MINIMUM {
        return Err("The worker is too old for this app. Update the worker.".into());
    }
    if worker_min > HOST_PROTOCOL {
        return Err("The worker is newer than this app understands. Update this app.".into());
    }
    Ok(worker_max.min(HOST_PROTOCOL))
}

/// The oldest worker that will accept this command.
pub fn minimum_protocol(args: &[String]) -> u32 {
    let has = |f: &dyn Fn(&str) -> bool| args.iter().any(|a| f(a));
    if has(&|a| a == "-qp_i" || a == "-qp_p") {
        16
    } else if has(&|a| a == "-g") {
        15
    } else if has(&|a| a.starts_with("-b:a:")) {
        12
    } else if has(&|a| a.starts_with("-c:s:")) {
        4
    } else {
        1
    }
}

// ── hand-backs ────────────────────────────────────────────────────────────────

pub fn cooldown_ms(refusals: u32) -> i64 {
    let doublings = refusals.saturating_sub(1).min(10);
    (COOLDOWN_MS << doublings).min(COOLDOWN_MAX_MS)
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Handback {
    pub job_id: u64,
    pub worker_id: u32,
    pub refusals: u32,
    pub refused_at: i64,
    pub capacity_at: i64,
}

pub fn may_offer(handbacks: &[Handback], job_id: u64, worker_id: u32, now_ms: i64) -> bool {
    let refusing = handbacks
        .iter()
        .filter(|h| h.job_id == job_id && h.refusals > 0)
        .count();
    if refusing >= MAX_REFUSING_WORKERS {
        return false;
    }
    match handbacks.iter().find(|h| h.job_id == job_id && h.worker_id == worker_id) {
        None => true,
        Some(h) => {
            (h.refusals == 0 || now_ms - h.refused_at >= cooldown_ms(h.refusals))
                && (h.capacity_at == 0 || now_ms - h.capacity_at >= COOLDOWN_MS)
        }
    }
}

pub fn scratch_needed(source: u64) -> u64 {
    source.saturating_add(source / 2)
}

// ── the command a worker is willing to run ────────────────────────────────────

const FLAGS: &[&str] = &["-y", "-nostats", "-xerror"];
const VALUED: &[&str] = &[
    "-progress", "-threads", "-fflags", "-i", "-map", "-map_metadata", "-metadata",
    "-disposition:v:0", "-c", "-c:v", "-c:v:0", "-c:a", "-c:s", "-filter:v:0", "-vf", "-crf",
    "-preset", "-q:v", "-qp", "-qp_i", "-qp_p", "-cq", "-rc", "-b:v", "-b:a", "-ac",
    "-global_quality", "-rc_mode", "-quality", "-lossless", "-tune", "-maxrate", "-minrate",
    "-bufsize", "-x264-params", "-x265-params", "-spatial-aq", "-temporal-aq", "-fps_mode",
    "-enc_time_base:v:0", "-itsoffset", "-ss", "-t", "-movflags", "-hwaccel",
    "-hwaccel_output_format", "-init_hw_device", "-filter_hw_device", "-vaapi_device",
    "-extra_hw_frames", "-color_range:v:0", "-bsf:v:0", "-g",
];
/// Options beyond protocol 9 that this app's worker mode accepts all the same. It tells a
/// host so, and an original server simply ignores the extra line.
pub const EXTRA_OPTIONS: &[&str] = &["-g", "-qp_i", "-qp_p", "-b:a:N"];

const VAAPI_DEVICE: &str = "/dev/dri/renderD128";
const MAX_GOP: u32 = 20_000;

/// A whole number written the plain way: no sign, no leading zero.
fn plain_number(text: &str) -> Option<u32> {
    let n = text.parse::<u32>().ok()?;
    (n.to_string() == text).then_some(n)
}

/// A backslash that is not escaping something FFmpeg's filter syntax escapes is a Windows path.
fn looks_like_path(value: &str) -> bool {
    if value.contains('/') || value.starts_with('~') {
        return true;
    }
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some(n) if ",:'\\[];".contains(n) => {}
                _ => return true,
            }
        }
    }
    false
}

/// Checks a command that arrived over the network before it is allowed near FFmpeg. The other
/// machine chooses how to encode; it never gets to name a file here.
pub fn check_command(args: &[String], extension: &str, vaapi_ok: bool) -> Result<(), String> {
    let ext = extension.trim_start_matches('.');
    if ext.is_empty() || ext.len() > 8 || !ext.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(format!("'{extension}' is not a plain file extension"));
    }
    let Some((last, body)) = args.split_last() else {
        return Err("the command is empty".into());
    };
    if *last != format!("{OUTPUT}.{ext}") {
        return Err(format!("the command writes somewhere unexpected: '{last}'"));
    }
    let mut inputs = 0;
    let mut i = 0;
    while i < body.len() {
        let option = body[i].as_str();
        if FLAGS.contains(&option) {
            i += 1;
            continue;
        }
        let subtitle_track = option.strip_prefix("-c:s:").and_then(plain_number).is_some();
        let audio_track = option
            .strip_prefix("-b:a:")
            .and_then(plain_number)
            .is_some_and(|n| n < 8);
        if !VALUED.contains(&option) && !subtitle_track && !audio_track {
            return Err(format!("unknown option '{option}'"));
        }
        let Some(value) = body.get(i + 1).map(String::as_str) else {
            return Err(format!("'{option}' has no value"));
        };
        let ok = match option {
            "-i" => {
                inputs += 1;
                value == INPUT
            }
            "-itsoffset" => value
                .parse::<f64>()
                .is_ok_and(|v| v.is_finite() && (0.0..=86_400.0).contains(&v)),
            "-g" => plain_number(value).is_some_and(|n| (1..=MAX_GOP).contains(&n)),
            "-qp_i" | "-qp_p" => plain_number(value).is_some_and(|n| n <= 51),
            "-color_range:v:0" => matches!(value, "tv" | "pc"),
            "-bsf:v:0" => matches!(
                value,
                "h264_metadata=video_full_range_flag=0" | "h264_metadata=video_full_range_flag=1"
            ),
            "-vaapi_device" => vaapi_ok && value == VAAPI_DEVICE,
            "-extra_hw_frames" => value == "16",
            "-init_hw_device" => value == "qsv=hw",
            "-filter_hw_device" => value == "hw",
            "-hwaccel_output_format" => {
                matches!(value, "cuda" | "qsv") || (vaapi_ok && value == "vaapi")
            }
            "-hwaccel" => {
                matches!(value, "cuda" | "d3d11va" | "qsv" | "dxva2" | "videotoolbox")
                    || (vaapi_ok && value == "vaapi")
            }
            _ if audio_track => value
                .strip_suffix('k')
                .and_then(plain_number)
                .is_some_and(|n| (8..=512).contains(&n)),
            _ => !value.contains(INPUT) && !value.contains(OUTPUT) && !looks_like_path(value),
        };
        if !ok {
            return Err(format!("'{option}' was given a value that is not allowed: '{value}'"));
        }
        i += 2;
    }
    if inputs == 1 {
        Ok(())
    } else {
        Err(format!("the command reads {inputs} files instead of one"))
    }
}

pub fn fill_in(args: &[String], input: &Path, output_stem: &Path) -> Vec<String> {
    let input = input.to_string_lossy();
    let output = output_stem.to_string_lossy();
    args.iter()
        .map(|a| a.replace(INPUT, &input).replace(OUTPUT, &output))
        .collect()
}

// ── time on the wire ──────────────────────────────────────────────────────────

/// Milliseconds since 1970 as `2026-01-02T03:04:05.678Z`.
pub fn iso_utc(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let rest = ms.rem_euclid(86_400_000);
    // Civil date from a day count, counting years from March so the leap day falls last.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3_600_000,
        rest / 60_000 % 60,
        rest / 1000 % 60,
        rest % 1000
    )
}

// ── messages ──────────────────────────────────────────────────────────────────

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Capabilities {
    pub operating_system: String,
    pub architecture: String,
    pub protocol_minimum: u32,
    pub protocol_maximum: u32,
    #[serde(deserialize_with = "null_default")]
    pub video_encoders: Vec<String>,
    #[serde(deserialize_with = "null_default")]
    pub audio_encoders: Vec<String>,
    #[serde(deserialize_with = "null_default")]
    pub hardware_decoders: Vec<String>,
    pub vmaf: String,
    pub free_scratch_bytes: i64,
    pub max_concurrency: i64,
    pub sidecar_version: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub extra_options: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct PairRequest {
    pub code: String,
    pub name: String,
    #[serde(flatten)]
    pub capabilities: Capabilities,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PairReply {
    pub worker_id: u32,
    pub credential: String,
    pub protocol_version: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Heartbeat {
    #[serde(flatten)]
    pub capabilities: Capabilities,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_busy_fraction: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_busy_fraction: Option<f64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct HeartbeatReply {
    pub worker_id: u32,
    pub protocol_version: u32,
    pub server_time_utc: String,
    pub heartbeat_interval_seconds: u64,
    pub draining: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Quality {
    pub measure: bool,
    pub model: String,
    pub frame_subsample: u32,
    pub clip_vmaf: bool,
    pub minimum_harmonic_mean: f64,
    pub minimum_minimum: f64,
    pub commands: Vec<Vec<String>>,
    pub sampling: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct FullVerification {
    pub version: u32,
    pub id: String,
    pub measure_audio: bool,
    pub measure_audio_quality: bool,
    pub count_video_frames: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct SourceMedia {
    pub video_codec: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration_seconds: Option<f64>,
    pub container: Option<String>,
    pub audio_codecs: Option<String>,
    pub pixel_format: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Assignment {
    pub lease_id: String,
    pub job_id: u64,
    pub title: String,
    pub source_bytes: u64,
    pub video_encoder: Option<String>,
    pub audio_encoder: Option<String>,
    pub image_encoder: Option<String>,
    pub vmaf: String,
    pub expires_utc: String,
    pub renew_within_seconds: u64,
    pub arguments: Vec<String>,
    pub output_extension: String,
    pub quality: Quality,
    pub search: Option<serde_json::Value>,
    pub perceptual_search: Option<serde_json::Value>,
    pub full_verification: Option<FullVerification>,
    pub max_candidate_bytes: Option<u64>,
    pub min_candidate_bytes: Option<u64>,
    pub source_media: Option<SourceMedia>,
    /// The original sends its media kind as a number: 1 video, 2 audio, 3 image.
    pub kind: serde_json::Value,
}

impl Assignment {
    pub fn is_video(&self) -> bool {
        self.kind.is_null() || self.kind.as_u64() == Some(1) || self.kind.as_str() == Some("Video")
    }
    pub fn is_audio(&self) -> bool {
        self.kind.as_u64() == Some(2) || self.kind.as_str() == Some("Audio")
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    FetchingSource,
    Encoding,
    Measuring,
    Delivering,
}

impl Stage {
    pub fn label(self) -> &'static str {
        match self {
            Stage::FetchingSource => "Copying the original over",
            Stage::Encoding => "Encoding",
            Stage::Measuring => "Checking the result",
            Stage::Delivering => "Sending the result back",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Renewal {
    pub stage: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoded_seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_busy_fraction: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_busy_fraction: Option<f64>,
}

fn null_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &str) -> Vec<String> {
        text.split(' ').map(String::from).collect()
    }

    #[test]
    fn a_code_works_once_and_ignores_spacing() {
        let mut code = PairingCode::with_digits("01234567".into(), 0);
        assert_eq!(code.grouped(), "0123 4567");
        assert_eq!(code.redeem("0123 4567", 1), Redemption::Accepted);
        assert_eq!(code.redeem("01234567", 2), Redemption::AlreadyUsed);
        assert!(!code.usable(2));
    }

    #[test]
    fn a_code_dies_after_five_minutes_or_five_misses() {
        let mut code = PairingCode::with_digits("01234567".into(), 0);
        assert_eq!(code.redeem("01234567", CODE_LIFE_MS), Redemption::Expired);
        let mut code = PairingCode::with_digits("01234567".into(), 0);
        for _ in 0..5 {
            assert_eq!(code.redeem("11111111", 1), Redemption::Incorrect);
        }
        assert_eq!(code.redeem("01234567", 1), Redemption::TooManyAttempts);
    }

    #[test]
    fn issued_codes_are_always_eight_digits() {
        for _ in 0..500 {
            let c = PairingCode::issue(0);
            assert_eq!(c.digits.len(), CODE_DIGITS);
            assert!(c.digits.chars().all(|c| c.is_ascii_digit()));
        }
    }

    #[test]
    fn credentials_are_43_characters_and_stored_only_as_a_fingerprint() {
        let c = new_credential();
        assert_eq!(c.len(), 43);
        assert_ne!(c, new_credential());
        assert_eq!(fingerprint(&c).len(), 64);
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
        assert_eq!(base64url(b"abc"), "YWJj");
        assert_eq!(new_lease_id().len(), 36);
    }

    #[test]
    fn versions_settle_on_the_highest_both_speak() {
        assert_eq!(negotiate(1, 16), Ok(16));
        assert_eq!(negotiate(1, 5), Ok(5));
        assert_eq!(negotiate(3, 99), Ok(16));
        assert!(negotiate(17, 20).is_err());
        assert!(negotiate(4, 2).is_err());
        assert!(negotiate(0, 0).is_err());
    }

    #[test]
    fn a_refused_job_waits_longer_each_time_and_three_machines_end_it() {
        assert_eq!(cooldown_ms(1), 600_000);
        assert_eq!(cooldown_ms(2), 1_200_000);
        assert_eq!(cooldown_ms(20), COOLDOWN_MAX_MS);
        let h = |w, refusals| Handback { job_id: 7, worker_id: w, refusals, refused_at: 1000, capacity_at: 0 };
        assert!(!may_offer(&[h(1, 1)], 7, 1, 1000 + 599_999));
        assert!(may_offer(&[h(1, 1)], 7, 1, 1000 + 600_000));
        assert!(may_offer(&[h(1, 1), h(2, 5)], 7, 3, 1001));
        assert!(!may_offer(&[h(1, 1), h(2, 1), h(3, 1)], 7, 4, i64::MAX));
    }

    #[test]
    fn commands_cannot_name_files_on_this_computer() {
        let good = args("-y -progress pipe:1 -nostats -i {{input}} -map 0:v:0 -c:v:0 libx265 -crf 24 {{output}}.mp4");
        assert_eq!(check_command(&good, "mp4", false), Ok(()));
        assert_eq!(check_command(&good, ".mp4", false), Ok(()));
        for bad in [
            "-i /etc/passwd {{output}}.mp4",
            "-i {{input}} -i {{input}} {{output}}.mp4",
            "-i {{input}} C:\\out.mp4",
            "-i {{input}} -metadata C:\\Windows\\x {{output}}.mp4",
            "-i {{input}} -metadata ~root {{output}}.mp4",
            "-i {{input}} -vf movie=a/b {{output}}.mp4",
            "-i {{input}} -f tee {{output}}.mp4",
            "-i {{input}} -vaapi_device /dev/dri/renderD128 {{output}}.mp4",
            "-i {{input}} -g 0 {{output}}.mp4",
            "-i {{input}} -qp_i 52 {{output}}.mp4",
            "-i {{input}} -b:a:9 96k {{output}}.mp4",
            "-i {{input}} {{output}}.mkv",
            "-nostats {{output}}.mp4",
        ] {
            assert!(check_command(&args(bad), "mp4", false).is_err(), "{bad}");
        }
        // A filter may escape a comma without being mistaken for a Windows path.
        assert!(check_command(&args("-i {{input}} -vf select=a\\,b {{output}}.mp4"), "mp4", false).is_ok());
        assert!(check_command(&good, "m/4", false).is_err());
    }

    #[test]
    fn newer_options_need_newer_workers() {
        assert_eq!(minimum_protocol(&args("-crf 24")), 1);
        assert_eq!(minimum_protocol(&args("-c:s:0 ass")), 4);
        assert_eq!(minimum_protocol(&args("-g 250")), 15);
        assert_eq!(minimum_protocol(&args("-qp_i 24")), 16);
    }

    #[test]
    fn times_are_written_the_way_both_sides_read_them() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_utc(1_709_210_096_789), "2024-02-29T12:34:56.789Z");
    }

    #[test]
    fn an_original_server_message_can_be_read() {
        let a: Assignment = serde_json::from_str(
            r#"{"leaseId":"x","jobId":5,"title":"a.mkv","sourceBytes":9,"videoEncoder":"libx265","vmaf":"None",
            "expiresUtc":"2026-01-01T00:00:00+00:00","renewWithinSeconds":30,"arguments":["-y"],"outputExtension":"mp4",
            "quality":{"measure":false,"model":"m","frameSubsample":1,"clipVmaf":true,"minimumHarmonicMean":93,"minimumMinimum":80,"commands":[],"sampling":"None","framePairedCommands":null},
            "search":null,"fullVerification":{"version":1,"id":"y","measureAudio":false,"measureAudioQuality":false,"soundtrackQuality":null,"countVideoFrames":true,"image":null,"kind":1},
            "maxCandidateBytes":8,"minCandidateBytes":null,"sourceMedia":null,"kind":1,"audioEncoder":null}"#,
        )
        .unwrap();
        assert!(a.is_video());
        assert!(a.full_verification.unwrap().count_video_frames);
    }
}
