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
