# Zeidex 0.6.1 — engineering report

This report covers the published 0.6.1 release: the 0.6.0 engine, unchanged,
plus a per-machine installer option and a startup entry the app manages itself.
It records what was built, what was measured, and — in section K — what this
machine could not exercise. Numbers come from the arm64 Linux host described in
section D; they are not copied from an earlier release and not estimated.

The engine sections (orientation, per-page recovery, preprocessing) still
describe 0.6.0 because no OCR, PDF, orientation or preprocessing code changed
between the tags; the two additions are in section B and section J.

## A. What this release is

0.5.0 finished the shell. 0.6.0 is about the pages the shell opens: a page that
arrives upside down, sideways, photographed under uneven light, or damaged in
the middle of a 200-page file. Three changes carry the release:

1. **Orientation is decided before recognition.** A whole-page classifier
   (PP-LCNet_x1_0_doc_ori, optional download) and a line-structure heuristic
   vote; a page is only turned when one of them is confident.
2. **A page can fail without failing the document.** Every page now carries its
   own `source`, `rotation_degrees`, `preprocess` and `error`. A damaged page is
   retryable in place, and the rest of the document still exports.
3. **Preprocessing must justify itself.** Pixel work is gated on measurements
   taken at full resolution; a clean page passes through byte-identical, and
   the steps that did run are listed on the page.

## B. What changed

| Area | Change |
| --- | --- |
| Orientation (`orientation.rs`, new) | `Rotation` (0/90/180/270), `detect_heuristic` (near-empty row share plus ink-centroid baseline), `classify_with_model`, `decide`. Model trusted at ≥0.85; heuristic requires ≥0.25 line structure and ≥0.30 confidence. Blank and solid-ink pages are refused. |
| Preprocessing (`preprocess.rs`, new) | `PreprocessConfig::{auto, off, manual}`, `Steps`. Gated upscale, illumination flattening, denoise, contrast, sharpen, deskew. Metrics measured on the full-resolution page, not the 512 px probe; `off()` is a byte-identical no-op. |
| Pipeline (`pipeline.rs`) | `PageSource`, per-page error isolation, `PageResult::failed`, `assemble_pages` dedupe + ordering, preview alignment with rotated pages. |
| Model loading (`onnx.rs`) | Optional `doc_ori` session, fail-soft when absent or corrupt. Execution providers now report whether a GPU was chosen and retry on CPU if session creation fails. |
| Frontend (`api.ts`, `OcrStudio.tsx`) | `PageResult` extended; page selector marks failed pages; rotation/cleaning/error badge; retry-one-page flow; `mergeRetriedPage` keys on `page_index`. |
| Models (`scripts/fetch_models.sh`) | Downloads `doc_ori.onnx` (PP-LCNet_x1_0_doc_ori). |
| CI (`ci.yml`) | Orientation, photo and photo-quality tests run with real models; `doc_ori` is in the checksum manifest. The Windows job runs format, clippy, the core workspace suite, the shell suite and the frontend tests — it is no longer a `cargo check`. |
| Installer (`tauri.conf.json`) | NSIS `installMode` changed from `currentUser` to `both`: the same `.exe` installs per-user without a password or machine-wide with one. The MSI was already `perMachine` and is unchanged. |
| Startup entry (`autostart.rs`, `lib.rs`) | `reconcile(first_launch)` adds one entry on a fresh profile and repairs a stale one on later launches; `set_enabled` backs `--register-startup` / `--unregister-startup`; the Windows value name is the bundle's product name so the NSIS uninstaller removes it; the 0.5.x `Zeidex` name is cleaned up; `StartupApproved` is read and cleared so the switch agrees with Windows' own startup list. |
| Release (`release.yml`) | A `verify` job (format, clippy, unit suite, real-model tests, frontend tests and build, shell clippy and shell suite) gates both bundle jobs; the Windows job installs NSIS with `/S /AllUsers`, asserts the HKLM entry and a `Program Files` location, checks both runtime DLLs, runs the installed binary's `--register-startup` (twice: once fresh, once after marking the entry disabled), then uninstalls and asserts the files and the startup value are gone; the MSI payload is extracted and inspected; the deb is installed before it is published. |

## C. Version bump

