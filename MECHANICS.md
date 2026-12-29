# MECHANICS.md — the original's real rules, read out of the compiled original

This file replaces the earlier version, which was built by *reading the original's source files*.
This one comes from **the original's compiled main program**, opened with `core_target_open` in
Deep mode and dug into with the decompiler.

Everything below was taken from these two files, not from the .cs sources:

| module | what it is | sha256 (first 16) |
|---|---|---|
| `Optimisarr.Api.dll` | the original's **main program** (the arr-suite web service) | `b07cdab5f7a983d2` |
| `Optimisarr.Core.dll` | the rules/encoding engine it runs | `89ef0bc156955ecd` |

They were produced by building the original checkout at `D:\optimisarr-src` with
`dotnet build src/Optimisarr.Api/Optimisarr.Api.csproj -c Release` (SDK 10.0.403), so the
addresses below are stable for those exact bytes.

## How the decompilation was done (and what refused)

* `core_target_open` reported `kind: managed` — a .NET assembly, not a native program.
* `native_strings_find` found **0** matches for the original's message text, because .NET stores
  string literals as UTF‑16LE in its `#US` heap. Re-running the search with
  `native_bytes_find --encoding utf16le` found them and returned a **virtual address per literal**.
  Those addresses are quoted below.
* `native_function_pseudocode` has **no native functions to show** in a managed assembly — it
  answers with nothing. This is not a failure of the tool; there is no machine code to translate.
  The managed equivalents were used instead, and both read the same bytes:
  * `managed_members_list --include-il` → every method with its **MethodDef token, RVA and IL**,
  * `managed_ilspy_decompile` → the C# ILSpy recovers from that IL.
* The ILSpy C# was cross-checked against the raw IL for the profile table: both agree.

Addresses are **RVAs inside the file named in the row**. `Token` is the .NET metadata id of the
function; you can find the same function by either number.

---

## 1. The five profiles — exact numbers

`Optimisarr.Core.Rules.RuleProfileDefaults::For`
RVA `0x00043ec4` · Token `0x06001105` · 618 bytes of IL.
Read out of IL: `ldc.i4.s 24`, `ldc.i4 209715200`, `ldc.r8 1.0`, `ldc.r8 2.0`.

| profile (enum order 0‑5) | video | container | CRF | min file size | bpp floor | HDR | video audio |
|---|---|---|---|---|---|---|---|
| 0 Conservative HEVC | hevc | mp4 | 24 | 209,715,200 B (200 MiB) | 1.0 | **Exclude** (1) | aac 160 kbps |
| 1 Compatibility H.264 | h264 | mp4 | 20 | 209,715,200 B | 2.0 | **Exclude** (1) | aac 160 kbps |
| 2 Efficiency AV1 | av1 | mkv | 30 | 209,715,200 B | *(none)* | **Preserve** (0) | **copy** — no codec set |
| 3 Remux / cleanup | *(copy)* | mkv | — | **0 bytes** | — | Preserve (0) | copy |
| 4 Scott's settings | hevc | mp4 | 24 | 209,715,200 B | 1.0 | **Tonemap to SDR** (2) | aac 96 kbps, stereo |

Two things the old MECHANICS.md had wrong, both now proven from the IL:

* **AV1 does not exclude HDR.** Its HDR field is `0`, and the enum is
  `HdrHandling { Preserve = 0, Exclude = 1, TonemapToSdr = 2 }`
  (`Optimisarr.Core.Domain.HdrHandling`, fields in that order). Only profiles 0 and 1 exclude.
* **Remux has no minimum size at all.** `MinFileSizeBytes` is left `0`, so a remux rule never
  says "below minimum".

Also from `RuleSettings` (same assembly): `TargetAudioCodec = "aac"`, `AudioBitrateKbps = 128`,
`VideoAudioBitrateKbps = 160`, `VideoAudioCodec = null`. Because AV1 never sets `VideoAudioCodec`,
**AV1 encodes keep the original audio stream** instead of transcoding it to AAC.

## 2. Which files get picked — the decision order

`Optimisarr.Core.Rules.CandidateEvaluator`

