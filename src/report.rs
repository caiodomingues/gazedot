use crate::policy::WallMs;
use crate::store::Store;

/// `day` is `YYYY-MM-DD` in local time; `None` = today.
pub fn print(store: &Store, day: Option<&str>, top: usize) -> anyhow::Result<()> {
    let (start, end, label) = local_day(day)?;
    let s = store.day_summary(start, end, top)?;
    let totals: Vec<String> = s.by_activity.iter().map(|(k, ms)| format!("{} {}", k.as_str().replace('_', "-"), hm(*ms))).collect();
    println!("{label}    {}", totals.join(" · "));
    for l in &s.top_apps {
        println!("  {:<28} {:>6}  ({} spans)", l.label, hm(l.total_ms), l.spans);
    }
    if !s.top_windows.is_empty() {
        println!("  top windows:");
        for l in &s.top_windows {
            println!("  {:<60} {:>6}", l.label, hm(l.total_ms));
        }
    }
    Ok(())
}

pub fn hm(ms: i64) -> String {
    let m = ms / 60_000;
    format!("{}h{:02}m", m / 60, m % 60)
}

/// Local-midnight bounds of `day` (`YYYY-MM-DD`, default today) as UTC epoch ms.
pub fn local_day(day: Option<&str>) -> anyhow::Result<(WallMs, WallMs, String)> {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::SystemInformation::GetLocalTime;
    use windows::Win32::System::Time::{SystemTimeToFileTime, TzSpecificLocalTimeToSystemTime};

    let (y, m, d) = match day {
        Some(s) => {
            let p: Vec<&str> = s.split('-').collect();
            anyhow::ensure!(p.len() == 3, "day must be YYYY-MM-DD, got {s:?}");
            (p[0].parse::<u16>()?, p[1].parse::<u16>()?, p[2].parse::<u16>()?)
        }
        None => {
            // SAFETY: plain query.
            let t = unsafe { GetLocalTime() };
            (t.wYear, t.wMonth, t.wDay)
        }
    };
    let to_utc_ms = |y: u16, m: u16, d: u16| -> anyhow::Result<i64> {
        let local = SYSTEMTIME { wYear: y, wMonth: m, wDay: d, ..Default::default() };
        let mut utc = SYSTEMTIME::default();
        let mut ft = FILETIME::default();
        // SAFETY: out-params are valid locals.
        unsafe {
            TzSpecificLocalTimeToSystemTime(None, &local, &mut utc)?;
            SystemTimeToFileTime(&utc, &mut ft)?;
        }
        let ticks = (i64::from(ft.dwHighDateTime) << 32) | i64::from(ft.dwLowDateTime);
        Ok(ticks / 10_000 - 11_644_473_600_000)
    };
    let start = to_utc_ms(y, m, d)?;
    // Next local midnight: 22-26 h later around DST changes; find it by date arithmetic, not +24h.
    let days_in_month = match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    let (ny, nm, nd) = if d < days_in_month { (y, m, d + 1) } else if m < 12 { (y, m + 1, 1) } else { (y + 1, 1, 1) };
    let end = to_utc_ms(ny, nm, nd)?;
    Ok((WallMs(start), WallMs(end), format!("{y:04}-{m:02}-{d:02}")))
}