| File | Value |
| --- | --- |
| `core/Cargo.toml` (workspace) | `0.6.1` |
| `core/Cargo.lock` | 13 workspace entries |
| `src-tauri/Cargo.toml` / `src-tauri/Cargo.lock` | `0.6.1` |
| `src-tauri/tauri.conf.json` | `0.6.1` |
| `app/package.json` / `app/package-lock.json` | `0.6.1` |

## D. Rust gates

Environment: Linux aarch64 (PRoot on Android), Rust 1.99.1,
`ort 2.0.0-rc.15` with `load-dynamic`, `pdfium-render 0.9.5`. The device has
eight CPUs (three at 2.0 GHz, four at 2.8 GHz, one at 3.36 GHz), 11.3 GiB of RAM
and 16 GiB of swap.

One property of that host matters more than any number below. Android moves the
process between cpusets while it runs: in this session the same binary measured
19.6 s/page with `Cpus_allowed_list: 0-2` and 5.1 s/page with `0-7`, with no code
change and no other load. `ocr_bench` now prints the CPU mask, the load average
and the ORT thread count on every run, and section I compares only runs that
share a mask. A timing taken across a cpuset change is not a measurement, and an
earlier draft of this section nearly published one.

| Gate | Command | Result |
| --- | --- | --- |
| Core format | `cargo fmt --all --manifest-path core/Cargo.toml -- --check` | exit 0, 1 s |
| Core clippy | `cargo clippy --workspace --lib --manifest-path core/Cargo.toml -- -D clippy::unwrap_used -D clippy::expect_used` | exit 0, 6 s, zero warnings |
| Workspace tests | `cargo test --workspace --manifest-path core/Cargo.toml` | 648 passed, 0 failed, 3 ignored (52 suites), 130 s |
| OCR unit tests | `cargo test -p zeidex-ocr --lib` | 95 passed |
| Shell format | `cargo fmt --manifest-path src-tauri/Cargo.toml --all -- --check` | exit 0, 4 s |
| Shell clippy | `cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings -D clippy::unwrap_used -D clippy::expect_used` | exit 0, 938 s, zero warnings |
| Shell tests | `cargo test --manifest-path src-tauri/Cargo.toml --lib` | 92 passed, 0 failed, 532 s |
| Shell check | `cargo check --manifest-path src-tauri/Cargo.toml` | exit 0, 16 s |

The shell clippy gate is the expensive one: it compiles the Tauri crate with
every target, including the `tauri::generate_context!` macro that embeds the
built frontend, so a cold run is a quarter of an hour on this device and a warm
run is seconds. `-D warnings` on that crate is not cosmetic — it is the gate
that has caught the most real defects in the Tauri layer across this project.

## E. Frontend gates

| Gate | Command | Result |
| --- | --- | --- |
| Unit tests | `npm test` (tsc + `node --test`) | 114 passed, 0 failed, 5 s |
| Type check | `npx tsc --noEmit` | exit 0, 9 s |
| Production build | `npm run build` | clean, 493 kB JS (142 kB gzip), 10 s |

The ten new tests cover `replacePage`, `mergeRetriedPage` (replace in place,
insert a recovered page in order, append a retried last page), table-cell and
region edits, and `replacePageText` paragraph assignment.

## F. Orientation measurements

The optional model, on the shipped fixtures, after fixing a double-softmax bug
in the first implementation (see § K):

| Fixture | 0° | turned 90° CW | 180° | turned 270° CW |
| --- | --- | --- | --- | --- |
| `table.png` (1200×760) | None, 0.926 | Cw270, 0.897 | Cw180, 0.925 | Cw90, 0.921 |
| `photo-table.jpg` (760×1200) | Cw90, 0.921 | None, 0.925 | Cw270, 0.899 | Cw180, 0.925 |

The label is the rotation already present; the reported rotation is the
correction, which turns the other way. A page turned clockwise needs a
counter-clockwise correction (`Cw270`), and the test asserts exactly that.

Heuristic, on `arabic_lines.png`: near-empty row share is ~0.49 upright versus
~0.14 sideways, which is the gate that stops a photo or a chart from being
rotated. All four right angles are recovered by the heuristic alone in
`orientation::tests`; a 0.40-confidence model prediction is ignored, a
0.97-confidence one wins.

## G. Preprocessing measurements

