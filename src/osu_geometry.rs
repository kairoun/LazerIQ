use std::f64::consts::PI;

use crate::pp_mods::round1;

pub trait StackableObject {
    fn t(&self) -> f64;
    fn end_t(&self) -> f64;
    fn x(&self) -> f64;
    fn y(&self) -> f64;
    fn end_x(&self) -> f64;
    fn end_y(&self) -> f64;
    fn is_slider(&self) -> bool;
    fn is_spinner(&self) -> bool;
    fn apply_stack_shift(&mut self, dx: f64, dy: f64);
}

fn de_casteljau(pts: &[(f64, f64)], t: f64) -> (f64, f64) {
    let mut cur = pts.to_vec();
    while cur.len() > 1 {
        let mut next = Vec::with_capacity(cur.len() - 1);
        for i in 0..cur.len() - 1 {
            let x = cur[i].0 + (cur[i + 1].0 - cur[i].0) * t;
            let y = cur[i].1 + (cur[i + 1].1 - cur[i].1) * t;
            next.push((x, y));
        }
        cur = next;
    }
    cur[0]
}

fn sample_bezier(ctrl: &[(f64, f64)]) -> Vec<(f64, f64)> {
    if ctrl.len() <= 2 {
        return ctrl.to_vec();
    }
    let mut segments: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut cur: Vec<(f64, f64)> = vec![ctrl[0]];
    for &pt in &ctrl[1..] {
        let last = *cur.last().unwrap();
        if (pt.0 - last.0).abs() < 1e-4 && (pt.1 - last.1).abs() < 1e-4 {
            if cur.len() >= 2 {
                segments.push(cur);
            }
            cur = vec![pt];
        } else {
            cur.push(pt);
        }
    }
    if cur.len() >= 2 {
        segments.push(cur);
    }
    if segments.is_empty() {
        return vec![ctrl[0], *ctrl.last().unwrap()];
    }

    let mut out: Vec<(f64, f64)> = Vec::new();
    for seg in segments {
        if seg.len() == 2 {
            if out.is_empty() {
                out.push(seg[0]);
            }
            out.push(seg[1]);
            continue;
        }
        let approx_len: f64 = seg
            .windows(2)
            .map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1))
            .sum();
        let steps = ((approx_len / 10.0) as usize).clamp(8, 48);
        for k in 0..=steps {
            if k == 0 && !out.is_empty() {
                continue;
            }
            out.push(de_casteljau(&seg, (k as f64) / (steps as f64)));
        }
    }
    out
}

fn sample_perfect(ctrl: &[(f64, f64)]) -> Vec<(f64, f64)> {
    if ctrl.len() != 3 {
        return sample_bezier(ctrl);
    }
    let (x1, y1) = ctrl[0];
    let (x2, y2) = ctrl[1];
    let (x3, y3) = ctrl[2];

    let d = 2.0 * (x1 * (y2 - y3) + x2 * (y3 - y1) + x3 * (y1 - y2));
    if d.abs() < 1e-3 {
        return sample_bezier(ctrl);
    }

    let sq1 = x1 * x1 + y1 * y1;
    let sq2 = x2 * x2 + y2 * y2;
    let sq3 = x3 * x3 + y3 * y3;
    let cx = (sq1 * (y2 - y3) + sq2 * (y3 - y1) + sq3 * (y1 - y2)) / d;
    let cy = (sq1 * (x3 - x2) + sq2 * (x1 - x3) + sq3 * (x2 - x1)) / d;
    let r = (x1 - cx).hypot(y1 - cy);
    if !(1.0..=20000.0).contains(&r) {
        return sample_bezier(ctrl);
    }

    let a1 = (y1 - cy).atan2(x1 - cx);
    let a2 = (y2 - cy).atan2(x2 - cx);
    let a3 = (y3 - cy).atan2(x3 - cx);

    let tau = 2.0 * PI;
    let norm_pos = |mut ang: f64| -> f64 {
        while ang < 0.0 {
            ang += tau;
        }
        while ang >= tau {
            ang -= tau;
        }
        ang
    };

    let ccw_12 = norm_pos(a2 - a1);
    let ccw_13 = norm_pos(a3 - a1);
    let sweep = if ccw_12 < ccw_13 {
        ccw_13
    } else {
        -(tau - ccw_13)
    };

    let arc_len = sweep.abs() * r;
    let steps = ((arc_len / 9.0) as usize).clamp(10, 56);
    (0..=steps)
        .map(|k| {
            let ang = a1 + sweep * ((k as f64) / (steps as f64));
            (cx + r * ang.cos(), cy + r * ang.sin())
        })
        .collect()
}

