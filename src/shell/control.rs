//! The hidden control window and the message pump.
//!
//! The control window is a hidden *top-level* window (not message-only):
//! message-only windows do not receive broadcasts such as WM_DISPLAYCHANGE
//! and WM_POWERBROADCAST. It receives: WM_HOTKEY, UI wake-ups,
//! WM_WTSSESSION_CHANGE, WM_POWERBROADCAST (suspend/resume and
//! GUID_CONSOLE_DISPLAY_STATE), WM_DISPLAYCHANGE, WM_APP_FRAME,
//! WM_QUERYENDSESSION / WM_ENDSESSION.
//!
//! Window procedures only translate messages into `INBOX`; the loop drains it.
//! The two exceptions that must act before returning (`WM_ENDSESSION`,
//! `PBT_APMSUSPEND`) go through `URGENT`, a hook the loop installs, and take
//! `App` with `try_borrow_mut`: a sent message can arrive while `App` is
//! borrowed (during any cross-process call inside `feed`). If the borrow is
//! unavailable, the message is queued and the last checkpoint stands.

use std::cell::RefCell;
use std::collections::VecDeque;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WAIT_FAILED, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::POWERBROADCAST_SETTING;
use windows::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use super::ShellMsg;
use crate::policy::PauseReason;

pub(super) const WM_APP_FRAME: u32 = WM_APP + 1; // lparam = Box<camera::Delivery> raw pointer
/// A `UiCommand` is waiting in the engine's channel.
pub(super) const WM_APP_UI: u32 = WM_APP + 2;
/// Posted by a second instance: show the dashboard of the running one.
pub const WM_APP_SHOW: u32 = WM_APP + 3;
pub const CONTROL_CLASS: windows::core::PCWSTR = w!("gazedot.control");

const WTS_SESSION_LOCK: usize = 0x7;
const WTS_SESSION_UNLOCK: usize = 0x8;

/// A message that must be handled before the window procedure returns.
pub(super) enum Urgent {
    Suspend,
    EndSession,
}

type UrgentHandler = Box<dyn FnMut(&Urgent) -> bool>;

thread_local! {
    static INBOX: RefCell<VecDeque<ShellMsg>> = const { RefCell::new(VecDeque::new()) };
    /// Returns false when it could not handle the message now (then it is queued).
    static URGENT: RefCell<Option<UrgentHandler>> = const { RefCell::new(None) };
}

pub(super) struct ControlWindow {
    hwnd: HWND,
}

impl ControlWindow {
    pub fn create() -> anyhow::Result<Self> {
        // SAFETY: class registration and window creation on this thread; the
        // window is destroyed in Drop on the same thread.
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: instance.into(),
                lpszClassName: w!("gazedot.control"),
                ..Default::default()
            };
            RegisterClassExW(&class);
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("gazedot.control"),
                w!("gazedot"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            Ok(ControlWindow { hwnd })
        }
    }

    /// Session lock/unlock and console display on/off arrive as window messages only after this.
    pub fn register_notifications(&self) {
        use windows::Win32::System::Power::RegisterPowerSettingNotification;
        use windows::Win32::System::RemoteDesktop::{NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification};
        use windows::Win32::UI::WindowsAndMessaging::DEVICE_NOTIFY_WINDOW_HANDLE;
        // SAFETY: registrations live as long as the window; Windows drops them when it is destroyed.
        unsafe {
            let _ = WTSRegisterSessionNotification(self.hwnd, NOTIFY_FOR_THIS_SESSION);
            let _ = RegisterPowerSettingNotification(windows::Win32::Foundation::HANDLE(self.hwnd.0), &GUID_CONSOLE_DISPLAY_STATE, DEVICE_NOTIFY_WINDOW_HANDLE);
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }
}

impl Drop for ControlWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// For code running inside `App` that must defer work to the next loop turn.
pub(super) fn enqueue(msg: ShellMsg) {
    INBOX.with(|q| q.borrow_mut().push_back(msg));
}

pub(super) fn next_message() -> Option<ShellMsg> {
    INBOX.with(|q| q.borrow_mut().pop_front())
}

pub(super) fn set_urgent_handler(f: impl FnMut(&Urgent) -> bool + 'static) {
    URGENT.with(|u| *u.borrow_mut() = Some(Box::new(f)));
}

/// Sleeps in the kernel until a message arrives or `timeout_ms` passes, then
/// dispatches everything pending (window procs push into the inbox).
/// Returns false once WM_QUIT is seen.
pub(super) fn pump(timeout_ms: u32) -> bool {
    // SAFETY: standard message loop on the thread that owns the windows.
    unsafe {
        if MsgWaitForMultipleObjectsEx(None, timeout_ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE) == WAIT_FAILED {
            tracing::warn!("MsgWaitForMultipleObjectsEx failed");
        }
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                return false;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    true
}

fn urgent(u: Urgent) -> bool {
    URGENT.with(|h| match h.try_borrow_mut() {
        Ok(mut h) => h.as_mut().is_some_and(|f| f(&u)),
        Err(_) => false,
    })
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_APP_FRAME => {
            // SAFETY: posted by camera::ReaderCallback with a leaked Box<Delivery>.
            let d = unsafe { Box::from_raw(lparam.0 as *mut super::camera::Delivery) };
            enqueue(ShellMsg::Frame(*d));
        }
        WM_HOTKEY => enqueue(ShellMsg::Hotkey(wparam.0 as i32)),
        WM_APP_UI => enqueue(ShellMsg::Ui),
        WM_APP_SHOW => enqueue(ShellMsg::ShowDashboard),
        WM_WTSSESSION_CHANGE => match wparam.0 {
            WTS_SESSION_LOCK => enqueue(ShellMsg::Pause(PauseReason::SessionLocked, true)),
            WTS_SESSION_UNLOCK => enqueue(ShellMsg::Pause(PauseReason::SessionLocked, false)),
            _ => {}
        },
        WM_POWERBROADCAST => {
            match wparam.0 as u32 {
                PBT_APMSUSPEND => {
                    if !urgent(Urgent::Suspend) {
                        enqueue(ShellMsg::Pause(PauseReason::Suspended, true));
                    }
                }
                PBT_APMRESUMEAUTOMATIC => enqueue(ShellMsg::Pause(PauseReason::Suspended, false)),
                PBT_POWERSETTINGCHANGE => {
                    // SAFETY: lparam points at a POWERBROADCAST_SETTING for this message.
                    let s = unsafe { &*(lparam.0 as *const POWERBROADCAST_SETTING) };
                    if s.PowerSetting == GUID_CONSOLE_DISPLAY_STATE && s.DataLength >= 4 {
                        let state = s.Data[0];
                        enqueue(ShellMsg::Pause(PauseReason::DisplayOff, state == 0));
                    }
                }
                _ => {}
            }
            return LRESULT(1);
        }
        WM_DISPLAYCHANGE => {
            let queued = INBOX.with(|q| q.borrow().iter().any(|m| matches!(m, ShellMsg::DisplaysChanged)));
            if !queued {
                enqueue(ShellMsg::DisplaysChanged);
            }
        }
        WM_QUERYENDSESSION => return LRESULT(1),
        WM_ENDSESSION => {
            if wparam.0 != 0 && !urgent(Urgent::EndSession) {
                enqueue(ShellMsg::User(crate::policy::UserAction::Quit));
            }
            return LRESULT(0);
        }
        _ => {}
    }
    // SAFETY: default handling for everything not consumed above.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}