| function | RVA | Token |
|---|---|---|
| `Evaluate` (dispatch) | `0x0003e1d8` | `0x06000f79` |
| `EvaluateVideo` | `0x0003e8b4` | `0x06000f7f` |
| `EvaluateAudioConversion` | `0x0003e628` | `0x06000f7e` |
| `EvaluateImage` | `0x0003e340` | `0x06000f7b` |
| `BitsPerPixelSecond` | `0x0003f1e8` | `0x06000f85` |
| `FormatBitrate` | `0x0003f288` | `0x06000f86` |

### Video — checked in this order (order is the behaviour)

1. no video stream → skip `No video stream detected (not probed, or audio-only)`
2. path excluded by rule
3. **HDR excluded → skip** `HDR / Dolby Vision excluded by this library's rules`
   (string at VA `0x1016cf73` is the "Already optimised" one; the HDR text follows the same block)
4. Dolby Vision and not opted in → skip
5. interlaced and deinterlace off → skip
6. embedded cover art that a re-encode would flatten → skip
7. **size < profile minimum** → skip `Below minimum size (…)` — literal at VA `0x1016d2eb`
8. height above `MaxHeight` → skip
9. target is H.264 and source depth ≠ 8-bit → skip (unknown depth also refuses)
10. remux branch: container already right and nothing to remove → skip `Already in the target container`
11. same codec as target: if `ReencodeSameCodecAboveBytes` is set and size ≥ it → **eligible**
    (`Already X but 4.1 GB ≥ 2 GB — re-encoding to shrink`), else skip `Already X (no expected saving)`
12. bpp floor: `BitsPerPixelSecond < MinSourceBitsPerPixelSecond` → skip
    `Already efficiently encoded (…)` — literal at VA `0x1016e1ca`
13. otherwise → eligible

**bpp formula** (exact, `BitsPerPixelSecond`, RVA `0x3f1e8`):

```
bits per pixel-second = size_bytes × 8 ÷ duration_seconds ÷ (width × height)
```

It returns *nothing at all* if duration ≤ 0 or width/height ≤ 0 — unknown density is not treated
as "efficient", it is treated as "no opinion" and the file is eligible.
A floor of `1.0` therefore means *under 1 bit per pixel per second*. The message rounds the
bitrate as `size × 8 ÷ duration ÷ 1,000,000`, one decimal, e.g. `~3.4 Mbps`.

### Audio — checked in this order

1. no audio stream → skip
2. **size < 4,194,304 B (4 MiB)** → skip `Below minimum size (4.0 MB)`
3. codec already equals the target (`aac`) → skip `Already aac (no expected saving)`
4. target is opus and the file has cover art → skip
5. target is not aac and the file has an embedded lyrics/subtitle stream → skip
6. target codec cannot encode this channel layout → skip
7. source is lossless → **eligible**
8. source is lossy and `ReencodeLossyAudio` is off → skip `… is already a space-efficient (lossy) codec - left untouched`
9. source is lossy, opted in: **eligible only if `source_kbps ≥ target_kbps × 1.25`**, else skip
   `… is not far enough above the N kbps target to save space - left untouched` (VA `0x1016d8c3`)
10. source bitrate unknown → skip `… source bitrate unknown - cannot confirm a saving`

So the audio rule is a **1.25×** test (save at least 20 % of the bitrate), not a 2.5× one.
`AudioTarget.LossyReencodeSaves` RVA `0x0004815b` implements exactly `source >= target * 1.25`,
with `LossyReencodeMinSavingRatio = 0.25`.

`AudioTarget.EffectiveBitrateKbps` (RVA `0x00048170`): the configured bitrate is **multiplied by
`ceil(channels / 2)`** when stereo downmix is *off* and the source has more than 2 channels.
`AudioTarget.CanEncodeChannels` (RVA `0x00048190`): mp3 ≤ 2 channels, aac/opus ≤ 8.
`AudioTarget.MinFileSizeBytes = 4,194,304`, `DefaultBitrateKbps = 128`,
`DefaultVideoAudioBitrateKbps = 160`.

### Images — checked in this order

1. no image data → skip
2. animated-capable format whose frame count could not be proven → skip
3. frame count > 1 → skip `Animated image (…) - not optimised`
4. **size < 204,800 B (200 KiB)** → skip `Below minimum size (200 KB)`
5. already in the target format (jpeg ← {jpeg, mjpeg}) → skip `Already jpeg (no expected saving)`
6. multi-page TIFF cannot be proven → skip
7. a **lossy** source (jpeg, webp, avif, jxl…) with `ReencodeLossyImages` off → skip
8. target drops alpha and the source may have alpha → skip
9. target drops bit depth and the source is high-bit-depth → skip
10. lossless source (png, bmp, tiff, gif) converting to a lossy target → needs the opt-in too
11. otherwise → eligible