`PreprocessConfig::auto()` is the default. Every step is *allowed*; each one runs
only when a measurement taken on the full-resolution page says the page needs it.
The measurements are deliberately taken after decoding, not on a downscaled
probe: a probe melts the two-pixel strokes that the denoise and sharpen gates
look for, so a clean 300 DPI scan reads as washed out and gets "corrected" for
no reason. That was measured, not assumed — the probe version was written first
and rejected.

| Step | Gate (auto) | Why that measurement |
| --- | --- | --- |
| Upscale | long side < 900 px → ×3, < 1600 px → ×2 | Detection cannot recover line structure a 72 DPI export never had |
| Illumination | 90th–10th percentile spread of block paper levels ≥ 9 % of full scale | Undoes a lighting gradient without moving ink |
| Denoise | isolated dark specks ≥ 0.12 % of pixels | A clean scan measures below 0.05 %; scanner dust is far above |
| Contrast | 2nd–98th percentile range < 110 | A washed-out page; a normal scan spans far more |
| Sharpen | mean edge gradient on ink pixels < 46 | Recovers scanner softness without inventing edges |
| Deskew | estimate ≥ 0.5° | Smaller tilts blur once more if rotated; the recognizer tolerates them |
| — (refusal) | ink span < 20 levels, or paper < 60 | Blank sheets, white-on-white exports and dark photos collect no steps at all |

Two properties are enforced by tests, not by intention:

- **A clean page is returned untouched.** `a_clean_page_is_returned_untouched`
  asserts the byte-identical page and an empty step list.
- **`off()` is a guaranteed no-op.** `switching_preprocessing_off_is_a_guaranteed_no_op`
  asserts the exact same pixels with preprocessing disabled.

Geometry-changing steps report their new size: `Prepared` carries the processed
image, and the pipeline reports `width`/`height` from the image it actually
recognized, so region boxes and the side-by-side preview stay in one frame after
an upscale or deskew.

**Effect on accuracy: none measured.** The Arabic corpus was re-run through the
default pipeline *with* preprocessing this release: CER 0.60 %, WER 3.45 % —
identical to the 0.4.0 numbers, where preprocessing did not exist. The table
fixture still reads 12/12 cells exactly (`table_smoke`). If a future gate change
starts helping or hurting, these two tests are the tripwire.

## H. What was actually run

Real models, real PDFium, real fixtures — the same libraries the installers
ship, loaded dynamically from `src-tauri/resources/lib`. Command:

```bash
cargo test --manifest-path core/Cargo.toml -p zeidex-ocr --tests -- --nocapture
```

| Suite | Time | Result and what it proves |
| --- | --- | --- |
| `zeidex-ocr` lib | 53.03 s | 95 passed. Heuristic angles, model thresholds, preprocessing gates, per-page errors, merge, bidi. |
| `ocr_smoke` | 4.53 s | 11 text boxes, table 4×3 with 12 cells on `table.png`. |
| `layout_smoke` | 2.37 s | Regions detected and labelled by the real layout model. |
| `ocr_accuracy` | 2.12 s | Recognized boxes above the confidence floor. |
| `table_smoke` | 1.99 s | 12/12 cells exact, cell CER 0.000, no unmatched cells. |
| `arabic_smoke` | 1.10 s | Arabic line recognized, logical order, RTL. |
| `arabic_cer` | 3.10 s | **CER 0.60 %, WER 3.45 %** over 167 characters / 29 words (see § G). |
| `orientation_smoke` | 3.98 s | Four right angles: None 0.926, Cw270 0.897, Cw180 0.925, Cw90 0.921. |
| `photo_smoke` | 14.78 s | Sideways phone photo (EXIF 6) read upright. |
| `photo_quality` | 16.22 s | 12/12 cells on clean, low contrast, dim, blur 1.6 and JPEG q45; 11/12 on sensor noise; 10/12 on the phone photo. |
| `pdf_smoke` | 285.14 s | Real PDF rendered, OCR'd, table structure read. |
| `pdf_native_text` | 22.57 s | Born-digital PDF read from its text layer, no OCR run. |
| `pdf_lifecycle` | 1081.56 s | 2 passed: second engine reuses the bound PDFium; concurrent previews and OCR share it safely. |

`arabic_recognizer_ab`, `arabic_v5_smoke` and `pack_smoke` pass vacuously here:
they need a second recognizer or a downloaded pack (`ZEIDEX_TEST_PACK_ID`) that
this host does not have, and say so before returning.

