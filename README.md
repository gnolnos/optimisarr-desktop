# Optimisarr Desktop

A native desktop app that does what the Optimisarr web service does — find the wasteful
files in your media folders, re-encode them, check the result, and only then replace the
original — without Docker, without a web server, without a browser tab. One window, one
executable.

Windows, macOS (Intel and Apple Silicon), Linux.

```
Dashboard  Libraries  Inventory  Queue  Quarantine  Schedule  Settings
```

## What it does

1. **Scans** the folders you hand it (video, music, photos) and reads each file with
   FFprobe: codec, resolution, bitrate, duration, audio tracks.
2. **Scores** every file against the rules of the profile attached to its library, and
   writes the reason in plain words: `h264 -> hevc`, `PNG -> JPEG quality 80`,
   `Already hevc (no expected saving)`.
3. **Encodes** the ones worth touching, with a progress bar, speed, FPS and time left.
4. **Verifies** the output before anything is replaced — decode pass, duration,
   audio tracks, picture size, and "smaller than the original". A failed check throws the
   output away and leaves the original alone.
5. **Replaces** the file in place and moves the original to a quarantine folder where you
   can restore it, or empty it when you trust the result.

There is also a **rehearsal mode**: it runs the whole pipeline and reports what it *would*
have saved, without touching a single file.

## Install

Each release ships a single archive per platform. Unpack it anywhere and run the app —
nothing to install, nothing to configure, no admin rights.

| Platform | File | Run |
|---|---|---|
| Windows 10/11 x64 | `optimisarr-desktop-windows-x64.zip` | `optimisarr-desktop.exe` |
| macOS 11+ (Intel and Apple Silicon) | `optimisarr-desktop-macos-universal.zip` | `Optimisarr Desktop.app` |
| Linux x86_64 | `optimisarr-desktop-linux-x64.tar.gz` | `./optimisarr-desktop` |

The macOS app is signed ad-hoc rather than with an Apple Developer ID, so the first
launch needs a right-click → **Open** (or **System Settings → Privacy & Security →
Open Anyway**). The Windows and Linux archives have no installer and no service: unpack
and run.

**FFmpeg is required.** If it is not on your `PATH`, set the full path to `ffmpeg` and
`ffprobe` in *Settings → Engine*. The app tells you straight away if it cannot find them.

First launch creates three small sample libraries (a deliberately wasteful video, a FLAC
album track and a large PNG) so every page has something real in it. They are ordinary
libraries: delete them whenever you like.

## The rules it uses

The numbers come from the original Optimisarr source, not from guesswork. `MECHANICS.md`
lists each value with the file and line it was read from, and `mechanics.json` holds the
same values in machine-readable form.

| Profile | Codec | Container | CRF | Notes |
|---|---|---|---|---|
| Conservative HEVC | HEVC | mp4 | 24 | skips HDR, keeps audio at 160 kbps |
| Compatibility H.264 | H.264 | mp4 | 20 | for players that cannot do HEVC |
| Experimental AV1 | AV1 | mkv | 30 | needs an FFmpeg built with SVT-AV1 |
| Scott's settings | HEVC | mp4 | 24 | downmixes to stereo, audio 96 kbps |
| Remux / clean-up | — | — | — | container change only, stream copy |

Shared rules: a 200 MB minimum before a video is worth re-encoding; an efficiency floor of
1.0 bit per pixel-second for HEVC and 2.0 for H.264; lossy images are left alone; audio is
re-encoded only when it is lossless or saves at least 25 %; JPEG at quality 80 and AAC at
128 kbps (160 kbps for video soundtracks).

**Which encoder runs.** *Auto* asks the graphics cards first and the processor last — NVIDIA
NVENC, AMD AMF, Intel QSV, VAAPI, VideoToolbox, then x264/x265/SVT-AV1 — the same order as the
original's `EncoderSelector` (see `MECHANICS.md` §5). A card is only used after it has proved
itself with a few real frames, so a machine with a broken driver quietly falls back to the CPU
instead of failing.

## Differences from the web version

Honest list, so nothing surprises you:

- **No multi-machine workers.** The original can farm jobs out to other machines. This app
  encodes on the computer it runs on, one job at a time by default.
- **No VMAF scoring** unless your FFmpeg has `libvmaf`; the toggle is there and says so.
  The SSIM comparison for photos is implemented; VMAF is passed through to FFmpeg as-is.
- **No web UI, no REST API.** A desktop window instead. Everything else — scanning,
  candidate scoring, encoding, verification gates, quarantine — is the same shape.
- **Schedules** are one time window for the whole queue (start hour -> end hour, off by
  default) rather than the original's per-library auto-enqueue windows. The window only
  gates when a waiting job may start; a job already encoding always finishes.
- **No quarantine timer.** Replaced originals sit in quarantine until you clear them; nothing
  is purged automatically. A setting that claimed otherwise was removed rather than faked.

## Build from source

```bash
cd app
cargo build --release
```

Rust 1.80 or newer. On Linux you also need the usual windowing headers:

```bash
sudo apt install build-essential pkg-config libgtk-3-dev libxkbcommon-dev libwayland-dev
```

The window uses egui/eframe with the OpenGL (glow) backend, so there is no GPU framework
requirement beyond working OpenGL drivers. A normal desktop install already has them; on a
bare Linux image add the X11 runtime libraries a window needs:

```bash
sudo apt install libxkbcommon-x11-0 libxcb-randr0 libxcb-shape0 libxcb-xkb1 \
                 libxcb-render0 libxcb-icccm4 libxcb-keysyms1 libgl1
```

### Releases

`v0.2.1` and later are built by `.github/workflows/build-desktop.yml`, which runs one machine
per platform. The macOS job builds both architectures and joins them with `lipo`, so
`optimisarr-desktop-macos-universal.zip` holds one binary for Intel and Apple Silicon. The
Linux job draws the window under `xvfb` with software OpenGL and fails the release if no
non-empty picture comes out; the Windows and macOS images have no OpenGL driver, so their
binaries are only compiled there and checked by hand on a real desktop.

### Checks

```bash
# draw the window, save a PNG, exit — never takes focus, sits behind other windows on Windows
cargo run -- --screenshot shots/now.png

# scan the sample libraries and run one real encode per media kind, printing every step
cargo run -- --selftest
```

`--selftest` is what proves the pipeline on a new machine: scan → encode → verify →
replace, for video, audio and photos, with the real FFmpeg.

## Layout

```
app/
  src/model.rs   data types, settings, on-disk state
  src/rules.rs   the profile table, candidate scoring, FFmpeg arguments
  src/scan.rs    folder walking, FFprobe, engine detection
  src/jobs.rs    one job: encode, verify, replace, quarantine
  src/demo.rs    the first-run sample library
  src/ui.rs      the window
  src/main.rs    entry point and the two check modes
  MECHANICS.md   where every number came from
```

Set `OPTIMISARR_HOME` to any folder to keep state, work files and quarantine together there
(a portable install, or a scratch folder for a test).

State lives in `%APPDATA%\OptimisarrDesktop` on Windows,
`~/Library/Application Support/OptimisarrDesktop` on macOS and
`~/.config/OptimisarrDesktop` on Linux: `state.json`, a `work` folder for encodes in
flight, and `quarantine` for originals.

## Licence

GPL-3.0, the same licence as the original project (see `LICENSE`). This is an independent
reimplementation in Rust: no source files were copied, the rules were re-derived and
documented in `MECHANICS.md`.
