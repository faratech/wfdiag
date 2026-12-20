//! Geometry for native, filled `WinUI` paths. Zero-area anchor figures keep the
//! viewbox scale stable even if the first or last observation is unavailable.
use crate::render::{
    MONITOR_GRAPH_HEIGHT as HEIGHT, MONITOR_GRAPH_WIDTH as WIDTH, MonitorGraphGeometry,
};

pub const RING_SIZE: f64 = 160.;
const BASE: f64 = HEIGHT - 4.;
const SPAN: f64 = HEIGHT - 12.;
const ANCHORS: &str = "F1 M0 0 L0 0 Z M300 72 L300 72 Z";

// Coordinates are positive and at most 300. Native path data needs two
// decimals of precision. Formatting the same values as general-purpose
// floats for every series dominated the measured rendering cost.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn coordinate(s: &mut String, n: f64) {
    debug_assert!((0.0..=WIDTH).contains(&n));
    let digits = (n * 100.).round() as u16;
    let digit = |number: u16| char::from(b'0' + (number % 10) as u8);
    if digits >= 10_000 {
        s.push(digit(digits / 10_000));
    }
    if digits >= 1000 {
        s.push(digit(digits / 1000));
    }
    s.push(digit(digits / 100));
    if !digits.is_multiple_of(100) {
        s.push('.');
        s.push(digit(digits / 10));
        if !digits.is_multiple_of(10) {
            s.push(digit(digits));
        }
    }
}

fn vertex(s: &mut String, cmd: char, x: f64, y: f64) {
    s.push(' ');
    s.push(cmd);
    coordinate(s, x);
    s.push(' ');
    coordinate(s, y);
}

fn line(s: &mut String, x: f64, y: f64) {
    vertex(s, 'L', x, y);
}

fn rect(s: &mut String, x: f64, y: f64, x2: f64, y2: f64) {
    vertex(s, 'M', x, y);
    line(s, x2, y);
    line(s, x2, y2);
    line(s, x, y2);
    s.push_str(" Z");
}

fn flush(run: &mut Vec<(f64, f64)>, out: &mut MonitorGraphGeometry, stroke: f64) {
    let Some(&(x, y)) = run.first() else { return };
    if run.len() == 1 {
        // One observation is a point, not a line spanning the window.
        let r = stroke + 1.;
        vertex(&mut out.ribbon, 'M', (x - r).max(0.), y);
        line(&mut out.ribbon, x, y - r);
        line(&mut out.ribbon, (x + r).min(WIDTH), y);
        line(&mut out.ribbon, x, y + r);
        out.ribbon.push_str(" Z");
    } else {
        vertex(&mut out.area, 'M', x, BASE);
        vertex(&mut out.ribbon, 'M', x, y - stroke);
        for &(x, y) in run.iter() {
            line(&mut out.area, x, y);
            line(&mut out.ribbon, x, y - stroke);
        }
        line(&mut out.area, run[run.len() - 1].0, BASE);
        out.area.push_str(" Z");
        for &(x, y) in run.iter().rev() {
            line(&mut out.ribbon, x, y + stroke);
        }
        out.ribbon.push_str(" Z");
    }
    run.clear();
}

/// Positions are fractions of real elapsed time. An explicit missing point
/// breaks both the filled area and the trace, including at a pause boundary.
#[must_use]
pub fn trace(points: &[(f64, Option<f64>)], ceiling: f64) -> MonitorGraphGeometry {
    series(points, ceiling, 0.55)
}

/// Keep the stroke visible when the same series is drawn at tile height.
#[must_use]
pub fn sparkline(points: &[(f64, Option<f64>)], ceiling: f64) -> MonitorGraphGeometry {
    series(points, ceiling, 1.7)
}

fn series(points: &[(f64, Option<f64>)], ceiling: f64, stroke: f64) -> MonitorGraphGeometry {
    let mut out = MonitorGraphGeometry {
        area: ANCHORS.to_owned(),
        ribbon: ANCHORS.to_owned(),
    };
    if !ceiling.is_finite() || ceiling <= 0. {
        return out;
    }
    let bound = points.len().min(256);
    out.area.reserve(bound * 15);
    out.ribbon.reserve(bound * 30);
    let mut run: Vec<(f64, f64)> = Vec::with_capacity(bound);
    for &(x, value) in points {
        if let Some(n) = value.filter(|n| n.is_finite() && *n >= 0.)
            && (0.0..=1.0).contains(&x)
        {
            let point = (x * WIDTH, BASE - (n / ceiling).clamp(0., 1.) * SPAN);
            // Collapse only the middle of a truly flat run. Each break,
            // endpoint, vertical step and local extremum remains explicit.
            let last = run.len();
            if last >= 2
                && run[last - 2].1.to_bits() == point.1.to_bits()
                && run[last - 1].1.to_bits() == point.1.to_bits()
                && run[last - 2].0 <= run[last - 1].0
                && run[last - 1].0 <= point.0
            {
                run[last - 1] = point;
            } else {
                run.push(point);
            }
        } else {
            flush(&mut run, &mut out, stroke);
        }
    }
    flush(&mut run, &mut out, stroke);
    out
}

/// Vertical pin and optional horizontal pressure guide, in graph coordinates.
#[must_use]
pub fn guides(pin: Option<f64>, threshold: Option<f64>) -> String {
    let mut path = String::from(ANCHORS);
    if let Some(x) = pin.filter(|v| v.is_finite()) {
        let x = (x * WIDTH).clamp(0.5, WIDTH - 0.5);
        rect(&mut path, x - 0.38, 4., x + 0.38, 70.);
    }
    if let Some(n) = threshold.filter(|n| (0.0..=1.0).contains(n)) {
        let y = BASE - n * SPAN;
        for step in 0..50 {
            let x = f64::from(step * 6);
            rect(&mut path, x, y, x + 3., y + 0.5);
        }
    }
    path
}