**A trap worth recording.** The first full run of the suite left
`ZEIDEX_TEST_PDF` unset. Every PDF test printed `skipping: …` and returned
`ok` — a green suite that had not opened a PDF. The PDF suites above were
re-run with the variable set and are the numbers quoted. `pdf_lifecycle` is
slow in a debug build (1081 s for two tests, each OCR-ing a full page); that is
debug-mode ONNX, not the shipped speed, which § I measures in release mode.

Workspace-wide: 648 passed, 0 failed, 3 ignored across 52 suites
(`cargo test --workspace`). The 3 ignored are pre-existing network/optional
cases.

The timings in the table were taken on an earlier boot of this device, with the
CPU mask at `0-7`; wall times are not reproducible across boots here (see the
cpuset note in § D), while the pass counts, the CER/WER figures and the cell
counts are. After the last code change, the five accuracy-bearing suites were
re-run on this boot and returned the same verdicts:

| Suite | Time on this boot | Result |
| --- | --- | --- |
| `arabic_smoke` | 0.89 s | pass |
| `arabic_cer` | 2.58 s | **CER 0.60 %, WER 3.45 %**, 167 characters / 29 words |
| `table_smoke` | 3.32 s | 4×3 table, 12/12 cells |
| `orientation_smoke` | 8.00 s | all four right angles, model confidences above 0.85 |
| `photo_smoke` | 14.53 s | sideways EXIF-6 photo read upright |

The per-line output is in the run log; the only non-zero line is
`long_greeting.png` (CER 4.35 %, one word dropped) — nine of the ten lines are
transcribed exactly.

### 0.6.1 gates

The engine did not change, so the accuracy suites were not re-measured for new
numbers. The two additions and the shell around them were run on this host:

| Gate | Command | Result |
| --- | --- | --- |
| Shell formatting | `cargo fmt --manifest-path src-tauri/Cargo.toml -- --check` | clean |
| Shell clippy | `cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings` | clean |
| Shell tests | `cargo test --manifest-path src-tauri/Cargo.toml --lib` | **96 passed**, 0 failed |
| Windows-only module | `cargo check` and `cargo clippy -- -D warnings` for `x86_64-pc-windows-msvc` on a stub crate that includes the real `#[cfg(target_os = "windows")] mod platform` verbatim | clean |
| Frontend tests | `npm test` in `app/` | **114 passed**, 0 failed |
| Frontend build | `npm run build` in `app/` | 493 kB JS (142 kB gzip), 82 kB CSS (14 kB gzip) |
| Workspace | `cargo test --workspace --manifest-path core/Cargo.toml` with the real models and PDFium | every suite passed; cargo stops at the first failing binary and the run reached the final doc-test block |

The Windows-module check exists because the Linux build cannot compile that
module: the full tree cannot be cross-checked either, since `aws-lc-sys` needs a
Windows C compiler. Copying the module into a stub crate and checking it for the
MSVC target caught a real defect — `WINDOWS_APPROVED_KEY` was used but not
imported — that would otherwise have failed the Windows job after the tag.

The parts of that module that encode assumptions rather than calls are not left
to the Windows runner. `parse_reg_sz`, `parse_approval` and `plan_repair` are
host-independent and tested here: the quoted `REG_SZ` shape (including CRLF and a
path that repeats the value name), the 12-byte `StartupApproved` blob (`0x02`
enabled, `0x03` user-disabled, `0x06` policy-disabled), and the decision that a
stale entry switched off in Windows' startup list is removed rather than
rewritten — the difference between honouring the user's choice and quietly
undoing it on the next upgrade.

### 0.6.2 gates

0.6.2 is 0.6.1 plus one Windows fix, so only the gates it can affect were
repeated:

| Gate | Command | Result |
| --- | --- | --- |
| Shell formatting | `cargo fmt --manifest-path src-tauri/Cargo.toml -- --check` | clean |
| Shell clippy | `cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings` | clean |
| Shell tests | `cargo test --manifest-path src-tauri/Cargo.toml --lib` | **97 passed**, 0 failed |
| Frontend tests | `npm test` in `app/` | 114 passed, 0 failed (version bump only) |
| Core suites | — | not re-run: no core file changed between 0.6.1 and 0.6.2 |
| Windows module | MSVC `check` + `clippy -D warnings` on the stub crate | clean (module unchanged) |
| Windows package | release job | per-machine install, startup entry, re-enable, uninstall |

