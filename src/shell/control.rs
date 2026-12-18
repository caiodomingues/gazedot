//! The hidden control window and the message loop.
//!
//! The control window is a hidden *top-level* window (not message-only):
//! message-only windows do not receive broadcasts such as WM_DISPLAYCHANGE
//! and WM_POWERBROADCAST. It receives: WM_HOTKEY, tray callbacks,
//! WM_WTSSESSION_CHANGE, WM_POWERBROADCAST (suspend/resume and
//! GUID_CONSOLE_DISPLAY_STATE), WM_DISPLAYCHANGE, WM_APP_FRAME,
//! WM_QUERYENDSESSION / WM_ENDSESSION.
//!
//! The overlay window is separate and its window proc is `DefWindowProcW`
//! only, so `SetWindowPos`/`UpdateLayeredWindow` on it can never re-enter `App`.

use std::cell::RefCell;
use std::collections::VecDeque;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};

use super::{App, ShellMsg};

pub(super) const WM_APP_FRAME: u32 = 0x8000 + 1; // WM_APP + 1; lparam = Box<camera::Delivery> raw pointer
pub(super) const WM_APP_TRAY: u32 = 0x8000 + 2;

thread_local! {
    /// Filled by window procs, drained by `run_loop`. Window procs only push.
    static INBOX: RefCell<VecDeque<ShellMsg>> = RefCell::new(VecDeque::new());
    /// The loop's state. The loop does not hold the borrow across
    /// `PeekMessageW`/`DispatchMessageW`/`MsgWaitForMultipleObjectsEx`, so the
    /// two synchronous exceptions in `wndproc` usually get it; they still use
    /// `try_borrow_mut`, because a sent message can also arrive mid-`feed`.
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

pub(super) struct ControlWindow {
    hwnd: HWND,
}

impl ControlWindow {
    pub fn create() -> anyhow::Result<Self> {
        // TODO: RegisterClassExW { lpfnWndProc: wndproc, .. }; CreateWindowExW(WS_EX_TOOLWINDOW, .., WS_POPUP, 0,0,0,0) never shown.
        todo!()
    }
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }
}

/// For code running inside `App` that must defer work to the next loop turn.
pub(super) fn enqueue(msg: ShellMsg) {
    INBOX.with(|q| q.borrow_mut().push_back(msg));
}

pub(super) fn install(app: App) {
    APP.with(|slot| *slot.borrow_mut() = Some(app));
}

/// Runs until `App::quit`. Sleeps in the kernel between events: with the dot
/// hidden and the user away, the thread wakes ~once per 1.5 s.
pub(super) fn run_loop() {
    // TODO:
    //   loop {
    //       let timeout = APP.with(|a| a.borrow().as_ref().unwrap().wait_timeout());   // wake_at - now, clamped
    //       MsgWaitForMultipleObjectsEx(&[], timeout_ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
    //       while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) { TranslateMessage; DispatchMessageW }   // procs push into INBOX
    //       APP.with(|a| {
    //           let mut a = a.borrow_mut(); let app = a.as_mut().unwrap();
    //           while let Some(m) = INBOX.with(|q| q.borrow_mut().pop_front()) { app.dispatch(m) }
    //           if app.wake_at.is_some_and(|w| clock.now().mono >= w) { app.feed(Event::Tick) }
    //           if app.quit { break }
    //       });
    //   }
    //   APP.with(|a| a.borrow_mut().take());   // drop App: camera stop, session end
    todo!()
}

/// Translate only. Two exceptions must act before returning, because the
/// system may proceed as soon as this returns:
/// - WM_ENDSESSION(wParam = TRUE): process may be terminated.
/// - PBT_APMSUSPEND: the machine may sleep before the loop runs again.
/// Both use `APP.try_borrow_mut()`, never `borrow_mut()`: sent messages can
/// also arrive while `App` is borrowed, during any cross-process call inside
/// `feed` (e.g. `Shell_NotifyIconW`). If the borrow is unavailable, the
/// message is queued as usual and the last checkpoint (≤ 30 s old) stands.
extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // TODO:
    //   WM_APP_FRAME      => push Frame(*Box::from_raw(lparam.0 as *mut Delivery))
    //   WM_HOTKEY         => push Hotkey(wparam as i32)
    //   WM_APP_TRAY       => right-click: tray::show_menu(hwnd) (modal: it pumps messages; App is not borrowed, fine)
    //                        menu pick => push User(action)
    //   WM_WTSSESSION_CHANGE: WTS_SESSION_LOCK/UNLOCK => push Pause(SessionLocked, on)
    //   WM_POWERBROADCAST : PBT_APMSUSPEND => APP.try_borrow_mut() -> app.feed(Event::Pause(Suspended, true)); else push
    //                       PBT_APMRESUMEAUTOMATIC => push Pause(Suspended, false)
    //                       PBT_POWERSETTINGCHANGE(GUID_CONSOLE_DISPLAY_STATE) => push Pause(DisplayOff, state == 0)
    //   WM_DISPLAYCHANGE  => push DisplaysChanged (coalesced: drop if one is already queued)
    //   WM_ENDSESSION if wparam != 0 => APP.try_borrow_mut() -> app.feed(Event::Shutdown); store.end_session
    //   _ => DefWindowProcW
    todo!()
}
