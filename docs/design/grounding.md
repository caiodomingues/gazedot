# Grounding: webcam eye-tracking overlay (Windows, Rust)

Greenfield. No surrounding codebase. Constraints come from the machine, the user's requirements and the platform.

## Requirements (confirmed with the user)

- Rust, Windows 11 only. Priorities: good performance, low RAM, low CPU. It runs all day in the background.
- Input: the user's webcam. Output: an estimate of where on screen the user is looking.
- A transparent, always-on-top, click-through layer over the desktop that shows a small semi-transparent gaze dot where the user is looking. A global hotkey toggles the dot. The same layer shows the targets of a 9-point (or so) calibration.
- Usage tracking: log to a local SQLite database which process/window was under the user's gaze, for how long, and whether the user was looking at the screen at all (present and attending vs away). App/window granularity, not raw samples, not heatmaps.
- Frames never leave memory; nothing is uploaded.

## Machine

- CPU: AMD Ryzen 7 5700X3D, 8 cores / 16 threads. GPU: NVIDIA RTX 3060 (available, but CPU inference must be the baseline; low CPU is a goal, so GPU offload is an option, not a requirement).
- Displays: two 1920x1080 monitors side by side, 24" (53 x 30 cm each). Virtual desktop spans x 0..3840, y 0..1080. DISPLAY1 primary at (0,0), DISPLAY2 at (1920,0).
- Camera: Logitech HD Pro Webcam C920 (UVC; MJPEG and YUY2; 640x480@30 and 1280x720@30 available).
- Toolchain: being installed now (rustup, MSVC target x86_64-pc-windows-msvc, VS 2022 Build Tools). No existing Cargo project.

## Physical limits that shape the design

- Webcam gaze accuracy after per-user calibration is roughly 2-4 degrees, about 2-5 cm at 60 cm viewing distance. That is window/region-level, never word-level. Head movement after calibration degrades accuracy; head pose must be part of the feature set or the mapping drifts.
- Across two monitors the far edge of the non-camera monitor is a steep angle; expect worse accuracy there. Which monitor is looked at is reliable; exact position on the far monitor is not.
- Blinks, looking at the keyboard and leaving the desk must be classified, not mapped to a screen point.

## Building blocks known in the ecosystem (choose, don't assume all)

- Camera capture: `nokhwa` (MSMF backend) or the `windows` crate calling Media Foundation `IMFSourceReader` directly (can request NV12/YUY2/RGB32 at a chosen resolution and frame rate; blocking `ReadSample` on a dedicated thread).
- Face/eye landmarks: MediaPipe models (BlazeFace short-range detector 128x128; Face Mesh 468 landmarks at 192x192; iris landmark 64x64, or the 478-landmark "attention" face mesh with iris). Official releases are `.tflite`; ONNX conversions exist (e.g. PINTO model zoo). Inference: `ort` (ONNX Runtime, native DLL ~10-20 MB, fast, optional DirectML/CUDA) or `tract-onnx` (pure Rust, no native dependency, slower). Detector runs only when tracking is lost; otherwise crop the ROI from the previous frame's landmarks (MediaPipe's own tracking strategy).
- Gaze mapping: classic webcam approach is a per-user regression (ridge / 2nd-order polynomial) from eye features (iris centre relative to eye corners and lids, both eyes) plus head pose to screen coordinates, fitted from calibration samples. Alternative: appearance-based gaze CNN (L2CS-Net, ETH-XGaze) producing a 3D gaze ray intersected with a screen plane; heavier and still needs screen geometry calibration.
- Smoothing/events: One Euro filter for the dot; fixation vs saccade (I-VT or I-DT) and blink detection (eye aspect ratio).
- Overlay: a Win32 window with `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` is click-through and hidden from the taskbar/Alt-Tab. A full-screen layered window repainted at 30 Hz costs real CPU; a small dot-sized layered window moved with `SetWindowPos` is nearly free. `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` keeps it out of screenshots/recordings. Global hotkeys via `RegisterHotKey` on the message-loop thread.
- Window under gaze: `WindowFromPoint` (layered+transparent windows are skipped by hit testing) then `GetAncestor(GA_ROOT)`, `GetWindowThreadProcessId`, `QueryFullProcessImageNameW`, `GetWindowTextW`. Foreground window via `GetForegroundWindow`; user input idleness via `GetLastInputInfo`.
- Storage: `rusqlite` with the `bundled` feature. Writing coalesced spans (start, end, process, title, state) instead of per-frame rows keeps write volume tiny.
- Adaptive rate: drop the camera/inference rate when no face is present or the user is idle; full rate (e.g. 15-30 fps) only while a face is tracked.

## Budget targets (to be validated, not assumed)

- CPU: under ~3% of total machine CPU at steady state with a face tracked; under ~1% with nobody at the desk.
- RAM: under ~100 MB resident including the inference runtime and models.
- Latency camera-frame to dot: under ~100 ms.