The fix: `free_space_mb` canonicalized a path and matched it against disk mount
points; Windows `canonicalize` returns `\\?\C:\…`, so no mount matched, free
space read as 0, and `free_mb != 0` skipped the pre-download size check.
`without_verbatim_prefix` strips the marker (drive and UNC forms) and is tested
on every host. The Windows shell suite in CI found the defect on a dependency
pull request after the 0.6.1 tag; the release job does not run that suite.

### The test data

Every fixture is in the repository, and most are generated by a script in
`tools/`, so the numbers can be reproduced and the corpus can be argued with.
The two exceptions are named as such:

| Fixture | What it is | Origin | Used by |
| --- | --- | --- | --- |
| `arabic_corpus/` (10 PNG + `ground_truth.json`) | 167 characters, 29 words across ten lines in two fonts (IBM Plex Sans Arabic Bold, Noto Naskh Arabic Bold): greeting, long greeting, book title, invoice digits, amount, report title, school name, maqsura letter, mixed Arabic/Latin, AI/education sentence | `tools/make-arabic-corpus.py` | `arabic_smoke`, `arabic_cer`, `photo_smoke` |
| `table.png` (1200×760) | A 4×3 table with Arabic and Latin cells | committed fixture, no generator; its twelve cells are asserted by `table_smoke` | `ocr_smoke`, `table_smoke`, `orientation_smoke`, the benchmark |
| `table.pdf` | That same page placed on an A4 sheet at 300 DPI, image-only | committed fixture, no generator; described in `pdf_smoke` | `pdf_smoke` |
| `text_layer.pdf` | A born-digital PDF with a real text layer | `tools/make-text-pdf.py` | `pdf_native_text` |
| `photo-table.jpg` (760×1200) | The table photographed sideways with EXIF orientation 6, perspective and uneven light | `tools/make-photo-fixture.py` | `photo_smoke`, `photo_quality`, `orientation_smoke` |
| `photo-rotated.jpg` | A deliberately rotated phone photo | `tools/make-photo-fixture.py` | `photo_smoke` |

CER and WER are computed on the concatenation of the ten lines, character by
character after whitespace normalization, against `ground_truth.json` — not
against a transcription typed from memory.

## I. Performance and memory

Every number here comes from one boot, in release mode, with the real models and
PDFium, through `core/ocr_engine/examples/ocr_bench`; `scripts/bench-ocr.sh`
runs the same matrix. Each run prints its CPU mask, the load average and the ORT
thread count, and only runs that share a mask are compared.

Medians come from an interleaved A/B, not from sequential blocks. This machine
warms up over minutes: the identical configuration measured 4.72, 2.56 and 1.67
s/page in three consecutive rounds, so a block design would have handed the win
to whichever variant ran last.

### Per page

| Case | Page | Time per page | Peak RSS |
| --- | --- | --- | --- |
| Image, shipped defaults | `table.png`, 1200×760 | 1.4–1.6 s warm; 2.9–3.6 s in the first minutes | 415–423 MiB |
| PDF at 300 DPI, shipped defaults | A4, 2480×3508 | 5.9 s and 6.5 s (two runs) | 1.32 GiB |

The A4 page costs about four times the image page for 9.5× the pixels, because
detection is capped at `DETECT_MAX_SIDE` and only recognition grows with the
render. Rendering itself is not free and is measured separately: 1.1–1.9 s per
300 DPI A4 page on the full CPU set, 2.2–2.9 s when the process is restricted to
the three little cores. On the five-page file that is roughly a third of the
wall time, which is why a born-digital page is never rendered at all.

### What each knob costs

| Change | Effect on the image page | Design |
| --- | --- | --- |
| 2 ORT threads vs 1 | 2 threads faster in 8/8 pairs, median −0.41 s (~20 %) | interleaved A/B |
| `PreprocessConfig::auto()` vs `off()` | +0.05 s median, slower in 6/8 pairs (~3 %) | interleaved A/B |
| `doc_ori.onnx` present vs absent | 2.48 s vs 2.51 s — no measurable difference | back-to-back, same mask |

The thread result is why `intra_threads()` returns `(cores / 3).clamp(1, 4)` —
2 on this device — and why raising it is not a free win: an earlier sweep with 8
threads was 3× slower. Preprocessing is close to free *because the gates decline
on a clean page*; what it costs is the measurement, not the filters. The
orientation model runs once per page on a small input and does not show up above
the noise, which is the argument for keeping it on by default.

