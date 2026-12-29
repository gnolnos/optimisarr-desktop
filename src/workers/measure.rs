//! Facts a careful server asks for before it trusts a result: what both files contain, whether
//! the new one decodes, and where its packets sit in time. Only measurements are sent, never a
//! verdict; judging them is the server's business.

use super::protocol::{Assignment, FullVerification};
use crate::proc;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::AtomicBool;

const MAX_DECODE_ERRORS: usize = 100;

pub struct Tools<'a> {
    pub ffmpeg: &'a str,
    pub ffprobe: &'a str,
    pub folder: &'a Path,
    pub stop: &'a AtomicBool,
}

impl Tools<'_> {
    /// Runs inside the job's own folder with bare file names, so nothing that is sent back
    /// mentions a folder, or a user name, from this computer.
    fn run(&self, program: &str, args: &[&str]) -> proc::Captured {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        proc::capture(program, &args, Some(self.folder), self.stop, None)
    }

    fn probe(&self, file: &str) -> Option<String> {
        let args = ["-v", "error", "-print_format", "json", "-show_format", "-show_streams", file];
        let out = self.run(self.ffprobe, &args);
        (out.ok && !out.stdout.trim().is_empty()).then_some(out.stdout)
    }

    fn packets(&self, file: &str, stream: &str, fill_in: bool) -> Value {
        let mut args = if fill_in { vec!["-fflags", "+genpts"] } else { vec![] };
        args.extend([
            "-v", "error", "-select_streams", stream, "-show_entries",
            "packet=pts_time,dts_time,duration_time", "-of", "csv=p=0", file,
        ]);
        let out = self.run(self.ffprobe, &args);
        if out.ok { packet_facts(&out.stdout) } else { packet_facts("") }
    }

    fn frames(&self, file: &str) -> Option<u32> {
        let args = [
            "-v", "error", "-threads", "4", "-select_streams", "V:0", "-count_frames",
            "-show_entries", "stream=nb_read_frames", "-of", "csv=p=0", file,
        ];
        let out = self.run(self.ffprobe, &args);
        out.stdout.trim().trim_end_matches(',').parse().ok().filter(|_| out.ok)
    }

    fn decode(&self, file: &str) -> Value {
        let args = [
            "-nostdin", "-v", "error", "-threads", "4", "-i", file, "-map", "0:V?", "-map", "0:a?",
            "-fps_mode:v", "passthrough", "-enc_time_base:v", "demux", "-max_interleave_delta", "1",
            "-f", "null", "-",
        ];
        let out = self.run(self.ffmpeg, &args);
        let (count, first) = decode_errors(&out.stderr);
        let (count, first) = match (out.ok, count) {
            (false, 0) => (1, Some("FFmpeg could not decode the file to its end".to_string())),
            _ => (count, first),
        };
        json!({ "healthy": count == 0, "error": first, "errorCount": count })
    }

    fn loudness(&self, file: &str) -> Value {
        let args = [
            "-nostdin", "-hide_banner", "-nostats", "-v", "info", "-i", file, "-map", "0:a:0",
            "-af", "ebur128=peak=true", "-f", "null", "-",
        ];
        let out = self.run(self.ffmpeg, &args);
        if out.ok { loudness_facts(&out.stderr) } else { loudness_facts("") }
    }
}

/// Why this app cannot do a job it was offered, if it cannot.
pub fn unsupported(a: &Assignment) -> Option<&'static str> {
    if !a.is_video() && !a.is_audio() {
        return Some("This worker encodes video and music, not pictures.");
    }
    if a.search.is_some() || a.perceptual_search.is_some() {
        return Some("This worker cannot run a quality search. Use a fixed quality for this library.");
    }
    if let Some(f) = &a.full_verification {
        if !matches!(f.version, 1 | 2) || f.measure_audio_quality {
            return Some("This worker does not have the scoring tools this job's checks ask for.");
        }
    }
    None
}

pub fn evidence(
    tools: &Tools,
    contract: &FullVerification,
    source: &str,
    result: &str,
    source_sha: &str,
    result_sha: &str,
) -> Value {
    let music = contract.version == 2;
    let picture = |file, fill| if music { Value::Null } else { tools.packets(file, "V:0", fill) };
    let source_probe = tools.probe(source);
    let result_probe = tools.probe(result);
    let missing = source_probe.is_none() || result_probe.is_none();
    let has_audio = music
        || source_probe
            .as_deref()
            .and_then(|p| serde_json::from_str::<Value>(p).ok())
            .and_then(|v| v["streams"].as_array().cloned())
            .is_some_and(|s| s.iter().any(|s| s["codec_type"] == "audio"));
    let count = contract.count_video_frames && !music;
    let loud = |file| if contract.measure_audio && has_audio { tools.loudness(file) } else { Value::Null };
    json!({
        "contractId": contract.id,
        "sourceSha256": source_sha,
        "candidateSha256": result_sha,
        "sourceProbe": source_probe,
        "candidateProbe": result_probe,
        "decode": tools.decode(result),
        "sourceVideo": picture(source, true),
        "candidateVideo": picture(result, false),
        "sourceAudio": tools.packets(source, "a:0", false),
        "candidateAudio": if music { tools.packets(result, "a:0", false) } else { Value::Null },
        "sourceDecodedFrameCount": count.then(|| tools.frames(source)).flatten(),
        "candidateDecodedFrameCount": count.then(|| tools.frames(result)).flatten(),
        "sourceLoudness": loud(source),
        "candidateLoudness": loud(result),
        "error": missing.then_some("Full verification could not complete: a file could not be read."),
    })
}

