//! Notification-area icon: the only visible UI besides the overlay.
//! Menu and notices; no settings dialog (config is a TOML file).

use windows::Win32::Foundation::HWND;

use crate::policy::{Notice, UserAction};

/// Menu items, in order. Command id = index + 1; one table for building and dispatching.
const MENU: [(&str, UserAction); 4] = [
    ("Show / hide gaze dot", UserAction::ToggleDot),
    ("Calibrate", UserAction::Calibrate),
    ("Pause / resume tracking", UserAction::TogglePause),
    ("Quit", UserAction::Quit),
];

pub(super) struct Tray {
    hwnd: HWND,
}

impl Tray {
    /// Shell_NotifyIconW(NIM_ADD) with uCallbackMessage = WM_APP_TRAY, NOTIFYICON_VERSION_4.
    /// Re-added on the "TaskbarCreated" registered message (Explorer restart).
    pub fn create(hwnd: HWND) -> anyhow::Result<Self> {
        todo!()
    }


    /// Balloon via NIF_INFO. NeedsCalibration is shown once per environment, not on every start.
    pub fn notify(&self, notice: &Notice) {
        todo!()
    }
}

/// Modal popup menu at the cursor; returns the picked action. A free function
/// over the control window's HWND because it runs inside the window proc,
/// which must not touch `App`.
pub(super) fn show_menu(hwnd: HWND) -> Option<UserAction> {
    // TODO: CreatePopupMenu; AppendMenuW for each MENU entry (id = index + 1); SetForegroundWindow(hwnd);
    //   TrackPopupMenu(TPM_RETURNCMD | TPM_NONOTIFY) -> id -> MENU[id - 1].1
    todo!()
}

impl Drop for Tray {
    fn drop(&mut self) {
        // TODO: Shell_NotifyIconW(NIM_DELETE)
    }
}