### Pages in flight

`page_parallelism()` renders up to N pages before recognizing them; the default
is `(threads / 2).clamp(1, 2)`. Measured on the five-page PDF:

| Pages in flight | 3 CPUs (mask `0-2`) | 8 CPUs (mask `0-7`) | Peak RSS |
| --- | --- | --- | --- |
| 1 | 19.6 s/page | 5.1 s/page | 1.05 GiB |
| 2 | 22.5 | 3.8 | 1.26–1.34 |
| 3 | 25.6 | 4.2 | 1.38 |
| 5 | not measured | 5.3 | 1.45–1.85 |

The 3-CPU column is one sample per configuration; the ordering was consistent
with contention and with the 8-CPU column, where 2 wins and 5 loses. The optimum
moves with the core count, and the formula lands on it in both shapes: 1 page in
flight on three little cores, 2 on eight. More than that buys contention and
memory, not time. That is the whole reason the previous five-page peak of 1.6 GB
is now 1.32 GB: the wave is capped, not the work.

### Memory

The single-image peak is 415–423 MiB and does not move with the thread count or
with preprocessing — the five ONNX sessions set that floor, not the page. A
300 DPI A4 page adds roughly 200 MiB for each page held in flight, which is what
the 1.32 GiB five-page figure is made of and why the default is 2 and not 5.

## J. Packages

### The installer

| Artefact | Scope | Built by |
| --- | --- | --- |
| `Zeidex.Search_0.6.1_x64-setup.exe` (NSIS) | per-user by default; per-machine with `/AllUsers` or the admin prompt | `release.yml`, `windows-latest` |
| `Zeidex.Search_0.6.1_x64_en-US.msi` | per-machine (`InstallScope="perMachine"`) | `release.yml`, WiX |
| `Zeidex.Search_0.6.1_amd64.deb` | system package, dependencies repaired before install | `release.yml`, `ubuntu-22.04` |
| `Zeidex.Search_0.6.1_amd64.AppImage` | portable | same |

`installMode` moved from `currentUser` to `both`. In Tauri's NSIS template that
is the multi-user mode: the installer asks for the highest execution level,
`MULTIUSER_INIT` reads `/AllUsers` or `/CurrentUser` from the command line, and
an interactive install shows the choice. The value is not `perMachine` because
that would force an administrator prompt on the user who only wants the app in
their own profile. The MSI was already per-machine and did not change.

### What the release job proves

The Windows job is the only place a Windows package is executed, so it is the
only evidence for the installer and the startup entry. It runs, in order:

1. `setup.exe /S /AllUsers`, then fails unless the uninstall entry is under
   `HKLM`, `InstallLocation` (quotes trimmed) is inside `Program Files`, and
   `zeidex.exe`, `onnxruntime.dll` and `pdfium.dll` are present.
2. `zeidex.exe --register-startup`, then fails unless
   `HKCU\...\Run\Zeidex Search` exists and names that executable.
3. Writes a disabled `StartupApproved\Run` blob, runs `--register-startup`
   again, and fails unless the blob is gone — the switch has to be able to undo
   a disable made in Task Manager.
4. `uninstall.exe /S /AllUsers`, then fails if `zeidex.exe` or the `Run` value
   survives.

The Linux job installs the `.deb` and checks the desktop entry before the asset
is uploaded. Nothing in either job observes a GUI session: the startup entry is
proven through the registry and the CLI flags, not by signing in.

### The startup entry

