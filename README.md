# gazedot

Webcam eye tracking for Windows 11, written in Rust. gazedot estimates where you
are looking from an ordinary webcam, draws a faint click-through lens over the
screen and logs which window your gaze rests on, so you can see how you actually
spend time at the computer.

- Runs all day in the background: about 1-2% of machine CPU while tracking and
  roughly 60 MB of RAM, less when nobody is at the desk.
- No images are stored or sent anywhere. Only gaze-derived window usage is
  written to a local SQLite database.
- The lens is hidden from screen shares and screenshots by default; a setting
  makes it visible to viewers.

Expect webcam-grade accuracy: a median error of roughly 4-7 degrees after
calibration, which is enough to tell windows apart but not words on a line.
Tracking a single monitor is usually more accurate than spanning several.

## Requirements

- Windows 11, x64
- A UVC webcam (developed with a Logitech C920) mounted at the top of a monitor
- Rust (stable, 1.85+) and Node.js 20+ to build

## Build

```powershell
cd app
npm install
npm run app        # tauri build --no-bundle; produces target\release\gazedot.exe
```

`cargo build --release -p gazedot` builds `gazedot-cli`, which offers
`report`, `bench`, `vision-check` and `calib-eval`.

## Use

Start `gazedot.exe`; it lives in the tray. Open the dashboard from the tray or
with Ctrl+Alt+D and run a calibration: targets appear on each tracked monitor and
you look at them as you normally would, turning your head when needed.

| Hotkey | Action |
|---|---|
| Ctrl+Alt+G | Show or hide the lens |
| Ctrl+Alt+C | Calibrate (Esc cancels) |
| Ctrl+Alt+P | Pause or resume; releases the camera |
| Ctrl+Alt+D | Open the dashboard |

Settings are edited from the dashboard and stored in
`%APPDATA%\gazedot\config.toml`. Usage data and calibration runs live in
`%LOCALAPPDATA%\gazedot`.

## How it works

Frames come from Media Foundation. BlazeFace finds the face and MediaPipe's
478-point face landmarker, run through ONNX Runtime, locates the eyes and irises.
A ridge regression maps eye features to gaze angles in the head frame; these are
rotated by the head pose, cast onto the physical monitor planes and corrected by a
per-monitor affine fit from calibration. A pure state machine (`src/policy`)
decides presence, calibration and camera pacing; the Windows shell (`src/shell`)
owns the camera, the layered overlay window and the window probe.

Design notes are in [`docs/design`](docs/design).

## Third-party assets

- `models/*.onnx`: converted from Google's MediaPipe Face Landmarker, Apache
  License 2.0. See [`models/NOTICE.md`](models/NOTICE.md).
- Inter and Space Mono fonts: SIL Open Font License 1.1, license texts in
  [`app/public/fonts`](app/public/fonts).

## License

[MIT](LICENSE)
