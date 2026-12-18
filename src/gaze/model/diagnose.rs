//! `gazedot-cli calib-eval`: why a calibration run fits badly, and whether a
//! model change helps. Leave-one-target-out within one run flatters nothing
//! but is noisy on 18-24 targets; scoring a fit from one run on another run
//! (`--against`) is the comparison to trust.

use std::fmt::Write;

use super::*;

/// Head rotation as (yaw, pitch) of the head's z axis, degrees.
fn yaw_pitch(face: &FaceObservation) -> (f32, f32) {
    let z = face.head.to_camera([0.0, 0.0, 1.0]);
    (z[0].atan2(z[2]).to_degrees(), z[1].atan2(z[2]).to_degrees())
}

/// Per-target (monitor, [dx, dy] px).
type TargetErrors = Vec<(MonitorId, [f32; 2])>;

fn mean_std(v: &[f32]) -> (f32, f32) {
    let n = v.len().max(1) as f32;
    let m = v.iter().sum::<f32>() / n;
    (m, (v.iter().map(|x| (x - m).powi(2)).sum::<f32>() / n).sqrt())
}

pub fn report(set: &CalibrationSet, against: Option<&CalibrationSet>, layout: &ScreenLayout) -> String {
    let mut out = String::new();
    let p = prepare(set, layout);
    let targets = group_targets(&p);
    let distance = median(p.iter().map(|s| s.eye[2]).collect()).unwrap_or(600.0);
    let _ = writeln!(out, "{} samples ({} after closed-eye filter), {} targets, eye distance median {:.0} mm", set.samples.len(), p.len(), targets.len(), distance);
    let _ = writeln!(out, "\n target          mon   n   u(mean±sd)      v(mean±sd)      yaw(±sd)      pitch(±sd)    eye x,y,z mm");
    for t in &targets {
        let s0 = &p[t[0]];
        let u: Vec<f32> = t.iter().map(|&i| p[i].x[1] as f32).collect();
        let v: Vec<f32> = t.iter().map(|&i| p[i].x[2] as f32).collect();
        let (yaw, pitch): (Vec<f32>, Vec<f32>) = t.iter().map(|&i| yaw_pitch(&p[i].face)).unzip();
        let e: Vec<[f32; 3]> = t.iter().map(|&i| p[i].eye).collect();
        let em = |k: usize| e.iter().map(|x| x[k]).sum::<f32>() / e.len() as f32;
        let ((um, us), (vm, vs), (ym, ys), (pm, ps)) = (mean_std(&u), mean_std(&v), mean_std(&yaw), mean_std(&pitch));
        let _ = writeln!(
            out,
            " ({:>4},{:>4})  {}  {:>3}   {:+.3}±{:.3}   {:+.3}±{:.3}   {:+5.1}±{:.1}   {:+5.1}±{:.1}   {:.0},{:.0},{:.0}",
            s0.target.x, s0.target.y, s0.monitor.0 + 1, t.len(), um, us, vm, vs, ym, ys, pm, ps, em(0), em(1), em(2)
        );
    }

    let deg = |m: MonitorId, px: f32| (px * layout.mm_per_px(m) / distance).atan().to_degrees();
    let summarize = |out: &mut String, name: &str, errs: &[(MonitorId, [f32; 2])]| {
        let mut all: Vec<f32> = errs.iter().map(|(m, e)| deg(*m, e[0].hypot(e[1]))).collect();
        all.sort_by(f32::total_cmp);
        let per_mon: Vec<String> = layout
            .monitor_ids()
            .map(|m| {
                let mine: Vec<&[f32; 2]> = errs.iter().filter(|e| e.0 == m).map(|e| &e.1).collect();
                format!(
                    "mon {} {:.1}° (|dx| {:.0} |dy| {:.0} px)",
                    m.0 + 1,
                    median(mine.iter().map(|e| deg(m, e[0].hypot(e[1]))).collect()).unwrap_or(f32::NAN),
                    median(mine.iter().map(|e| e[0].abs()).collect()).unwrap_or(f32::NAN),
                    median(mine.iter().map(|e| e[1].abs()).collect()).unwrap_or(f32::NAN),
                )
            })
            .collect();
        let _ = writeln!(
            out,
            "{name:<28} median {:>5.1}°  p90 {:>5.1}°   {}",
            all.get(all.len() / 2).copied().unwrap_or(f32::NAN),
            all.get(all.len() * 9 / 10).copied().unwrap_or(f32::NAN),
            per_mon.join("  ")
        );
        let _ = writeln!(out, "   per target (dx,dy) px: {}", errs.iter().map(|(_, e)| format!("({:+.0},{:+.0})", e[0], e[1])).collect::<Vec<_>>().join(" "));
    };

    let mut best: Option<(f64, f32, TargetErrors)> = None;
    for lambda in LAMBDAS {
        let errs: TargetErrors = targets
            .iter()
            .filter_map(|held| {
                let train: Vec<usize> = (0..p.len()).filter(|i| !held.contains(i)).collect();
                let m = fit_once(&p, &train, lambda, layout)?;
                Some((p[held[0]].monitor, m.signed_error(held, &p, layout)?))
            })
            .collect();
        let med = median(errs.iter().map(|e| e.1[0].hypot(e.1[1])).collect()).unwrap_or(f32::MAX);
        if best.as_ref().is_none_or(|b| med < b.1) {
            best = Some((lambda, med, errs));
        }
    }
    let Some((lambda, _, loto)) = best else {
        let _ = writeln!(out, "\ntoo few samples to fit");
        return out;
    };
    let _ = writeln!(out, "\nlambda {lambda}");
    match GazeModel::fit(set, layout) {
        Ok(m) => {
            let q = m.quality;
            let source = if q.validated { "validation targets" } else { "leave-one-target-out" };
            let radii: Vec<String> = m.radii().iter().map(|(mon, r)| format!("mon {} {r} px", mon.0 + 1)).collect();
            let dropped: Vec<String> = m.dropped_at.iter().map(|p| format!("({},{})", p.x, p.y)).collect();
            let _ = writeln!(out, "fit: median {:.1}° p90 {:.1}° on {source}, dropped [{}], radius {}", q.median_error_deg, q.p90_error_deg, dropped.join(" "), radii.join(", "));
        }
        Err(e) => {
            let _ = writeln!(out, "fit: {e}");
        }
    }
    summarize(&mut out, "leave-one-target-out", &loto);
    let all: Vec<usize> = (0..p.len()).collect();
    let Some(model) = fit_once(&p, &all, lambda, layout) else { return out };
    let in_sample: TargetErrors =
        targets.iter().filter_map(|t| Some((p[t[0]].monitor, model.signed_error(t, &p, layout)?))).collect();
    summarize(&mut out, "in-sample", &in_sample);
    if let (Some(other), Ok(shipped)) = (against, GazeModel::fit(set, layout)) {
        let q = prepare(other, layout);
        let groups = group_targets(&q);
        let raw: TargetErrors = groups.iter().filter_map(|t| Some((q[t[0]].monitor, shipped.signed_error(t, &q, layout)?))).collect();
        summarize(&mut out, "shipped fit on --against", &raw);
    }
    out
}