fn ring_point(frac: f64, r: f64) -> (f64, f64) {
    let angle = std::f64::consts::PI * (0.72 + frac * 1.56);
    (80. + angle.cos() * r, 80. + angle.sin() * r)
}

/// Small flags along the top of the plot, with a dotted line into the
/// filled area. Their positions are independent of sample availability.
#[must_use]
pub fn marks(instants: &[f64]) -> String {
    let mut path = String::from(ANCHORS);
    for &instant in instants.iter().filter(|v| (0.0..=1.).contains(*v)) {
        let x = (instant * WIDTH).clamp(0.5, WIDTH - 0.5);
        let left = (x - 2.).max(0.);
        let right = (x + 2.).min(WIDTH);
        vertex(&mut path, 'M', left, 1.);
        line(&mut path, right, 1.);
        line(&mut path, x, 5.);
        path.push_str(" Z");
        for y in (6..68).step_by(5) {
            rect(
                &mut path,
                x - 0.28,
                f64::from(y),
                x + 0.28,
                f64::from(y + 2),
            );
        }
    }
    path
}

/// A segmented used-capacity arc. Each segment is proportional, including
/// the last partial one. The opening below holds a separate free-byte label.
#[must_use]
pub fn capacity_arc(used: f64) -> String {
    let mut out = String::from("F1 M0 0 L0 0 Z M160 160 L160 160 Z");
    if !used.is_finite() {
        return out;
    }
    for i in 0..72 {
        let start = f64::from(i) / 72.;
        if used <= start {
            break;
        }
        let end = (start + 0.74 / 72.).min(used);
        let (x, y) = ring_point(start, 63.);
        vertex(&mut out, 'M', x, y);
        for (a, r) in [(start, 74.), (end, 74.), (end, 63.)] {
            let (x, y) = ring_point(a, r);
            line(&mut out, x, y);
        }
        out.push_str(" Z");
    }
    out
}

#[must_use]
pub fn capacity_tick(used: f64) -> String {
    let mut out = String::from("F1 M0 0 L0 0 Z M160 160 L160 160 Z");
    if used.is_finite() {
        for (i, (offset, r)) in [(-0.003, 59.), (-0.003, 79.), (0.003, 79.), (0.003, 59.)]
            .into_iter()
            .enumerate()
        {
            let (x, y) = ring_point(used.clamp(0., 1.) + offset, r);
            vertex(&mut out, if i == 0 { 'M' } else { 'L' }, x, y);
        }
        out.push_str(" Z");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn path_coordinates_round_trip_every_display_hundredth() {
        let mut s = String::new();
        for i in 0..=30_000 {
            s.clear();
            let v = f64::from(i) / 100.;
            coordinate(&mut s, v);
            assert_eq!(s.parse::<f64>().unwrap().to_bits(), v.to_bits());
        }
    }
    #[test]
    fn coalescing_a_plateau_preserves_boundaries_and_peaks() {
        let sparse = [
            (0., Some(0.)),
            (0.4, Some(0.)),
            (0.5, Some(100.)),
            (0.6, Some(0.)),
            (1., Some(0.)),
        ];
        let dense = (0..=10)
            .map(|t| (f64::from(t) / 10., Some(if t == 5 { 100. } else { 0. })))
            .collect::<Vec<_>>();
        assert_eq!(trace(&dense, 100.).ribbon, trace(&sparse, 100.).ribbon);
        assert!(trace(&dense, 100.).area.contains(" L150 8 "));
    }
    #[test]
    fn a_small_plot_keeps_the_same_extent_and_gaps() {
        let data = [
            (0., Some(0.)),
            (0.3, Some(0.4)),
            (0.5, None),
            (0.6, Some(0.)),
        ];
        let small = sparkline(&data, 0.5);
        let large = trace(&data, 0.5);
        assert_eq!(small.area, large.area);
        assert_ne!(small.ribbon, large.ribbon);
        assert_eq!(small.ribbon.matches(" M").count(), 4);
        assert_eq!(guides(None, Some(1.5)), ANCHORS);
        assert_eq!(marks(&[f64::NAN, -0.1, 1.2]), ANCHORS);
        assert_ne!(marks(&[0., 0.5, 1.]), ANCHORS);
    }
    #[test]
    fn gaps_and_singletons_never_become_zero_or_a_full_width_trace() {
        let out = trace(
            &[
                (0., Some(90.)),
                (0.2, Some(80.)),
                (0.3, None),
                (0.8, Some(92.)),
                (1., Some(94.)),
            ],
            100.,
        );
        assert_eq!(out.area.matches(" M").count(), 4);
        assert_eq!(out.ribbon.matches(" M").count(), 4);
        assert_eq!(trace(&[(1., Some(0.))], 100.).area, ANCHORS);
        assert_ne!(trace(&[(1., Some(0.))], 100.).ribbon, ANCHORS);
        assert_eq!(trace(&[(1., None)], 100.).ribbon, ANCHORS);
    }
    #[test]
    fn invalid_or_extreme_values_cannot_emit_bad_geometry() {
        for n in [f64::NAN, f64::INFINITY, -2., 0., 0.9, 1., 145.] {
            for path in [
                capacity_arc(n),
                capacity_tick(n),
                guides(Some(n), Some(n)),
                trace(&[(0., Some(n))], 1.).ribbon,
            ] {
                assert!(path.starts_with("F1 M") && !path.contains("NaN") && !path.contains("inf"));
            }
        }
        assert_eq!(capacity_arc(1.).matches(" M").count(), 74);
        assert_eq!(capacity_arc(0.).matches(" M").count(), 2);
    }
}