| Platform | Mechanism | Removed by |
| --- | --- | --- |
| Windows | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Zeidex Search` = `"<exe>" --autostart` | the Settings switch, `--unregister-startup`, or the NSIS uninstaller (it deletes `Run\<productName>`) |
| Linux | `$XDG_CONFIG_HOME/autostart/zeidex.desktop` | the Settings switch, or deleting the file |
| macOS | `~/Library/LaunchAgents/com.zeidexsoft.zeidex.plist` | the Settings switch, or removing the plist |

Three rules decide when it is written:

- **First launch only adds.** `reconcile(first_launch)` is called before
  `AppState` writes the config file, so `first_launch` is true exactly once per
  user profile. Turning the entry off therefore sticks.
- **Later launches only repair.** An entry that points at an older copy (a
  per-user 0.5.x install replaced by a machine-wide 0.6.1 install) is rewritten
  to the running executable; an entry the user removed is left removed. A stale
  entry that the user switched off in Windows' own startup list is removed rather
  than rewritten, because rewriting the value would clear the `0x03` blob and
  start launching at login against that choice.
- **The Windows value name is the product name.** The NSIS uninstaller deletes
  `Run\<productName>`; any other name would survive an uninstall and launch a
  deleted executable at the next sign-in. The 0.5.x name (`Zeidex`) is removed
  when the entry is written or cleared, so an upgrade cannot leave two.

`StartupApproved\Run\<name>` is read as part of the status: a `0x02` blob (or no
blob at all) is enabled, `0x03`/`0x06` is disabled. `set(true)` deletes the blob
so switching the app back on in Zeidex also re-enables it in Windows' own list.
`repair` deliberately does not clear the blob: an entry the user disabled stays
disabled, and a stale entry that is disabled is removed instead of migrated.

A debug build is skipped: registering `target/debug` would put a cargo build in
the startup list.

## K. What was not exercised

Listed with the reason, not as done:

| Thing | Why not |
| --- | --- |
| Windows runtime and GUI | This host is Linux aarch64. `ci.yml` runs format, clippy, the core and shell test suites and the frontend tests on `windows-latest`, and `release.yml` builds and executes the installed binary there, but no Windows desktop session was observed in this environment: the tray menu, Start Minimized, the webview and the window behaviour were not seen. The registry writes themselves are checked by the release job. |
| A real sign-in | The `Run` value and the `StartupApproved` blob are written and read by the release job, but no job signs out and back in, so "Windows launches it at login" rests on the documented `Run` semantics, not on an observed launch. The Linux XDG file and the macOS plist are covered by unit tests only; no desktop login session was exercised on either. |
| MSI/NSIS installers | Built and executed only by the Windows runner in `release.yml`; their digests are reported from the release, not from a local build. The per-machine silent install, the startup entry, the re-enable path and the uninstall are the installation evidence, and they run on the runner, not here. |
| GPU execution (CUDA / DirectML) | No CUDA or DirectML device or driver on this host. The provider selection and the CPU retry in `load_session` are in the code, but the fallback was never triggered by a real driver failure here; only session creation on CPU was exercised. |
| macOS | Built from source, not tested; no Mac host. |
| Perspective correction | Deliberately absent: the detector exposes axis-aligned line boxes, not the four page corners, so a warp would be applied to a guessed quad. The lighting half is covered by illumination flattening. |
| Handwritten Arabic | The corpus is rendered text (`tools/make-arabic-corpus.py`). Nothing here measures handwriting. |
| Very large documents | The benchmark covers the shipped fixtures (one and two pages) and one five-page file; a 200-page file was not run end-to-end here. The page loop is bounded and streaming, but "works at 200 pages" is not measured. |
| Code signing | No signing certificate; installers are unsigned. |
| Retry-a-page inside the running desktop shell | The frontend logic has unit tests and the payload types are shared, but the Tauri command path was not driven against a real failed page in a GUI session here. |
| Windows unit tests in the release gate | `release.yml` builds and executes the Windows package but runs the shell unit suite only on Ubuntu; `ci.yml` runs that suite on `windows-latest` for pull requests, not for a tag. That gap let a real defect reach the published 0.6.1 binary: `free_space_mb` canonicalizes the path, Windows returns `\\?\C:\…`, and the component-wise `starts_with("C:\\")` matched no disk, so the hardware advisor reported 0 free space and the pre-download check was skipped. The Windows unit suite on a dependency pull request found it after the tag. The fix — strip the verbatim marker, with tests for drive and UNC forms — is on `main` and is not in the 0.6.1 binaries. |

## L. GitHub release

Tag `v0.6.1` points at `f9db3259a5620415ced80b8c4654ebc87a0bca20`. Pushing it ran
[release run 47738658087](https://github.com/zeiad6/zeidex-search/actions/runs/47738658087)
in 21m20s, and all three jobs passed:

| Job | Time | Result |
| --- | --- | --- |
| Verify the tagged commit | 7m38s | format, clippy, the core suites with the real models, the shell suite and the frontend suite |
| Linux bundles | 5m22s | built `.deb` + AppImage, installed the `.deb` on `ubuntu-22.04`, checked the package state and the desktop entry |
| Windows bundles | 13m37s | built MSI + NSIS, installed per-machine, proved the startup entry and the re-enable path, uninstalled |

The release is published, not a draft, and is the repository's Latest:
<https://github.com/zeiad6/zeidex-search/releases/tag/v0.6.1>.

| Asset | Size (bytes) | SHA256 |
| --- | ---: | --- |
| `Zeidex.Search_0.6.1_x64-setup.exe` (NSIS) | 52,196,907 | `cf992f1052af5522dcbcde3c1f21e610957cf4aa40a2fff211ebf85511df6a40` |
| `Zeidex.Search_0.6.1_x64_en-US.msi` | 57,339,904 | `853ae1f7441df00717bc288798de7177d5db6d6eda00b66b0e58e37b4440a3de` |
| `Zeidex.Search_0.6.1_amd64.deb` | 57,986,686 | `8d1a6f2fa5c278ef004ed4802d3b18e566ca5704b2d6ea42c8ec7106a727df0a` |
| `Zeidex.Search_0.6.1_amd64.AppImage` | 139,418,104 | `eda58404062127fc582e38b49901a35909688a3026cc55145888e8996e3ffecc` |

`SHA256SUMS` is attached with the same four lines, and GitHub's own asset
metadata (`digest`) agrees with them. The digests were taken from that metadata
after the assets were uploaded; no asset was rebuilt locally, so they describe
exactly the bytes a download receives.

Evidence from the Windows job, quoted from its log:

```text
installed to: C:\Program Files\Zeidex Search
startup entry: "C:\Program Files\Zeidex Search\zeidex.exe" --autostart
the startup entry re-enables a disabled OS entry
installed, verified, registered and removed cleanly: zeidex.exe
```

The Linux job's package manager reported `Status: install ok installed` and
`Version: 0.6.1`.

The 0.6.0 draft was left unpublished. Its run failed on the PowerShell
`InstallLocation` check — the package itself installed — and 0.6.1 supersedes it
with that check fixed and the per-machine and startup gates added.

The publish step warned that the release body exceeds the action's 32,766-character
environment limit. The body it actually set matched `RELEASE_NOTES.md` exactly
(`diff` reported no difference), so nothing was truncated; the checksum table was
appended to the published body after that comparison, and the `SHA256SUMS` asset
was uploaded at the same time.

One known issue remains in the 0.6.1 binaries: on Windows the hardware
advisor reports 0 MB of free space, because `canonicalize` returns a verbatim
path (`\\?\C:\…`) and the disk mount is `C:\`. The pre-download space check is
skipped as a result (`free_mb != 0` guards it). 0.6.2 fixes it; see below.

### 0.6.2

Tag `v0.6.2` points at `1ce7956`, 0.6.1 plus the free-space fix. Its release run
[47745049339](https://github.com/zeiad6/zeidex-search/actions/runs/47745049339)
passed all three jobs in 22m48s — verify 10m23s, Linux bundles 4m37s, Windows
bundles 12m20s — and the release is published and Latest:
<https://github.com/zeiad6/zeidex-search/releases/tag/v0.6.2>.

| Asset | Size (bytes) | SHA256 |
| --- | ---: | --- |
| `Zeidex.Search_0.6.2_x64-setup.exe` (NSIS) | 52,176,203 | `7961c2e20e7a56df7e3299c31a7a69894a0a7251ee61fba75c5c19616f30bfd6` |
| `Zeidex.Search_0.6.2_x64_en-US.msi` | 57,335,808 | `56f1969d8b64bdaf139867575565d8abf8c85fe7a7a2c77a38892f6604b61f34` |
| `Zeidex.Search_0.6.2_amd64.deb` | 57,982,030 | `210967aba7b3d34c9842e08af74d37f371cac38adf4d5135ac564deadfdbd377` |
| `Zeidex.Search_0.6.2_amd64.AppImage` | 139,442,680 | `d2153099bdc9897f90e7da4e2cdc2496c4ca7d93aded539f93487ad64fe88036` |

`SHA256SUMS` carries the same four lines. The Windows job repeated the
per-machine install, the startup entry, the re-enable path and the uninstall;
the Linux job repeated the `.deb` install. The release body matched
`RELEASE_NOTES.md` exactly before the checksum table was appended.

The 0.6.1 release remains published as a previous version. The 0.6.0 draft is
still unpublished and superseded.
