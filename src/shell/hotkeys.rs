//! Global hotkeys via `RegisterHotKey` on the control window.
//!
//! One table (`HotkeyBindings::chords`) defines both registration and
//! dispatch: the hotkey id is the index into it, so a binding cannot be
//! registered without also being dispatched, or vice versa.

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{HOT_KEY_MODIFIERS, RegisterHotKey, UnregisterHotKey, VK_ESCAPE};

use crate::policy::UserAction;

/// A parsed chord such as "Ctrl+Alt+G". MOD_NOREPEAT is always added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chord {
    pub modifiers: u32,
    pub vk: u16,
}

impl std::fmt::Display for Chord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (bit, name) in [(0x2, "Ctrl"), (0x1, "Alt"), (0x4, "Shift"), (0x8, "Win")] {
            if self.modifiers & bit != 0 {
                write!(f, "{name}+")?;
            }
        }
        match self.vk {
            0x70..=0x87 => write!(f, "F{}", self.vk - 0x6F),
            vk => write!(f, "{}", char::from(vk as u8)),
        }
    }
}

impl Chord {
    /// Accepts Ctrl / Alt / Shift / Win + one key (A-Z, 0-9, F1-F24). Errors name the bad token.
    pub fn parse(s: &str) -> Result<Self, String> {
        const MOD_ALT: u32 = 0x1;
        const MOD_CONTROL: u32 = 0x2;
        const MOD_SHIFT: u32 = 0x4;
        const MOD_WIN: u32 = 0x8;
        let mut modifiers = 0;
        let mut vk = None;
        for token in s.split('+').map(str::trim) {
            match token.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => modifiers |= MOD_CONTROL,
                "alt" => modifiers |= MOD_ALT,
                "shift" => modifiers |= MOD_SHIFT,
                "win" => modifiers |= MOD_WIN,
                key if vk.is_none() => vk = Some(Self::key(key).ok_or_else(|| format!("unknown key {token:?} in {s:?}"))?),
                _ => return Err(format!("more than one key in {s:?}")),
            }
        }
        let vk = vk.ok_or_else(|| format!("no key in {s:?}"))?;
        if modifiers == 0 {
            return Err(format!("{s:?} needs at least one of Ctrl, Alt, Shift, Win"));
        }
        Ok(Chord { modifiers, vk })
    }

    fn key(k: &str) -> Option<u16> {
        let b = k.as_bytes();
        match b {
            [c] if c.is_ascii_alphanumeric() => Some(u16::from(c.to_ascii_uppercase())),
            [b'f', ..] => match k[1..].parse::<u16>() {
                Ok(n @ 1..=24) => Some(0x70 + n - 1),
                _ => None,
            },
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Chord;

    #[test]
    fn parses_chords() {
        assert_eq!(Chord::parse("Ctrl+Alt+G"), Ok(Chord { modifiers: 0x3, vk: b'G' as u16 }));
        assert_eq!(Chord::parse("win + shift + f12").unwrap().vk, 0x7B);
        assert!(Chord::parse("G").is_err());
        assert!(Chord::parse("Ctrl+Alt").is_err());
        assert!(Chord::parse("Ctrl+Tab").is_err());
        assert!(Chord::parse("Ctrl+A+B").is_err());
    }
}

/// Validated from config; defaults Ctrl+Alt+G / Ctrl+Alt+C / Ctrl+Alt+P.
/// What a global hotkey does. Opening the dashboard is a UI concern, so it
/// never reaches `Core`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyAction {
    User(UserAction),
    OpenDashboard,
}

#[derive(Clone, Debug)]
pub struct HotkeyBindings {
    pub chords: [(HotkeyAction, Chord); 4],
}

const ESCAPE_ID: i32 = 100;
const MOD_NOREPEAT: u32 = 0x4000;

pub(super) struct Hotkeys {
    hwnd: HWND,
    bindings: HotkeyBindings,
    escape_registered: bool,
}

impl Hotkeys {
    /// Registers every chord; returns the ones another app already holds
    /// (those stay unbound, the rest work).
    pub fn register(hwnd: HWND, bindings: HotkeyBindings) -> (Self, Vec<(HotkeyAction, Chord)>) {
        let mut failed = Vec::new();
        for (id, (action, chord)) in bindings.chords.iter().enumerate() {
            // SAFETY: hwnd is the control window, owned by this thread.
            let ok = unsafe { RegisterHotKey(Some(hwnd), id as i32, HOT_KEY_MODIFIERS(chord.modifiers | MOD_NOREPEAT), u32::from(chord.vk)) };
            if ok.is_err() {
                failed.push((*action, *chord));
            }
        }
        (Hotkeys { hwnd, bindings, escape_registered: false }, failed)
    }

    /// Esc is global only during calibration; registering it permanently would eat the key system-wide.
    pub fn set_escape(&mut self, on: bool) {
        if on == self.escape_registered {
            return;
        }
        // SAFETY: as in `register`.
        unsafe {
            if on {
                self.escape_registered = RegisterHotKey(Some(self.hwnd), ESCAPE_ID, HOT_KEY_MODIFIERS(MOD_NOREPEAT), u32::from(VK_ESCAPE.0)).is_ok();
            } else {
                let _ = UnregisterHotKey(Some(self.hwnd), ESCAPE_ID);
                self.escape_registered = false;
            }
        }
    }

    pub fn action_for(&self, id: i32) -> Option<HotkeyAction> {
        if id == ESCAPE_ID {
            return Some(HotkeyAction::User(UserAction::CancelCalibration));
        }
        self.bindings.chords.get(usize::try_from(id).ok()?).map(|(a, _)| *a)
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        // SAFETY: ids registered on this window by `register`/`set_escape`.
        unsafe {
            for id in 0..self.bindings.chords.len() as i32 {
                let _ = UnregisterHotKey(Some(self.hwnd), id);
            }
            if self.escape_registered {
                let _ = UnregisterHotKey(Some(self.hwnd), ESCAPE_ID);
            }
        }
    }
}
