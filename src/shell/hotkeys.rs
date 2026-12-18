//! Global hotkeys via `RegisterHotKey` on the control window.
//!
//! One table (`HotkeyBindings::chords`) defines both registration and
//! dispatch: the hotkey id is the index into it, so a binding cannot be
//! registered without also being dispatched, or vice versa.

use windows::Win32::Foundation::HWND;

use crate::policy::UserAction;

/// A parsed chord such as "Ctrl+Alt+G". MOD_NOREPEAT is always added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chord {
    pub modifiers: u32,
    pub vk: u16,
}

impl Chord {
    /// Accepts Ctrl / Alt / Shift / Win + one key (A-Z, 0-9, F1-F24). Errors name the bad token.
    pub fn parse(s: &str) -> Result<Self, String> {
        todo!()
    }
}

/// Validated from config; defaults Ctrl+Alt+G / Ctrl+Alt+C / Ctrl+Alt+P.
#[derive(Clone, Debug)]
pub struct HotkeyBindings {
    pub chords: [(UserAction, Chord); 3],
}

/// Esc during calibration only; registered and unregistered by `set_escape`.
const ESCAPE_ID: i32 = 100;

pub(super) struct Hotkeys {
    hwnd: HWND,
    bindings: HotkeyBindings,
    escape_registered: bool,
}

impl Hotkeys {
    /// Registers every chord. A chord already owned by another app is
    /// reported (returned list) and skipped; the tray menu still offers the action.
    pub fn register(hwnd: HWND, bindings: HotkeyBindings) -> (Self, Vec<(UserAction, Chord)>) {
        todo!()
    }

    pub fn set_escape(&mut self, on: bool) {
        // TODO: if on != escape_registered { RegisterHotKey(hwnd, ESCAPE_ID, MOD_NOREPEAT, VK_ESCAPE) / UnregisterHotKey }
        todo!()
    }

    /// WM_HOTKEY wparam -> action.
    pub fn action_for(&self, id: i32) -> Option<UserAction> {
        if id == ESCAPE_ID {
            return Some(UserAction::CancelCalibration);
        }
        self.bindings.chords.get(usize::try_from(id).ok()?).map(|(a, _)| *a)
    }
}
