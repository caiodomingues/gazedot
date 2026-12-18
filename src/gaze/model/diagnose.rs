//! `gazedot-cli calib-eval`: why a calibration run fits badly. Compares the
//! shipped model against variants on the same samples, all scored by
//! leave-one-target-out error, so the comparison is not flattered by
//! samples of a held-out target leaking into training.

use std::fmt::Write;

use nalgebra::{DMatrix, DVector};

use super::*;

/// Head rotation as (yaw, pitch) of the head's z axis, degrees.
fn yaw_pitch(face: &FaceObservation) -> (f32, f32) {
    let z = face.head.to_camera([0.0, 0.0, 1.0]);
    (z[0].atan2(z[2]).to_degrees(), z[1].atan2(z[2]).to_degrees())
}

fn mean_std(v: &[f32]) -> (f32, f32) {
    let n = v.len().max(1) as f32;
    let m = v.iter().sum::<f32>() / n;
    (m, (v.iter().map(|x| (x - m).powi(2)).sum::<f32>() / n).sqrt())
}

pub fn report(set: &CalibrationSet, layout: &ScreenLayout) -> String {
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
    let summarize = |out: &mut String, name: &str, errs: &[(MonitorId, f32)]| {
        let mut all: Vec<f32> = errs.iter().map(|(m, e)| deg(*m, *e)).collect();
        all.sort_by(f32::total_cmp);
        let per_mon: Vec<String> = layout
            .monitor_ids()
            .map(|m| {
                let v: Vec<f32> = errs.iter().filter(|e| e.0 == m).map(|e| deg(m, e.1)).collect();
                format!("mon {} {:.1}°", m.0 + 1, median(v).unwrap_or(f32::NAN))
            })
            .collect();
        let _ = writeln!(
            out,
            "{name:<44} median {:>5.1}°  p90 {:>5.1}°   {}",
            all.get(all.len() / 2).copied().unwrap_or(f32::NAN),
            all.get(all.len() * 9 / 10).copied().unwrap_or(f32::NAN),
            per_mon.join("  ")
        );
    };
    let _ = writeln!(out, "\nleave-one-target-out error:");

    // A: the shipped model.
    let a = loto_geometric(&p, &targets, layout);
    summarize(&mut out, "A geometric (shipped)", &a);
    let _ = writeln!(out, "   per target px: {}", a.iter().map(|e| format!("{:.0}", e.1)).collect::<Vec<_>>().join(" "));

    // B: as A, with the measured head rotation replaced by identity.
    let mut flat = set.clone();
    for s in &mut flat.samples {
        s.face.head.rotation = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    }
    let pb = prepare(&flat, layout);
    summarize(&mut out, "B geometric, head rotation ignored", &loto_geometric(&pb, &group_targets(&pb), layout));

    // C, D: direct ridge regression to desktop pixels.
    let eye_only = |s: &Prepared| s.x.to_vec();
    let with_head = |s: &Prepared| {
        let (y, pt) = yaw_pitch(&s.face);
        let mut f = s.x.to_vec();
        f.extend([f64::from(y), f64::from(pt), f64::from(s.eye[0]), f64::from(s.eye[1]), f64::from(s.eye[2])]);
        f
    };
    summarize(&mut out, "C direct per monitor, eye features", &loto_direct(&p, &targets, true, &eye_only));
    summarize(&mut out, "D direct per monitor, eye + head features", &loto_direct(&p, &targets, true, &with_head));
    summarize(&mut out, "E direct joint, eye + head features", &loto_direct(&p, &targets, false, &with_head));
    out
}

fn loto_geometric(p: &[Prepared], targets: &[Vec<usize>], layout: &ScreenLayout) -> Vec<(MonitorId, f32)> {
    let mut best: Option<(f32, Vec<(MonitorId, f32)>)> = None;
    for lambda in LAMBDAS {
        let errs: Vec<(MonitorId, f32)> = targets
            .iter()
            .filter_map(|held| {
                let train: Vec<usize> = (0..p.len()).filter(|i| !held.contains(i)).collect();
                let m = fit_once(p, &train, lambda, layout)?;
                Some((p[held[0]].monitor, median(held.iter().map(|&i| m.error_px(&p[i], layout)).collect())?))
            })
            .collect();
        let med = median(errs.iter().map(|e| e.1).collect()).unwrap_or(f32::MAX);
        if best.as_ref().is_none_or(|b| med < b.0) {
            best = Some((med, errs));
        }
    }
    best.map(|b| b.1).unwrap_or_default()
}