/// Reads `pts,dts,duration` lines. A picture shown last is not always written last, so the end
/// is taken from the packet with the latest time rather than from the last line.
fn packet_facts(csv: &str) -> Value {
    let seconds = |field: Option<&&str>| {
        field
            .and_then(|f| f.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
    };
    let (mut count, mut backward) = (0u32, 0u32);
    let mut detail: Option<String> = None;
    let (mut first_pts, mut first_dts): (Option<f64>, Option<f64>) = (None, None);
    let mut last: Option<(f64, f64)> = None;
    let mut previous: Option<f64> = None;
    for line in csv.lines().filter(|l| !l.trim().is_empty()) {
        let fields: Vec<&str> = line.split(',').collect();
        let (pts, dts) = (seconds(fields.first()), seconds(fields.get(1)));
        if pts.is_some() || dts.is_some() {
            count += 1;
        }
        if let Some(p) = pts {
            first_pts = Some(first_pts.map_or(p, |f| f.min(p)));
            let end = p + seconds(fields.get(2)).unwrap_or(0.0).max(0.0);
            last = match last {
                Some((at, _)) if p < at => last,
                Some((at, until)) if p == at => Some((at, until.max(end))),
                _ => Some((p, end)),
            };
        }
        if let Some(d) = dts {
            first_dts = Some(first_dts.map_or(d, |f| f.min(d)));
            if let Some(before) = previous.filter(|b| d < *b) {
                backward += 1;
                detail.get_or_insert_with(|| format!("a decode time went back from {before}s to {d}s"));
            }
            previous = Some(d);
        }
    }
    if count == 0 {
        return json!({ "measured": false, "nonMonotonicCount": 0, "firstRegressionDetail": null, "lastPresentationSeconds": null });
    }
    json!({
        "measured": true,
        "nonMonotonicCount": backward,
        "firstRegressionDetail": detail,
        "lastPresentationSeconds": last.map(|l| l.1),
        "packetCount": count,
        "firstPresentationSeconds": first_pts.or(first_dts),
    })
}

/// One line per damaged frame. A remark about equal timestamps is not damage.
fn decode_errors(stderr: &str) -> (usize, Option<String>) {
    let mut count = 0;
    let mut first = None;
    let mut last_counted = false;
    for line in stderr.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some((_, rest)) = line.split_once("Last message repeated ") {
            if last_counted {
                let n = rest.split_whitespace().next().and_then(|n| n.parse::<usize>().ok());
                count += n.unwrap_or(1);
            }
            continue;
        }
        last_counted = !line.to_lowercase().contains("non monotonically increasing dts");
        if last_counted {
            count += 1;
            first.get_or_insert_with(|| line.to_string());
        }
    }
    (count.min(MAX_DECODE_ERRORS), first)
}

fn loudness_facts(stderr: &str) -> Value {
    // Only the final summary counts; the running figures before it use the same words.
    let summary = stderr.rfind("Summary:").map(|i| &stderr[i..]).unwrap_or("");
    let value = |label: &str, unit: &str| {
        summary
            .lines()
            .rev()
            .filter_map(|l| l.trim().strip_prefix(label)?.trim().strip_suffix(unit))
            .map(|v| v.trim().to_string())
            .next()
    };
    let lufs = value("I:", "LUFS").and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite());
    let peak = value("Peak:", "dBFS");
    let silent = peak.as_deref() == Some("-inf");
    match lufs {
        Some(l) => json!({
            "measured": true,
            "integratedLufs": l,
            "truePeakDbtp": peak.and_then(|p| p.parse::<f64>().ok()).filter(|v| v.is_finite()),
            "truePeakIsSilent": silent,
            "error": null
        }),
        None => json!({ "measured": false, "integratedLufs": null, "truePeakDbtp": null, "error": "Loudness could not be measured." }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_is_the_latest_picture_not_the_last_packet() {
        // B-frames: the packet order is 0, 3, 1, 2.
        let f = packet_facts("0.0,-0.2,0.1\n0.3,-0.1,0.1\n0.1,0.0,0.1\n0.2,0.1,0.1\n");
        assert_eq!(f["packetCount"], 4);
        assert_eq!(f["nonMonotonicCount"], 0);
        assert_eq!(f["lastPresentationSeconds"], 0.4);
        assert_eq!(f["firstPresentationSeconds"], 0.0);
    }

    #[test]
    fn a_backward_step_is_counted_and_an_empty_scan_is_not_evidence() {
        assert_eq!(packet_facts("1,1,1\n0,0.5,1\n")["nonMonotonicCount"], 1);
        assert_eq!(packet_facts("")["measured"], false);
        assert_eq!(packet_facts("N/A,N/A,N/A\n")["measured"], false);
    }

    #[test]
    fn repeated_damage_is_counted_and_timing_remarks_are_not() {
        let log = "[h264] error while decoding MB\n    Last message repeated 3 times\n[null] Application provided invalid, non monotonically increasing dts to muxer\n    Last message repeated 9 times\n";
        let (n, first) = decode_errors(log);
        assert_eq!(n, 4);
        assert!(first.unwrap().contains("decoding MB"));
    }

    #[test]
    fn loudness_comes_from_the_final_summary_only() {
        let log = "t: 1 I: -70.0 LUFS\nSummary:\n\n  Integrated loudness:\n    I:         -18.2 LUFS\n    Threshold: -28.4 LUFS\n\n  True peak:\n    Peak:       -1.5 dBFS\n";
        let v = loudness_facts(log);
        assert_eq!(v["integratedLufs"], -18.2);
        assert_eq!(v["truePeakDbtp"], -1.5);
        assert_eq!(loudness_facts("I: -70.0 LUFS")["measured"], false);
    }
}