impl GazeModel {
    /// Median (dx, dy) of one target's samples, corrected prediction minus target, unclamped.
    fn signed_error(&self, target: &[usize], p: &[Prepared], layout: &ScreenLayout) -> Option<[f32; 2]> {
        let mon = p[*target.first()?].monitor;
        let rect = layout.rects().into_iter().find(|r| r.0 == mon)?.1;
        let (dx, dy): (Vec<f32>, Vec<f32>) = target
            .iter()
            .filter_map(|&i| {
                let q = self.affine(mon, self.plane_px(&p[i], layout)?, rect);
                Some(((q[0] - f64::from(p[i].target.x)) as f32, (q[1] - f64::from(p[i].target.y)) as f32))
            })
            .unzip();
        Some([median(dx)?, median(dy)?])
    }
}

#[cfg(test)]
mod tests {
    use crate::gaze::test_support::{calibration, two_monitors};

    #[test]
    fn synthetic_run_scores_low_held_out_and_against_itself() {
        let layout = two_monitors();
        let set = calibration(&layout, [0.0, 250.0, 600.0]);
        let r = super::report(&set, Some(&set), &layout);
        let median = |label: &str| -> f32 {
            let line = r.lines().find(|l| l.starts_with(label)).unwrap();
            line.split("median").nth(1).unwrap().trim().split('°').next().unwrap().trim().parse().unwrap()
        };
        assert!(median("leave-one-target-out") < 1.5, "{r}");
        assert!(median("shipped fit on --against") < 1.5, "{r}");
    }
}
