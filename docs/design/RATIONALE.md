# gazedot: pure policy core, single-owner loop, streaming camera

## Problem

We need a Windows 11 background utility that runs all day. It estimates gaze from a C920 webcam and draws a click-through dot over a 3840x1080 two-monitor desktop. The same layer shows calibration targets. It also logs which window the user looked at, and whether the user was looking at the screen at all, into SQLite. The budget is tight: about 3% of machine CPU while tracking, about 1% when nobody is at the desk, under 100 MB RAM and under 100 ms from frame to dot. Three facts make the shape non-obvious:

- The dominant cost all day is not peak inference. It is everything that keeps running when nothing interesting happens: camera streaming, wake-ups, spin-waits and arenas.
- Gaze is only accurate to 2-4 degrees, so window-level attribution needs hysteresis more than frame rate.
- The far monitor sits at a steep angle, so the gaze mapping must handle geometry rather than extrapolate a polynomial.

## Usage (caller's view)

**User quickstart**

```
gazedot.exe                 # start in the background; tray icon appears; dot hidden; logging starts
gazedot.exe --calibrate     # start and calibrate immediately (first run does this automatically via a tray notice)
gazedot.exe --stats         # also log per-minute CPU %, RSS, fps, inference µs per presence phase
gazedot.exe report [--day 2026-12-18] [--top 15]   # text summary; safe while the app runs (WAL)
```

| Hotkey (default) | Effect |
|---|---|
| Ctrl+Alt+G | Show/hide the gaze dot. **Only the dot.** Tracking and logging continue either way (assumption, see Open questions). |
| Ctrl+Alt+C | Calibrate: 3x3 targets per monitor (18 on this machine, about 29 s). Esc cancels. Esc is registered only while calibrating. |
| Ctrl+Alt+P | Pause or resume. The camera is released and the LED goes off. Logged as `paused`. |

The tray menu offers the same three actions plus Quit. Lock, suspend and display-off pause automatically.

`%APPDATA%\gazedot\config.toml` is optional and every key has a default:

```toml
[camera]
name = "C920"              # substring of the friendly name; default: first camera
above_display = 1          # the camera sits on top of DISPLAY1...
offset_x_mm = 0            # ...centred
offset_y_mm = 10
[hotkeys]
toggle_dot = "Ctrl+Alt+G"
calibrate = "Ctrl+Alt+C"
pause = "Ctrl+Alt+P"
[dot]
diameter_px = 18
color = "#ff3b30"
opacity = 0.55
visible_on_start = false
[tracking]
switch_dwell_ms = 600      # how long a new window must hold gaze before the span switches
away_after_ms = 4000
checkpoint_s = 30          # maximum usage lost on a hard crash
dot_fps = 30
log_fps = 10
sleep_after_min = 20       # away this long with no input: camera off until the next input
```