fn sample_catmull(ctrl: &[(f64, f64)]) -> Vec<(f64, f64)> {
    if ctrl.len() <= 2 {
        return ctrl.to_vec();
    }
    let mut out: Vec<(f64, f64)> = Vec::new();
    let n = ctrl.len();
    for i in 0..n - 1 {
        let p0 = ctrl[i.saturating_sub(1)];
        let p1 = ctrl[i];
        let p2 = ctrl[i + 1];
        let p3 = ctrl[(i + 2).min(n - 1)];
        let steps = 10usize;
        for k in 0..=steps {
            if k == 0 && !out.is_empty() {
                continue;
            }
            let t = (k as f64) / (steps as f64);
            let t2 = t * t;
            let t3 = t2 * t;
            let x = 0.5
                * ((2.0 * p1.0)
                    + (-p0.0 + p2.0) * t
                    + (2.0 * p0.0 - 5.0 * p1.0 + 4.0 * p2.0 - p3.0) * t2
                    + (-p0.0 + 3.0 * p1.0 - 3.0 * p2.0 + p3.0) * t3);
            let y = 0.5
                * ((2.0 * p1.1)
                    + (-p0.1 + p2.1) * t
                    + (2.0 * p0.1 - 5.0 * p1.1 + 4.0 * p2.1 - p3.1) * t2
                    + (-p0.1 + 3.0 * p1.1 - 3.0 * p2.1 + p3.1) * t3);
            out.push((x, y));
        }
    }
    out
}

fn truncate_polyline(pts: &[(f64, f64)], target_len: f64) -> Vec<[f64; 2]> {
    if pts.is_empty() {
        return Vec::new();
    }
    if pts.len() == 1 || target_len <= 0.0 {
        return vec![[round1(pts[0].0), round1(pts[0].1)]];
    }

    let mut out: Vec<[f64; 2]> = vec![[round1(pts[0].0), round1(pts[0].1)]];
    let mut acc = 0.0;
    for i in 1..pts.len() {
        let (x0, y0) = pts[i - 1];
        let (x1, y1) = pts[i];
        let seg = (x1 - x0).hypot(y1 - y0);
        if seg < 1e-5 {
            continue;
        }
        if acc + seg >= target_len {
            let rem = target_len - acc;
            let frac = (rem / seg).clamp(0.0, 1.0);
            let ex = x0 + (x1 - x0) * frac;
            let ey = y0 + (y1 - y0) * frac;
            out.push([round1(ex), round1(ey)]);
            return out;
        }
        acc += seg;
        out.push([round1(x1), round1(y1)]);
    }
    out
}

pub fn compute_slider_curve(
    curve_type: &str,
    ctrl: &[(f64, f64)],
    pixel_length: f64,
) -> Vec<[f64; 2]> {
    let raw = match curve_type {
        "L" => ctrl.to_vec(),
        "P" => sample_perfect(ctrl),
        "C" => sample_catmull(ctrl),
        _ => sample_bezier(ctrl),
    };
    truncate_polyline(&raw, pixel_length)
}

/// Apply exact osu!lazer `OsuBeatmapProcessor` stacking in-place (including slider-end negative stacking).
pub fn apply_osu_stacking<T: StackableObject>(
    objs: &mut [T],
    cs: f64,
    ar: f64,
    stack_leniency: f64,
    is_hr: bool,
) {
    let n = objs.len();
    if stack_leniency <= 0.0 || n < 2 {
        return;
    }

    let preempt = if ar < 5.0 {
        1200.0 + 600.0 * (5.0 - ar) / 5.0
    } else {
        1200.0 - 750.0 * (ar - 5.0) / 5.0
    };
    let stack_thr = preempt * stack_leniency;
    let scale = (1.0 - 0.7 * (cs - 5.0) / 5.0) / 2.0;
    let stack_off_x = scale * -6.4;
    let stack_off_y = scale * if is_hr { 6.4 } else { -6.4 };
    let stack_dist = 3.0;

    let mut heights = vec![0i32; n];

    for i in (1..n).rev() {
        if heights[i] != 0 || objs[i].is_spinner() {
            continue;
        }
        let mut cur = i;
        if !objs[cur].is_slider() {
            for j in (0..i).rev() {
                if objs[j].is_spinner() {
                    continue;
                }
                if objs[cur].t() - objs[j].end_t() > stack_thr {
                    break;
                }
                if objs[j].is_slider()
                    && (objs[j].end_x() - objs[cur].x()).hypot(objs[j].end_y() - objs[cur].y())
                        < stack_dist
                {
                    let offset = heights[cur] - heights[j] + 1;
                    let end_x = objs[j].end_x();
                    let end_y = objs[j].end_y();
                    for k in (j + 1)..=i {
                        if (end_x - objs[k].x()).hypot(end_y - objs[k].y()) < stack_dist {
                            heights[k] -= offset;
                        }
                    }
                    break;
                }
                if (objs[j].x() - objs[cur].x()).hypot(objs[j].y() - objs[cur].y()) < stack_dist {
                    heights[j] = heights[cur] + 1;
                    cur = j;
                }
            }
        } else {
            for j in (0..i).rev() {
                if objs[j].is_spinner() {
                    continue;
                }
                if objs[cur].t() - objs[j].t() > stack_thr {
                    break;
                }
                if (objs[j].end_x() - objs[cur].x()).hypot(objs[j].end_y() - objs[cur].y())
                    < stack_dist
                {
                    heights[j] = heights[cur] + 1;
                    cur = j;
                }
            }
        }
    }

    for (i, &h) in heights.iter().enumerate() {
        if h != 0 {
            let hf = f64::from(h);
            let dx = hf * stack_off_x;
            let dy = hf * stack_off_y;
            objs[i].apply_stack_shift(dx, dy);
        }
    }
}