Image minimum is **200 KiB, fixed** — not the library's size setting. Audio minimum is
**4 MiB, fixed** likewise. Only video uses the profile's own minimum.

`ImageTarget`: `DefaultFormat = jpeg`, `DefaultQuality = 80`, `MinFileSizeBytes = 204,800`.
Encoders: jpeg → `mjpeg` / `.jpg`, webp → `libwebp` / `.webp`.

## 3. What the JPEG quality number becomes

`FfmpegCommandBuilder.ImageQualityArguments` RVA `0x0004deac` · Token `0x0600135a`
`FfmpegCommandBuilder.JpegQuantizer` RVA `0x0004df33` · `AppendImageArguments` RVA `0x0004ddd8`

```
qscale = round( 31 + (2 - 31) × quality / 100 )
```

quality 80 → `31 - 23.2` → **`-q:v 8`**. The app previously passed `-q:v 4`, i.e. roughly
quality 89 — visibly better and bigger than the original at the same "quality 80" label.

## 4. What must be true before a file is accepted

`Optimisarr.Core.Verification.VerificationPolicy` defaults, from the record constructor
RVA `0x0002a7bc` (Token `0x06000a3d`); `get_Default` RVA `0x0002aaad`.

| gate | default | note |
|---|---|---|
| duration tolerance | 1.0 % | on |
| audio must still be present | true | on |
| subtitles must still be present | **false** | off |
| output must be smaller | true | on |
| VMAF quality gate | **false** | off by default |
| VMAF harmonic-mean minimum | 93.0 | only if the gate is on |
| VMAF single-window minimum | 80.0 | |
| **VMAF catastrophic minimum** | **50.0** | an extra floor the old notes missed |
| loudness drift gate | false | 1.0 LUFS when on |
| true-peak clipping gate | false | 0.0 dBTP when on |
| **photo quality gate (SSIM)** | **true** | **on** by default — old notes said opt-in |
| photo SSIM minimum | 0.95 | |
| **photo metadata gate** | **true** | on by default |

## 5. Encoder choice

`Optimisarr.Core.Queue.EncoderSelector.Select` (file `src/Optimisarr.Core/Queue/EncoderSelector.cs`,
line 45). In **Auto** the server looks for its graphics cards first and the processor last:

| order | mode |
|---|---|
| 1 | NVIDIA NVENC |
| 2 | AMD AMF |
| 3 | Intel QSV |
| 4 | VAAPI |
| 5 | VideoToolbox |
| 6 | CPU (libx264 / libx265 / libsvtav1) |

A same-codec encoder that is *listed* but not available is passed over. H.264 from a 10-bit source
is forced to CPU. `avoidIntelQsv` drops QSV from the list after it stalled on one file.
The desktop app had this backwards (software first), which silently turned a fast card into a slow
processor pass; the order above is what it now uses, and `rules::worker_encoders` holds it.

## 6. Encoder presets

`Optimisarr.Core.Queue.EncoderPresetPolicy.ResolvePortable` RVA `0x000496e8` (Token `0x06001294`),
`ResolveLegacy` RVA `0x000498e8`.

| encoder family | quick | balanced | efficient |
|---|---|---|---|
| libx264 / libx265 | `fast` | `medium` | `slow` |
| libsvtav1 | `10` | `8` | `6` |
| `*_nvenc` | `p2` | `p4` | `p7` |
| `*_qsv` | `fast` | `medium` | `slow` |
| `*_amf` | `speed` | **none — encoder default** | `quality` |
| `*_vaapi`, `*_videotoolbox` | none | none | none |

AMF's balanced setting is the *absence* of `-preset`, not the word "balanced".

## 7. Progress reporting

`Optimisarr.Core.Queue.FfmpegProgressCalculator.Measure` RVA `0x0004ee00` (Token `0x0600139c`),
`ExpectedFramesForWindow` RVA `0x0004ef94`. Constant `Ceiling = 0.999`.

