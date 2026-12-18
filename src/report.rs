//! `gazedot report`: a plain-text day summary from the database.
//!
//!   2026-12-18                     attending 5h12m · present 0h41m · off-screen 1h03m · away 2h20m · paused 0h15m
//!   code.exe          2h48m  (214 spans)
//!   firefox.exe       1h31m  (388 spans)
//!   ...
//!   top windows:
//!   firefox.exe  "Pull request #42 - GitHub"    0h22m

use crate::store::Store;

/// `day` is `YYYY-MM-DD` in local time; `None` = today.
pub fn print(store: &Store, day: Option<&str>, top: usize) -> anyhow::Result<()> {
    // TODO: local midnight bounds -> WallMs (via the OS time zone; no chrono needed:
    //   GetTimeZoneInformation / SystemTimeToTzSpecificLocalTime), store.day_summary, format.
    todo!()
}