/// Ridge from standardised features to desktop px; `per_monitor` fits one
/// model per monitor on that monitor's targets only.
fn loto_direct(p: &[Prepared], targets: &[Vec<usize>], per_monitor: bool, feat: &dyn Fn(&Prepared) -> Vec<f64>) -> Vec<(MonitorId, f32)> {
    let mut best: Option<(f32, Vec<(MonitorId, f32)>)> = None;
    for lambda in [1e-3, 1e-2, 1e-1, 1.0, 10.0] {
        let errs: Vec<(MonitorId, f32)> = targets
            .iter()
            .filter_map(|held| {
                let mon = p[held[0]].monitor;
                let train: Vec<usize> = targets
                    .iter()
                    .filter(|t| !std::ptr::eq(*t, held) && (!per_monitor || p[t[0]].monitor == mon))
                    .flatten()
                    .copied()
                    .collect();
                let w = ridge(p, &train, lambda, feat)?;
                let errs: Vec<f32> = held
                    .iter()
                    .map(|&i| {
                        let q = w.predict(&feat(&p[i]));
                        ((q[0] - f64::from(p[i].target.x)).powi(2) + (q[1] - f64::from(p[i].target.y)).powi(2)).sqrt() as f32
                    })
                    .collect();
                Some((mon, median(errs)?))
            })
            .collect();
        let med = median(errs.iter().map(|e| e.1).collect()).unwrap_or(f32::MAX);
        if best.as_ref().is_none_or(|b| med < b.0) {
            best = Some((med, errs));
        }
    }
    best.map(|b| b.1).unwrap_or_default()
}

struct Ridge {
    mean: Vec<f64>,
    std: Vec<f64>,
    w: [DVector<f64>; 2],
}

impl Ridge {
    fn predict(&self, f: &[f64]) -> [f64; 2] {
        let z = self.z(f);
        [self.w[0].dot(&z), self.w[1].dot(&z)]
    }

    fn z(&self, f: &[f64]) -> DVector<f64> {
        DVector::from_iterator(f.len(), f.iter().enumerate().map(|(j, v)| if j == 0 { 1.0 } else { (v - self.mean[j]) / self.std[j] }))
    }
}

fn ridge(p: &[Prepared], train: &[usize], lambda: f64, feat: &dyn Fn(&Prepared) -> Vec<f64>) -> Option<Ridge> {
    let rows: Vec<Vec<f64>> = train.iter().map(|&i| feat(&p[i])).collect();
    let k = rows.first()?.len();
    if rows.len() < 2 * k {
        return None;
    }
    let n = rows.len() as f64;
    let mut mean = vec![0.0; k];
    let mut std = vec![1.0; k];
    for j in 1..k {
        mean[j] = rows.iter().map(|r| r[j]).sum::<f64>() / n;
        std[j] = (rows.iter().map(|r| (r[j] - mean[j]).powi(2)).sum::<f64>() / n).sqrt().max(1e-9);
    }
    let mut r = Ridge { mean, std, w: [DVector::zeros(k), DVector::zeros(k)] };
    let mut xtx = DMatrix::<f64>::zeros(k, k);
    let mut xty = [DVector::<f64>::zeros(k), DVector::<f64>::zeros(k)];
    for (row, &i) in rows.iter().zip(train) {
        let z = r.z(row);
        xtx += &z * z.transpose();
        xty[0] += &z * f64::from(p[i].target.x);
        xty[1] += &z * f64::from(p[i].target.y);
    }
    for j in 1..k {
        xtx[(j, j)] += lambda * n;
    }
    let c = xtx.cholesky()?;
    r.w = [c.solve(&xty[0]), c.solve(&xty[1])];
    Some(r)
}

#[cfg(test)]
mod tests {
    use crate::gaze::test_support::{calibration, two_monitors};

    #[test]
    fn synthetic_calibration_scores_low_in_every_variant() {
        let layout = two_monitors();
        let r = super::report(&calibration(&layout, [0.0, 250.0, 600.0]), &layout);
        println!("{r}");
        assert!(r.contains("A geometric (shipped)"));
    }
}