Data lives in `%LOCALAPPDATA%\gazedot\usage.sqlite3`, with three tables: `sessions`, `spans` and `calibrations`. A span is `(start_ms, end_ms, activity ∈ {attending, present, off_screen, away, paused, unavailable}, exe, title)`. The two ONNX models are committed under `models/` (converted from Google's MediaPipe bundle by `scripts/convert-models.ps1`) and embedded in the binary.

**Internal call sites.** The types below were derived from these.

1. The shell drives policy. This is the only place `policy::Core` is called (`shell/mod.rs`):

   ```rust
   fn feed(&mut self, event: Event) {
       let now = self.clock.now();
       self.core.handle(now, event, &mut self.effects);
       let mut i = 0;
       while i < self.effects.len() {              // answering a probe appends more effects
           match &self.effects[i] {
               Effect::Probe(p) => {
                   let w = self.probe.at(*p);
                   self.core.handle(self.clock.now(), Event::WindowAt { point: *p, window: w }, &mut self.effects);
               }
               Effect::Persist(op) => { let _ = self.store.apply(op).inspect_err(|e| tracing::warn!(%e)); }
               Effect::Notify(n) => self.tray.notify(n),
               Effect::Quit => self.quit = true,
           }
           i += 1;
       }
       self.effects.clear();
       self.reconcile(now);
   }

   fn reconcile(&mut self, now: Now) {
       let d = self.core.desired();          // declarative: overlay, camera demand, wake_at, Esc
       self.overlay.show(&d.overlay);        // diffed; no-op if unchanged
       if self.camera.reconcile(&d.camera, now.mono).is_err() {   // opens/closes, picks native rate, pulls if due
           control::enqueue(ShellMsg::CameraFailed);              // delivered next loop turn, never recursively
       }
       self.hotkeys.set_escape(d.escape_cancels);
       self.wake_at = d.wake_at;
   }
   ```

2. A frame arrives (`shell/mod.rs::on_frame`). Vision runs inline on the owner thread:

   ```rust
   let locked = self.camera.take(delivery)?;            // Lock2D on the MF buffer; zero copy
   let obs = self.vision.observe(&locked.frame(), since_last);   // -> gaze::Observation
   drop(locked);
   self.feed(Event::Frame { captured: now.mono, observation: obs });
   ```

3. A policy test. There is no camera, window or database; it is a script of events (`policy/mod.rs` tests):

   ```rust
   let mut core = Core::new(cfg(), SessionId(1), t(0));
   core.handle(t(0), env_with_calibration(), &mut out);
   for ms in (0..3000).step_by(200) {
       core.handle(t(ms), face_looking_at(500, 400), &mut out);
       answer_probes(&mut core, &mut out, chrome());
   }
   core.handle(t(3200), no_face(), &mut out);
   core.handle(t(7300), Event::Tick, &mut out);      // away_after elapsed, no input
   assert_last_span(&out, Activity::Away, starts_at(3200)); // backdated to the first face-less frame
   // away: native 5 fps, one frame in five processed
   assert_eq!(core.desired().camera, CameraDemand::Stream { fps: 5, process_every: 5 });
   ```

## Shape

**One owner, one pure policy core, one pull-driven camera.** Three load-bearing decisions follow.

### 1. Threads and ownership: single owner, zero shared mutable state

| Thread | Runs | Owns |
|---|---|---|
| Loop thread (main) | Win32 message loop (`MsgWaitForMultipleObjectsEx`), vision inference inline, SQLite writes, overlay and probe calls | **Everything**: `policy::Core`, `Vision` (ORT sessions, ROI), `Store`, `Overlay`, `Camera`, `WindowProbe`, `Hotkeys`, `Tray` |
| MF callback thread (Media Foundation's work queue, not ours) | `OnReadSample` only: box the sample and `PostMessageW` it to the control window | Nothing that outlives the call. Ownership moves through the message. |

There are no channels, `Arc<Mutex>` or atomics in app code. Window procedures only translate messages into an `INBOX` queue, with two exceptions that must act before returning. `WM_ENDSESSION` closes the open span, because Windows may kill the process. `PBT_APMSUSPEND` pauses, because the machine may sleep before the loop runs again. Both take the `App` with `try_borrow_mut`, never `borrow_mut`. A sent message can arrive mid-`feed` during any cross-process call (for example `Shell_NotifyIconW`). If the borrow fails, the message is queued and the last checkpoint (at most 30 s old) stands (`shell/control.rs`).

**Worst-case loop stall** per frame (estimates, all unmeasured): vision 4-7 ms when reacquiring (detector plus landmarker), probe ≤ 0.1 ms, SQLite upsert < 1 ms (WAL, no fsync), overlay < 0.2 ms, for about 8 ms total. That is well inside the 50 ms frame interval at 20 fps and the 100 ms latency budget. A rare WAL auto-checkpoint adds a few ms. A second thread would buy nothing that is measurable here and would cost a lock and a handoff.

### 2. Pure policy core (`policy`): events in, effects plus desired state out

`Core::handle(now, Event, &mut Vec<Effect>)` and `Core::desired() -> Desired` are the whole policy surface. Core owns presence classification, fixation detection, dot filtering, span coalescing, the calibration flow, pause reasons and frame pacing. The shell knows none of these rules.

- **`Desired`** holds state the shell reconciles toward: overlay view, camera demand, next wake-up and Esc registration. Reconciling is a diff, so it is idempotent by construction and a missed application heals itself (per make-operations-idempotent).
- **`Effect`** holds one-shots: `Probe`, `Persist(StoreOp)`, `Notify` and `Quit`. `StoreOp::UpsertSpan` is keyed by `(session, seq)`, so effects can also be re-applied safely.
- **Types encode invariants.**
  - `gaze::Observation` is `NoFace | Face(..)`, and `GazeEstimate` is `OnScreen | OffScreen | EyesClosed`. A blink therefore cannot become a screen point.
  - `policy::Environment` bundles the layout with the model fitted against it, and is replaced wholesale on display change. A model cannot outlive its layout.
  - `PauseSet` is a set. "Locked while user-paused" unwinds correctly in any order.
  - `DesktopPoint` (virtual-desktop physical px) is the only screen coordinate type.
  - `ActivityKind::ALL` is the one list of activity names. The store inserts it into an `activities` lookup table on every open and `spans.activity` references that table, so there is no second hand-written list.
- **Validation at boundaries.**
  - `config` turns TOML into domain types once.
  - `vision::Frame::new` validates buffer and stride.
  - `store` owns all SQL and row mapping, and no `rusqlite` type leaves it (per boundary-discipline).

### 3. Streaming camera with adaptive native rate

The policy computes `CameraDemand::Off | Stream { fps, process_every }`. While open, the shell keeps exactly one async `ReadSample` pending and re-issues it as soon as a delivery is taken, so the source reader never queues frames and every delivery is the newest one. Cost drops by renegotiating the camera's native rate and by processing one frame in N, never by delaying reads: a read issued late can return a frame the source buffered long ago.

| State | Demand |
|---|---|
| Any pause (user, lock, suspend, display off) | `Off`: device released, LED off |
| Camera failed < 10 s ago | `Off`, then retry |
| Away ≥ 20 min and no input in that time (**asleep**) | `Off`; a 1 s Tick reads input idleness and reopens on the next input |
| Calibrating | 30 fps |
| Face tracked, **dot visible** | 30 fps |
| Face tracked, **dot hidden** | **10 fps**. Window attribution has a 600 ms dwell anyway, and this is the common all-day state. |
| Face lost < 4 s | 10 fps; the detector runs |
| Away (≥ 4 s, no input) | native 5 fps, 1 frame in 5 processed |

The shell picks the lowest native mode at or above `fps` (YUY2 640x480 offers 5-30 fps on the C920, to verify), so USB and driver work drop with the tier. YUY2 is used rather than MJPEG, so nothing is decoded. Preprocessing samples YUY2 directly into the 128² or 256² tensor and never converts a full frame.

### Gaze method: landmark-feature ridge regression into **angles**, cast through physical geometry

- **Vision.** One embedded MediaPipe FaceLandmarker model (478 landmarks, iris included) runs on a ROI tracked from the previous frame. BlazeFace short-range runs only on loss or after a gap over 400 ms. Head rotation comes from Kabsch alignment against the canonical face's rigid landmarks. Eye depth comes from the iris diameter (11.7 mm anatomical constant), which gives a 3D eye position in mm.
- **Model** (`gaze::GazeModel`).
  - Six **eye-only** features (iris position in an eye-local, roll-corrected frame, averaged over both eyes and weighted by openness, quadratic) are mapped by ridge regression to **eye-in-head** yaw and pitch. That is 6 parameters per output against 18 targets.
  - Head pose is deliberately *not* a regression input. Calibration barely excites head rotation, so ridge would shrink those weights toward zero and leave rotation uncorrected.
  - The measured head rotation turns the eye-in-head angles into a camera-frame ray. That ray is cast from the measured eye position onto the monitor planes (`ScreenLayout`, built from monitor rects, EDID millimetres and the camera mount).
  - A per-monitor 2x3 affine, shrunk toward identity, is fitted on the residuals. It absorbs an inward-angled side monitor and errors in the camera offset.
  - λ is chosen by leave-one-*target*-out error.
- **Why angles rather than pixels.** Head rotation and translation become geometry (the ray rotates and its origin moves) rather than something 18 still-head calibration points must teach a polynomial. The tan-shaped stretch toward the far edge of DISPLAY2 is handled by ray-plane intersection rather than extrapolation. The far monitor gets a lower `confidence`, which dims the dot there.
- **Persisting calibration.** The `calibrations` table stores **raw observations** (the eye-landmark subset plus head pose) with their targets, keyed by a `CalibrationFingerprint`: layout (monitor device interface paths, rects, EDID millimetres, camera mount), camera vid:pid + name (not the symbolic link, which changes with the USB port), frame size, and the SHA-256 of the landmark model file. The model is **refit at load** in microseconds and never stored. Changing the feature function therefore never invalidates anyone (derive, don't sync).
  - **Invalidation.** Any fingerprint mismatch means that calibration does not apply. `WM_DISPLAYCHANGE` and camera changes rebuild the environment. Several fingerprints coexist (newest 5 kept per fingerprint), so re-docking to a known setup restores the old calibration without recalibrating.

### Window under gaze, without hitting the overlay

- **Probe timing.** The policy emits `Probe(point)` at a *fixation*: I-DT, meaning raw points within 2° of dispersion spanning at least 150 ms, probed at their centroid. It probes again every 2 s during a long fixation to catch title changes.
  - A time window is used rather than velocity. Landmark jitter alone (1-2° per frame) exceeds a 40°/s I-VT threshold at 20 fps, and the threshold means something different at 5 fps.
  - **Fallback.** If jitter prevents any fixation for 1 s, the policy probes the median of the last second of points. Attribution degrades to coarser, never to nothing.
- **Lookup.** `Probe { at, radius_px }` carries the calibrated error on that monitor. The shell calls `WindowFromPoint` at the centre and at four points on that circle, maps each to its root with `GetAncestor(GA_ROOT)` and takes a majority vote; ties go to the foreground window when it is a candidate. On the far monitor the radius is larger, so ambiguous gaze defers to focus instead of flickering between tiled windows. `WindowFromPoint` skips the overlay because it is `WS_EX_LAYERED | WS_EX_TRANSPARENT`.
- **Defence in depth.** If the root's pid is our own, the probe walks `GW_HWNDNEXT` to the first visible, non-cloaked, foreign window containing the point.
- **Process details.** The exe comes from `QueryFullProcessImageNameW` (limited-information access) through a 32-entry pid cache. UWP windows are unwrapped from `ApplicationFrameHost.exe`. The title comes from `GetWindowTextW`, which does not send `WM_GETTEXT` across processes, so a hung app cannot stall the loop.
- **No logging while calibrating.** While calibrating or paused, gaze never reaches `SpanLog` and usage records `paused`. Staring at targets is never logged as app usage.

### Span coalescing and crash safety

- **Tiling.** `SpanLog` keeps exactly one open span. Spans tile time with no gaps.
- **Switching.** A switch commits only after the candidate has held for its dwell: 600 ms for a window and 1.5 s for off-screen. Away and present are already debounced upstream.
- **Backdating.** The new span is backdated to when the candidate began, so dwell adds commit latency but no duration error. A 300 ms glance at another window never exists. `began` is clamped to the open span's last confirmed time, so a 2 s re-probe that finds a new title cannot retroactively claim time already confirmed for the old one.
- **Title changes split a span.** Window identity is (hwnd, pid, title).
- **One upsert for every write.** Open, checkpoint (every 30 s) and close are all the same `UPSERT … ON CONFLICT(session_id, seq) DO UPDATE SET end_ms`.
- **Crash behaviour.** A crash leaves the last checkpoint, which is a valid but shorter span. Startup needs **no repair pass**.
- **Clocks.** Durations use QPC monotonic time. A span's wall start is read once when it opens (clamped to the previous span's end) and its end is that start plus a monotonic duration, so `end ≥ start` holds by construction and NTP/DST jumps cannot violate the schema's `CHECK`.
- **Gaps.** Samples more than 5 s apart (suspend, stalled loop) close the open span at its last confirmed time instead of bridging the gap.
- **Forced closes.** Lock, suspend and display-off close the span into `paused` immediately. A camera that is missing, failing or held by another app is logged as `unavailable`, never as `away` or `paused`.

### Presence: "idle is not away"

- **Away** requires no face for 4 s *and* no keyboard or mouse input within the grace window.
- **Present.** No face but recent input means `present`, for example leaning out of frame.
- **Idle with a face visible** (reading, video) stays `attending`.
- **Eyes closed.** Under 400 ms is a blink and holds the previous state. Longer counts as `off_screen`.
- **Off-screen.** A gaze ray that misses every monitor (keyboard, phone) is `off_screen`.

### Inference runtime: `ort` (ONNX Runtime) on the CPU execution provider

Budget arithmetic:

- 3% of 16 logical CPUs is about 480 ms of CPU per wall second.
- **Dot visible:** 20 fps × (landmarker ~2-4 ms + preprocess ~0.3 ms) ≈ 50-90 ms/s ≈ **0.3-0.6% of the machine**.
- **Dot hidden:** 5 fps ≈ 0.1-0.15%.
- **Away:** under 0.02% for inference.
- Inference is therefore not the risk. Streaming, wake-ups and runtime idle behaviour are.

Hence the ORT settings:

- One intra-op and one inter-op thread.
- **`allow_spinning = 0`.** The default spin-wait burns a core at idle.
- CPU memory arena off.
- Models embedded with `include_bytes!`; the landmarker's SHA-256 is computed at load and goes into the calibration fingerprint.
- Statically linked through `download-binaries`, so no DLL hunting.

Measured on the C920 (`gazedot bench`, no face in frame): 49 MB working set after loading both models, 55 MB while streaming; detector pass 2.0 ms p50; process CPU 0.42% of the machine at 30 fps, 0.12% at 10 fps, 0.10% at 5 fps. Camera Frame Server CPU (outside the process) is not yet measured, and the landmarker cost with a face present is still to be measured.

### Interface depth

- **`policy::Core`**: 2 methods plus 4 enums, hiding every policy in the app.
- **`Vision`**: `observe(frame) -> Observation`, hiding two models, ROI tracking, warps and head pose.
- **`Store`**: `apply(&StoreOp)` is the single write path, plus `calibration_for` and `day_summary`.
- **`Overlay`**: `show(&OverlayView)`.
- **`Camera`**: `reconcile(&CameraDemand)` plus `take`.

The shell's modules hide Win32 entirely. The only wire-ish types that cross module boundaries are domain enums.

**Deliberately not done:**

- Raw samples, heatmaps, frames to disk (including for debugging) and GPU execution providers.
- A settings UI.
- Per-word accuracy claims.

### Dashboard (Tauri) and the engine boundary

Added after the user asked for a UI to watch tracking and calibration. Tauri takes the main thread, so the shape changed in one place only: the loop that was the main thread is now the **engine thread**, and everything else above still holds.

- **Threads.** Tauri's main thread owns the tray, the dashboard window and the process lifetime. The engine thread owns the same things the loop thread owned (control window, `RegisterHotKey`, overlay, MF callback target, `Core`, vision, store). All of those are thread-affine to the engine thread. The engine does its own `CoInitializeEx(MTA)` + `MFStartup` and sets per-monitor-v2 DPI awareness *on its thread*, so desktop pixels stay physical whatever the host manifest says. WebView2 keeps its STA on the main thread.
- **Boundary.** UI to engine: an mpsc channel plus a `WM_APP_UI` post to wake the engine's `MsgWaitForMultipleObjectsEx`. Engine to UI: two single-slot mailboxes (`Shared.status`, `Shared.preview`) that the dashboard *pulls* (status at 5 Hz, preview at ~15 Hz, raw bytes through `tauri::ipc::Response`, no base64), plus `UiSink` callbacks for "open the dashboard", notices, and "engine stopped". The engine never blocks on the UI; the mutexes guard a single assignment each.
- **Policy inputs.** "Dashboard open with preview" is `Event::Dashboard`, and `pacing::Inputs.preview` keeps the camera at ≥ 15 fps while it is on (except paused or camera down). The asleep tier is suppressed while previewing. Opening the dashboard is `HotkeyAction::OpenDashboard` (Ctrl+Alt+D), not a `UserAction`: it is UI, and `Core` never sees it.
- **Single owners.** One tray (Tauri's, so the native `tray.rs` was deleted). One single-instance guard (the named mutex; no Tauri plugin). A second launch finds the engine's control window by class and posts `WM_APP_SHOW`.
- **Lifetime.** Closing the dashboard destroys the webview (`ExitRequested` is prevented), so WebView2 memory is held only while it is open. Quit (tray, or end of session) goes to the engine first; the engine closes its open span and calls `UiSink::stopped`, which ends the Tauri loop.
- **Crates.** Library (`gazedot`), CLI (`gazedot-cli`: bench, report, vision-check), app (`app/src-tauri`, binary `gazedot`). Tauri pulls its own `windows` crate version; nothing Win32-typed crosses the boundary (HWNDs travel as `isize`).
- **Build.** `npm run app` in `app/` (`tauri build --no-bundle`). A plain `cargo build -p gazedot-app` compiles Tauri in dev mode, and that binary loads the dev server URL instead of the embedded frontend.
- **Measured** (C920, face in frame, release build): vision 8.8 ms per frame with the landmarker running; with the dashboard open and previewing at 15 fps the tracker process uses 0.91% of the machine at 72 MB, plus about 120 MB for WebView2, which is freed when the dashboard closes.
- **Reads.** The dashboard's "today" view opens a read-only SQLite connection per request. The single-writer rule from synthesis is unchanged: the engine is still the only writer.

## Synthesis decision

Two runners (both Opus) designed independently; a third Opus instance cross-judged them read-only.

- **Candidate A**: three threads (UI, vision with capture + inference, usage poller), latest-value slots, pixel-space ridge regression with head-pose terms, sync reader at renegotiated native rates.
- **Candidate B**: one owner thread driving a pure `policy::Core` (events in, effects + declarative `Desired` out), inference inline, pull-paced async camera, ridge regression to eye-in-head angles cast through physical screen geometry.

**Base: B.** Judge and orchestrator agreed. Its load-bearing asset, every policy decision in one pure state machine tested by replaying event scripts, cannot be grafted into A; A's strengths are leaf-level and transplant cleanly. B also scored higher on gaze correctness (head rotation and the far monitor handled by geometry, not extrapolation) and on "idle is not away".

**Grafts from A:**
- **Camera pacing.** B's pull pacing ("ask later") rested on an unverified assumption that a delayed read returns a fresh frame, plus a timer-lead hack. Replaced by A's model: stream at a renegotiated native rate with one read always pending, process one in N. `CameraDemand` became `Off | Stream { fps, process_every }`.
- **Asleep tier.** After 20 min with no face and no input the camera closes; input reopens it.
- **Window lookup vote.** Five-point `WindowFromPoint` vote over the calibrated error radius, foreground tiebreak; `Effect::Probe` carries `radius_px`, `GazeModel` exposes it.
- **`Unavailable` activity**, distinct from `Paused`.
- **Fingerprint identity.** Camera by vid:pid + name, monitors by device interface path, landmark model by SHA-256 (replacing a hand-bumped id); newest 5 calibrations kept per fingerprint.
- **Activity list derived** into a lookup table instead of a hand-synced `CHECK`.
- **Model identity by hash.** The landmarker's SHA-256 replaces a hand-bumped id. (Models stayed embedded: once the converted files were committed, separate files only added a path to lose.)

**Fixed in B by the orchestrator:** span wall times derived from one read at open plus a monotonic duration (B derived wall time per event, so a backward NTP jump could break `CHECK(end ≥ start)`); a gap rule for suspends and stalls; EDID read via SetupAPI, not `GetDeviceCaps`; internal inconsistencies (feature count, I-DT vs velocity wording).

**Rejected from A:** the separate usage thread polling at 1-4 Hz (a second clock for attribution; B's probe-at-fixation is event-driven) and two SQLite connections on one file. Mouse-click drift correction is deferred: polling `GetAsyncKeyState` at 10 fps misses most clicks, and a low-level mouse hook costs a wake-up per mouse event.

**Verification:** the synthesized skeleton passes `cargo check` against the current crates (`windows` 0.101, `ort` 2.0.0-rc.15, `rusqlite` 0.44).

## Tradeoffs accepted

- **Inference on the UI-owning thread.** We accept an estimated 4-7 ms stall of hotkey and overlay handling per frame in exchange for no locks, no channels and one owner per piece of state. If vision ever exceeded about 30 ms, this would be the first thing to revisit.
- **Camera stalls on the loop thread.** We accept that camera open (on unpause or unlock) and the native-rate change (`SetCurrentMediaType`) also run on the loop thread and may block it for hundreds of ms. These are rare transitions, during which the dot freezes. The alternative, a camera-control thread, would split ownership of the device state.
- **Coarse logging rate.** We accept 5 fps gaze while the dot is hidden, which makes window switches commit up to about 200 ms later, in exchange for about 4x less inference and USB work during the common state.
- **Physical setup in config.** We accept a camera mount and EDID sizes in the model, which can be wrong, in exchange for head-translation robustness and sane far-monitor behaviour. The residual affine covers moderate errors.
- **Database bloat from title splits.** We accept more rows, because a title change splits the span, in exchange for window-level answers ("which tab/document"), which is what the log promises.
- **30 s crash window.** We accept that up to 30 s of usage can be lost on a hard crash, in exchange for about 2 writes per minute rather than one per frame.
- **Coupled to one landmark model.** We accept that vision is tied to MediaPipe FaceLandmarker. A different model file has a different SHA-256 and forces recalibration, because raw observations stop being comparable.
- **Camera stays on while someone is away (up to 20 min).** We accept the LED on and a native 5 fps stream during short absences, in exchange for noticing a returning reader who does not touch the keyboard. Past 20 min the camera closes and only input reopens it.
- **No unwinding.** We accept `panic = "abort"`, because checkpointed spans make an abort cheap and the shell installs no unwinding boundaries.

## Alternatives considered

- **Conventional pipeline:** a capture thread feeding an inference thread feeding the UI thread, joined by channels. It hides the same complexity behind a *wider* surface. Every stage has a queue, a backpressure policy and a shutdown protocol. Pacing state is split between the capture thread (rate) and the UI (dot visibility), so either it is shared or it is synced by messages. That is split ownership of the rate decision. It lost because the extra threads buy nothing measurable at about 3 ms per frame, while they add frame queues (RAM, latency) and locks. The pure core is also testable without spinning threads.
- **Fully synchronous reader** (blocking `ReadSample` on the loop thread): this is even simpler, but a blocking read stalls the message loop for up to one frame interval (and for seconds while away). It lost because it either needs a second thread anyway or makes hotkeys laggy.
- **Pixel-space ridge or second-order polynomial with head pose as features:** this is the classic method and has fewer inputs. It lost because head rotation, head translation and the far-monitor stretch must all be learned from 18 still-head points. Ridge shrinks the head terms it never saw vary, and extrapolation at DISPLAY2's far edge is exactly where polynomials fail.
- **Appearance-based gaze CNN** (L2CS-Net, ETH-XGaze): it produces a gaze ray directly and needs less calibration. It lost on budget and licensing. It is a ResNet-scale model at 224², which is 10x+ the landmark cost at 20 fps, and several of its weights are non-commercial. It also still needs screen geometry, which we already have.
- **Separate processes** (tracker service plus overlay or logger): this gives crash isolation, but it adds IPC types on the public surface, two binaries and double runtime RAM, for an app whose crash already costs at most 30 s.
- **`tract-onnx`** (pure Rust, no native code): this was tempting for build simplicity, but it is about 2-3x slower on these graphs. The bigger issue is that the ORT idle-behaviour knobs we need are its strengths, not tract's.

## Open questions and risks

- **Where do the models come from, and under what licences?** All of the following is to be verified before shipping:
  - The plan is MediaPipe `face_detection_short_range.tflite` and FaceLandmarker `face_landmarks_detector.tflite` (478 points), both Apache-2.0 from Google, plus the `canonical_face_model.obj` subset (Apache-2.0).
  - We would convert them ourselves with `tf2onnx` or `tflite2onnx` in a one-off script and commit the ONNX files with the upstream LICENSE/NOTICE. Using PINTO model zoo conversions instead requires checking each model's stated licence and provenance.
  - The FaceLandmarker input size (assumed 256²) and its output layout (presence score, normalised z) are to be verified.
- **How accurate is it across two monitors?** We expect a reliable monitor decision and about 3-5° on DISPLAY2's far half.
  - Is the camera really centred on DISPLAY1? If it sits on the bezel join, the default `CameraMount` is wrong and DISPLAY1 loses its accuracy advantage.
  - Are the monitors coplanar or angled? The residual affine handles a few degrees of yaw. More than about 20° may need a per-monitor yaw parameter in `ScreenLayout`.
  - Validate with the leave-one-target-out error that calibration reports per monitor, plus a 9-point verification pass.
- **How will the CPU budget be validated?**
  - Run with `--stats` for 30 minutes in each regime: dot visible, dot hidden, away, paused. Each per-minute line carries `GetProcessTimes` delta / wall / 16 logical CPUs, working set, fps and vision µs.
  - Cross-check one run with WPR/WPA (CPU Usage (Precise)) to see the `svchost`/FrameServer and USB driver cost that is attributed *outside* our process. Windows Camera Frame Server may carry part of the streaming cost.
  - Pass if all of these hold: ≤ 3% with the dot visible, ≤ 1% away, ≤ 100 MB working set.
  - Frames never touch disk. Policy regressions are tested by replaying recorded *event* scripts through `Core`, never images.
- **Does the camera stay fresh when reads are always pending?** That is the premise of streaming; the spike measures delivery-to-capture latency via `MFSampleExtension_DeviceTimestamp`.
- **Does holding the C920 all day block Teams/Zoom?** If it does, the app logs `unavailable` when it is the one locked out, and a shared-mode open or release-on-request is a follow-up.
- **Is 100 ms frame-to-dot achievable on this camera?** The C920's own glass-to-USB latency is reported anecdotally around 60-100 ms. If so, the camera alone consumes the budget, and only the C920's native 30 fps (not 20) and the inline, no-queue design help. Measure with a blink test: an LED in frame and a photodiode on screen.
- **Does Ctrl+Alt+G hide the dot only?** That is the assumption: tracking and logging continue. A "stop everything" action is Pause (Ctrl+Alt+P).
- **Is storing full window titles acceptable?** They may contain private text. Should there be a config list of exes whose titles are dropped?
- **Should a mid-stream change of `SetCurrentMediaType` be used?** Switching native fps (5 fps away to 10 or 20 fps) may glitch for a few hundred ms. If it is slow, keep a fixed native rate and rely on `process_every` alone, after measuring the streaming cost.
- **Autostart** (Startup-folder shortcut versus a Run key) and **auto-recalibration prompts on drift** are out of scope for v1.

## Next implementation step

Implement `policy` and `store` against event-script tests (fully verifiable without hardware), then the camera spike: open the C920 through the async source reader (YUY2 640x480), stream at 30/10/5 fps native and log delivery latency, process CPU and Camera Frame Server CPU.