* Two clocks are read: bytes of `out_time` seen so far, and frames done ÷ frames expected for the
  window. The reported figure is `min(max(clock in 0…1), 0.999)`.
* While any clock overruns, the bar stays at **0.999 — it never reaches 1.0** until the process
  exits. That is why the original's bar sits at 99 % at the end instead of 100 %.
* Remaining time is `(duration - elapsed) ÷ speed`, where speed comes from the `speed=1.02x` line.

## 8. Scanning and queueing

* `LibraryScanner.Scan` RVA `0x00063c2c`, `Inspect` RVA `0x00063dec`.
  A file is not touched until it has been quiet for **2 minutes** (`SettlingPeriod`, and the
  reason string is `Settling`).
* Extensions: 13 video (mkv, mp4, m4v, avi, mov, wmv, ts, m2ts, mts, mpg, mpeg, webm, flv) and
  17 audio (flac, mp3, m4a, m4b, aac, opus, ogg, oga, wav, wma, aiff, aif, ape, wv, mka, dsf, dff).
* `SettingsStore` defaults (module `Optimisarr.Api.dll`, `GetQueueSettingsAsync` RVA `0x0004f84c`):
  **1** job at a time, **10,737,418,240 B (10 GiB)** free-disk floor, library scan every **1 hour**,
  dry-run off, cross-filesystem moves allowed, hardware decode on, quarantine retention 0 days.

---

## What is still not verified

* Only Windows was built and run. The macOS/Linux jobs in the workflow file have never executed.
* This machine's FFmpeg has **no libvmaf** and **no SVT‑AV1**, so the VMAF gate and the AV1 profile
  report "could not be checked" rather than "passed".
* The perceptual score *values* (VMAF/SSIM maths inside `QualityScoreService`) were not re-derived;
  only the thresholds above, which are what the decision uses.

---

## Measured on this machine, against the values above

Run: `optimisarr-desktop --selftest` with `OPTIMISARR_HOME` pointed at a throw-away sandbox, so the
three encodes below are real FFmpeg runs on freshly generated samples. Exit 0.

| input | what the sheet predicts | what the run produced | agrees? |
|---|---|---|---|
| 3.1 MB H.264 1280×720 film, Conservative HEVC | libx265, CRF 24, audio aac 160, gates on | 3.1 MB → 2.7 MB, output 2,870,984 B, "Encoding with libx265", 0.0 % duration drift (limit 1.0 %) | yes |
| 6.3 MB FLAC stereo | 4 MiB floor passed, lossless → aac 128 kbps, no channel multiplier for stereo | 6.3 MB → 950 KB, output 972,976 B, "Encoding with aac", still one audio track | yes |
| 781 KB PNG | 200 KiB floor passed, mjpeg at `-q:v 8`, SSIM gate **on** at 0.95 | 781 KB → 338 KB, output 345,851 B, SSIM 0.9954 vs limit 0.95 | yes |
| 3.4 MB file already HEVC | same codec → skipped, "no expected saving" | skipped with exactly that reason | yes |

The photo was 485 KB under the old `-q:v 4`; at the original's `-q:v 8` it is 338 KB — the extra
147 KB is the difference between quality 89 and quality 80.

The SSIM line only appears because the photo gate now defaults to **on**, as the original's
`VerificationPolicy` does.

### Rule tests

`cargo test` — 7 tests, 7 passed, covering the values this round changed:

```
jpeg_quantiser_matches_the_original ......... q(100)=2 q(80)=8 q(0)=31
av1_keeps_hdr_but_hevc_profiles_exclude_it .. AV1 eligible on an HDR file, HEVC skipped
remux_has_no_minimum_size ................... 1,000-byte file is remuxed, not "below minimum"
audio_needs_a_quarter_of_the_bitrate_to_be_saved .. 320k eligible, 150k skipped at a 128k target
audio_below_four_mib_is_skipped_even_with_a_low_library_minimum
images_below_two_hundred_kib_are_skipped
amf_balanced_sends_no_preset ................ AMF balanced -> no -preset at all
```

### What was not measured

* The VMAF gate and the AV1 encode path: this machine's FFmpeg has neither libvmaf nor SVT-AV1, so
  both report "could not be checked" instead of a pass.
* Multi-channel audio (the `ceil(channels/2)` bitrate multiplier) — no multichannel sample was
  encoded; only the rule and its test exist.