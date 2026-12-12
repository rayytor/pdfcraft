//! Real page-content vector shapes and gradients (Type 2 axial / Type 3 radial `/Shading`)
//! stored as editable `/PCMark /Added` content streams with full `/PCAdded` metadata.

use pdfcraft_cos::{Dict, Document, Object};

use super::layout::{norm, nums};
use crate::{EditError, matrix_number, n};

/// Cubic Bézier approximation constant for a quarter-circle arc: `4 * (sqrt(2) - 1) / 3`.
pub(crate) const KAPPA: f64 = 0.552_284_749_830_793_6;

/// Geometry of a page-content vector shape (in display space, points).
#[derive(Clone, Debug, PartialEq)]
pub enum ShapeKind {
    Line {
        start: [f64; 2],
        end: [f64; 2],
    },
    Rectangle {
        rect: [f64; 4],
    },
    RoundedRectangle {
        rect: [f64; 4],
        radius: f64,
    },
    Ellipse {
        rect: [f64; 4],
    },
    Polyline {
        points: Vec<[f64; 2]>,
    },
    Polygon {
        points: Vec<[f64; 2]>,
    },
    /// Cubic Bézier curve: start anchor, sequence of `(ctrl1, ctrl2, anchor)` segments, and whether closed.
    Bezier {
        start: [f64; 2],
        segments: Vec<([f64; 2], [f64; 2], [f64; 2])>,
        closed: bool,
    },
    Freehand {
        points: Vec<[f64; 2]>,
    },
}

/// One colour stop in a linear or radial gradient fill.
#[derive(Clone, Debug, PartialEq)]
pub struct GradientStop {
    /// Position along the gradient, in `0.0..=1.0`.
    pub offset: f64,
    /// DeviceRGB colour `[r, g, b]`, each component in `0.0..=1.0`.
    pub color: [f64; 3],
}

/// Fill style of a page-content vector shape.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum ShapeFill {
    #[default]
    None,
    Solid([f64; 3]),
    LinearGradient {
        start: [f64; 2],
        end: [f64; 2],
        stops: Vec<GradientStop>,
    },
    RadialGradient {
        center: [f64; 2],
        radius: f64,
        stops: Vec<GradientStop>,
    },
}

/// A real PDF page-content vector shape with stroke, solid or gradient fill, opacity, and rotation.
#[derive(Clone, Debug, PartialEq)]
pub struct PageShape {
    pub kind: ShapeKind,
    pub stroke_color: Option<[f64; 3]>,
    pub stroke_width: f64,
    pub dash: Vec<f64>,
    /// PDF line cap style (`J`): `0` = butt, `1` = round, `2` = square.
    pub line_cap: u8,
    /// PDF line join style (`j`): `0` = miter, `1` = round, `2` = bevel.
    pub line_join: u8,
    pub fill: ShapeFill,
    /// Opacity in `0.0..=1.0` applied to both fill and stroke via `/ExtGState`.
    pub opacity: f64,
    /// Counter-clockwise rotation in degrees around the unrotated bounding box centre.
    pub rotation: f64,
}

impl Default for PageShape {
    fn default() -> Self {
        Self {
            kind: ShapeKind::Rectangle { rect: [0.0, 0.0, 100.0, 100.0] },
            stroke_color: Some([0.0, 0.0, 0.0]),
            stroke_width: 1.0,
            dash: Vec::new(),
            line_cap: 0,
            line_join: 0,
            fill: ShapeFill::None,
            opacity: 1.0,
            rotation: 0.0,
        }
    }
}

impl PageShape {
    /// Tight axis-aligned bounding box of the unrotated shape geometry (without stroke padding).
    pub fn unrotated_bounds(&self) -> [f64; 4] {
        match &self.kind {
            ShapeKind::Line { start, end } => [start[0].min(end[0]), start[1].min(end[1]), start[0].max(end[0]), start[1].max(end[1])],
            ShapeKind::Rectangle { rect } | ShapeKind::RoundedRectangle { rect, .. } | ShapeKind::Ellipse { rect } => norm(*rect),
            ShapeKind::Polyline { points } | ShapeKind::Polygon { points } | ShapeKind::Freehand { points } => points_bounds(points),
            ShapeKind::Bezier { start, segments, .. } => {
                let mut pts = vec![*start];
                let mut from = *start;
                for (c1, c2, end) in segments {
                    pts.extend(cubic_reach(from, *c1, *c2, *end));
                    from = *end;
                }
                points_bounds(&pts)
            }
        }
    }

    /// How far the box reaches past the geometry for the stroke.
    fn stroke_pad(&self) -> f64 {
        if self.stroke_color.is_some() { (self.stroke_width.abs() / 2.0).max(0.5) } else { 0.0 }
    }

    /// Axis-aligned bounding box in display space, accounting for rotation and stroke half-width,
    /// with a minimum 1 pt span in each axis so flat lines still have a selectable box.
    pub fn bounds(&self) -> [f64; 4] {
        let base = self.unrotated_bounds();
        let pad = self.stroke_pad();
        let padded = [base[0] - pad, base[1] - pad, base[2] + pad, base[3] + pad];
        let mut r = if self.rotation.abs() > 1e-6 {
            let (cx, cy) = ((base[0] + base[2]) / 2.0, (base[1] + base[3]) / 2.0);
            let (s, c) = self.rotation.to_radians().sin_cos();
            let corners = [(padded[0], padded[1]), (padded[2], padded[1]), (padded[2], padded[3]), (padded[0], padded[3])];
            let mut min_x = f64::INFINITY;
            let mut min_y = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            let mut max_y = f64::NEG_INFINITY;
            for (x, y) in corners {
                let dx = x - cx;
                let dy = y - cy;
                let rx = cx + dx * c - dy * s;
                let ry = cy + dx * s + dy * c;
                min_x = min_x.min(rx);
                min_y = min_y.min(ry);
                max_x = max_x.max(rx);
                max_y = max_y.max(ry);
            }
            [min_x, min_y, max_x, max_y]
        } else {
            padded
        };
        if (r[2] - r[0]) < 1.0 {
            let mid = (r[0] + r[2]) / 2.0;
            r[0] = mid - 0.5;
            r[2] = mid + 0.5;
        }
        if (r[3] - r[1]) < 1.0 {
            let mid = (r[1] + r[3]) / 2.0;
            r[1] = mid - 0.5;
            r[3] = mid + 0.5;
        }
        r
    }

    /// Translate the shape and any gradient coordinates by `(dx, dy)`.
    pub fn translated(&self, dx: f64, dy: f64) -> Self {
        let shift_pt = |p: [f64; 2]| [p[0] + dx, p[1] + dy];
        let shift_rect = |r: [f64; 4]| [r[0] + dx, r[1] + dy, r[2] + dx, r[3] + dy];
        let kind = match &self.kind {
            ShapeKind::Line { start, end } => ShapeKind::Line { start: shift_pt(*start), end: shift_pt(*end) },
            ShapeKind::Rectangle { rect } => ShapeKind::Rectangle { rect: shift_rect(*rect) },
            ShapeKind::RoundedRectangle { rect, radius } => ShapeKind::RoundedRectangle { rect: shift_rect(*rect), radius: *radius },
            ShapeKind::Ellipse { rect } => ShapeKind::Ellipse { rect: shift_rect(*rect) },
            ShapeKind::Polyline { points } => ShapeKind::Polyline { points: points.iter().copied().map(shift_pt).collect() },
            ShapeKind::Polygon { points } => ShapeKind::Polygon { points: points.iter().copied().map(shift_pt).collect() },
            ShapeKind::Bezier { start, segments, closed } => ShapeKind::Bezier {
                start: shift_pt(*start),
                segments: segments.iter().map(|(c1, c2, e)| (shift_pt(*c1), shift_pt(*c2), shift_pt(*e))).collect(),
                closed: *closed,
            },
            ShapeKind::Freehand { points } => ShapeKind::Freehand { points: points.iter().copied().map(shift_pt).collect() },
        };
        let fill = match &self.fill {
            ShapeFill::None => ShapeFill::None,
            ShapeFill::Solid(c) => ShapeFill::Solid(*c),
            ShapeFill::LinearGradient { start, end, stops } => {
                ShapeFill::LinearGradient { start: shift_pt(*start), end: shift_pt(*end), stops: stops.clone() }
            }
            ShapeFill::RadialGradient { center, radius, stops } => {
                ShapeFill::RadialGradient { center: shift_pt(*center), radius: *radius, stops: stops.clone() }
            }
        };
        Self { kind, fill, ..self.clone() }
    }

    /// Scale all coordinates and stroke metrics uniformly by `factor` (used for `/UserUnit`).
    pub fn scaled(self, factor: f64) -> Self {
        if factor == 1.0 {
            return self;
        }
        let sc_pt = |p: [f64; 2]| [p[0] * factor, p[1] * factor];
        let sc_rect = |r: [f64; 4]| r.map(|v| v * factor);
        let kind = match self.kind {
            ShapeKind::Line { start, end } => ShapeKind::Line { start: sc_pt(start), end: sc_pt(end) },
            ShapeKind::Rectangle { rect } => ShapeKind::Rectangle { rect: sc_rect(rect) },
            ShapeKind::RoundedRectangle { rect, radius } => ShapeKind::RoundedRectangle { rect: sc_rect(rect), radius: radius * factor },
            ShapeKind::Ellipse { rect } => ShapeKind::Ellipse { rect: sc_rect(rect) },
            ShapeKind::Polyline { points } => ShapeKind::Polyline { points: points.into_iter().map(sc_pt).collect() },
            ShapeKind::Polygon { points } => ShapeKind::Polygon { points: points.into_iter().map(sc_pt).collect() },
            ShapeKind::Bezier { start, segments, closed } => ShapeKind::Bezier {
                start: sc_pt(start),
                segments: segments.into_iter().map(|(c1, c2, e)| (sc_pt(c1), sc_pt(c2), sc_pt(e))).collect(),
                closed,
            },
            ShapeKind::Freehand { points } => ShapeKind::Freehand { points: points.into_iter().map(sc_pt).collect() },
        };
        let fill = match self.fill {
            ShapeFill::None => ShapeFill::None,
            ShapeFill::Solid(c) => ShapeFill::Solid(c),
            ShapeFill::LinearGradient { start, end, stops } => ShapeFill::LinearGradient { start: sc_pt(start), end: sc_pt(end), stops },
            ShapeFill::RadialGradient { center, radius, stops } => {
                ShapeFill::RadialGradient { center: sc_pt(center), radius: radius * factor, stops }
            }
        };
        Self { kind, fill, stroke_width: self.stroke_width * factor, dash: self.dash.into_iter().map(|v| v * factor).collect(), ..self }
    }

    /// The shape moved and resized so that its [`bounds`](Self::bounds) become `target`. The
    /// stroke keeps its width and a rotated shape its angle; one that can't fill `target` at its
    /// angle is scaled evenly to fit inside it, centred.
    pub fn with_rect(&self, target: [f64; 4]) -> Self {
        let cur = self.bounds();
        let (cw, ch) = (cur[2] - cur[0], cur[3] - cur[1]);
        let (tw, th) = (target[2] - target[0], target[3] - target[1]);
        // Pure translation when target has the same size (or degenerate copy_key `[0; 4]`).
        if tw <= 0.0 || th <= 0.0 || ((tw - cw).abs() < 1e-4 && (th - ch).abs() < 1e-4) {
            return self.translated(target[0] - cur[0], target[1] - cur[1]);
        }
        let base = self.unrotated_bounds();
        let (bw, bh) = (base[2] - base[0], base[3] - base[1]);
        let pad = 2.0 * self.stroke_pad();
        // The box of a turned `w` by `h` box is `w |cos| + h |sin|` by `w |sin| + h |cos|`.
        let (sin, cos) = self.rotation.to_radians().sin_cos();
        let (sin, cos) = (sin.abs(), cos.abs());
        let det = cos * cos - sin * sin;
        let (nw, nh) = ((tw * cos - th * sin) / det - pad, (th * cos - tw * sin) / det - pad);
        let fits = |old: f64, new: f64| old < 1e-6 || (new.is_finite() && new > 1e-3);
        let (sx, sy) = if det.abs() > 0.05 && fits(bw, nw) && fits(bh, nh) {
            (if bw < 1e-6 { 1.0 } else { nw / bw }, if bh < 1e-6 { 1.0 } else { nh / bh })
        } else {
            let k = (tw / cw.max(1e-6)).min(th / ch.max(1e-6));
            (k, k)
        };
        let from = [(base[0] + base[2]) / 2.0, (base[1] + base[3]) / 2.0];
        let to = [(target[0] + target[2]) / 2.0, (target[1] + target[3]) / 2.0];
        let map_pt = |p: [f64; 2]| [to[0] + (p[0] - from[0]) * sx, to[1] + (p[1] - from[1]) * sy];
        let map_rect = |r: [f64; 4]| {
            let p0 = map_pt([r[0], r[1]]);
            let p1 = map_pt([r[2], r[3]]);
            [p0[0].min(p1[0]), p0[1].min(p1[1]), p0[0].max(p1[0]), p0[1].max(p1[1])]
        };
        let s_avg = (sx + sy) / 2.0;
        let kind = match &self.kind {
            ShapeKind::Line { start, end } => ShapeKind::Line { start: map_pt(*start), end: map_pt(*end) },
            ShapeKind::Rectangle { rect } => ShapeKind::Rectangle { rect: map_rect(*rect) },
            ShapeKind::RoundedRectangle { rect, radius } => ShapeKind::RoundedRectangle { rect: map_rect(*rect), radius: *radius * sx.min(sy) },
            ShapeKind::Ellipse { rect } => ShapeKind::Ellipse { rect: map_rect(*rect) },
            ShapeKind::Polyline { points } => ShapeKind::Polyline { points: points.iter().copied().map(map_pt).collect() },
            ShapeKind::Polygon { points } => ShapeKind::Polygon { points: points.iter().copied().map(map_pt).collect() },
            ShapeKind::Bezier { start, segments, closed } => ShapeKind::Bezier {
                start: map_pt(*start),
                segments: segments.iter().map(|(c1, c2, e)| (map_pt(*c1), map_pt(*c2), map_pt(*e))).collect(),
                closed: *closed,
            },
            ShapeKind::Freehand { points } => ShapeKind::Freehand { points: points.iter().copied().map(map_pt).collect() },
        };
        let fill = match &self.fill {
            ShapeFill::None => ShapeFill::None,
            ShapeFill::Solid(c) => ShapeFill::Solid(*c),
            ShapeFill::LinearGradient { start, end, stops } => {
                ShapeFill::LinearGradient { start: map_pt(*start), end: map_pt(*end), stops: stops.clone() }
            }
            ShapeFill::RadialGradient { center, radius, stops } => {
                ShapeFill::RadialGradient { center: map_pt(*center), radius: *radius * s_avg, stops: stops.clone() }
            }
        };
        Self { kind, fill, ..self.clone() }
    }
}

/// The end of a cubic Bézier segment and the points where it turns back along x or y: with its
/// start, what its box spans.
pub(crate) fn cubic_reach(p0: [f64; 2], p1: [f64; 2], p2: [f64; 2], p3: [f64; 2]) -> Vec<[f64; 2]> {
    let at = |t: f64, k: usize| {
        let u = 1.0 - t;
        u * u * u * p0[k] + 3.0 * u * u * t * p1[k] + 3.0 * u * t * t * p2[k] + t * t * t * p3[k]
    };
    let mut out = vec![p3];
    for k in 0..2 {
        // The derivative is a t² + b t + c, times 3.
        let a = p3[k] - 3.0 * p2[k] + 3.0 * p1[k] - p0[k];
        let b = 2.0 * (p2[k] - 2.0 * p1[k] + p0[k]);
        let c = p1[k] - p0[k];
        let roots = if a.abs() < 1e-12 {
            [-c / b, f64::NAN]
        } else {
            let d = (b * b - 4.0 * a * c).sqrt();
            [(-b + d) / (2.0 * a), (-b - d) / (2.0 * a)]
        };
        out.extend(roots.into_iter().filter(|t| *t > 0.0 && *t < 1.0).map(|t| [at(t, 0), at(t, 1)]));
    }
    out
}

fn points_bounds(points: &[[f64; 2]]) -> [f64; 4] {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for &[x, y] in points {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    if min_x.is_finite() { [min_x, min_y, max_x, max_y] } else { [0.0; 4] }
}

fn valid_rgb(c: [f64; 3]) -> bool {
    c.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v))
}

fn valid_pt(p: [f64; 2]) -> bool {
    p.iter().all(|v| v.is_finite() && v.abs() <= 1e9)
}

fn valid_stops(stops: &[GradientStop]) -> bool {
    !stops.is_empty() && stops.len() <= 256 && stops.iter().all(|s| s.offset.is_finite() && (0.0..=1.0).contains(&s.offset) && valid_rgb(s.color))
}

/// Validate a [`PageShape`] before writing it to a page.
pub(super) fn validate_shape(shape: &PageShape) -> Result<(), EditError> {
    if !(shape.opacity.is_finite() && (0.0..=1.0).contains(&shape.opacity)) {
        return Err(EditError::Invalid("shape opacity must be between 0 and 1".into()));
    }
    if !shape.rotation.is_finite() {
        return Err(EditError::Invalid("shape rotation must be finite".into()));
    }
    if shape.line_cap > 2 || shape.line_join > 2 {
        return Err(EditError::Invalid("shape line cap and join must be 0, 1 or 2".into()));
    }
    if !(shape.stroke_width.is_finite() && shape.stroke_width >= 0.0 && shape.stroke_width <= 1000.0) {
        return Err(EditError::Invalid("shape stroke width must be between 0 and 1000 points".into()));
    }
    if let Some(c) = shape.stroke_color
        && !valid_rgb(c)
    {
        return Err(EditError::Invalid("shape stroke colour components must be between 0 and 1".into()));
    }
    if !shape.dash.is_empty() && (shape.dash.iter().any(|v| !v.is_finite() || *v < 0.0) || shape.dash.iter().sum::<f64>() <= 0.0) {
        return Err(EditError::Invalid("shape dash lengths must be non-negative with a positive total".into()));
    }
    let has_stroke = shape.stroke_color.is_some() && shape.stroke_width > 0.0;
    let has_fill = !matches!(shape.fill, ShapeFill::None);
    if !has_stroke && !has_fill {
        return Err(EditError::Invalid("a shape must have a stroke or a fill".into()));
    }
    match &shape.fill {
        ShapeFill::None => {}
        ShapeFill::Solid(c) => {
            if !valid_rgb(*c) {
                return Err(EditError::Invalid("shape fill colour components must be between 0 and 1".into()));
            }
        }
        ShapeFill::LinearGradient { start, end, stops } => {
            if !valid_pt(*start) || !valid_pt(*end) || !valid_stops(stops) {
                return Err(EditError::Invalid("invalid linear gradient parameters".into()));
            }
            let dist = (end[0] - start[0]).hypot(end[1] - start[1]);
            if dist < 1e-6 {
                return Err(EditError::Invalid("linear gradient start and end must differ".into()));
            }
        }
        ShapeFill::RadialGradient { center, radius, stops } => {
            if !valid_pt(*center) || !(radius.is_finite() && *radius > 1e-6 && *radius <= 1e9) || !valid_stops(stops) {
                return Err(EditError::Invalid("invalid radial gradient parameters".into()));
            }
        }
    }
    match &shape.kind {
        ShapeKind::Line { start, end } => {
            if !valid_pt(*start) || !valid_pt(*end) {
                return Err(EditError::Invalid("line endpoints must be finite".into()));
            }
        }
        ShapeKind::Rectangle { rect } | ShapeKind::Ellipse { rect } => {
            if !rect.iter().all(|v| v.is_finite() && v.abs() <= 1e9) {
                return Err(EditError::Invalid("shape rectangle must be finite".into()));
            }
            let r = norm(*rect);
            if r[2] - r[0] < 1e-3 || r[3] - r[1] < 1e-3 {
                return Err(EditError::Invalid("shape has no area".into()));
            }
        }
        ShapeKind::RoundedRectangle { rect, radius } => {
            if !rect.iter().all(|v| v.is_finite() && v.abs() <= 1e9) || !radius.is_finite() || *radius < 0.0 {
                return Err(EditError::Invalid("invalid rounded rectangle parameters".into()));
            }
            let r = norm(*rect);
            if r[2] - r[0] < 1e-3 || r[3] - r[1] < 1e-3 {
                return Err(EditError::Invalid("shape has no area".into()));
            }
        }
        ShapeKind::Polyline { points } | ShapeKind::Freehand { points } => {
            if points.len() < 2 || points.len() > 16_384 || !points.iter().all(|p| valid_pt(*p)) {
                return Err(EditError::Invalid("polyline/freehand needs at least 2 finite points".into()));
            }
        }
        ShapeKind::Polygon { points } => {
            if points.len() < 3 || points.len() > 16_384 || !points.iter().all(|p| valid_pt(*p)) {
                return Err(EditError::Invalid("polygon needs at least 3 finite points".into()));
            }
        }
        ShapeKind::Bezier { start, segments, .. } => {
            if !valid_pt(*start)
                || segments.is_empty()
                || segments.len() > 8_192
                || !segments.iter().all(|(c1, c2, e)| valid_pt(*c1) && valid_pt(*c2) && valid_pt(*e))
            {
                return Err(EditError::Invalid("bezier curve needs at least 1 finite cubic segment".into()));
            }
        }
    }
    Ok(())
}

/// Emit the PDF path construction operators (`m`, `l`, `c`, `h`, `re`) for `kind`.
fn emit_path(kind: &ShapeKind, out: &mut String) {
    match kind {
        ShapeKind::Line { start, end } => {
            out.push_str(&format!("{} {} m {} {} l\n", n(start[0]), n(start[1]), n(end[0]), n(end[1])));
        }
        ShapeKind::Rectangle { rect } => {
            let r = norm(*rect);
            out.push_str(&format!("{} {} {} {} re\n", n(r[0]), n(r[1]), n(r[2] - r[0]), n(r[3] - r[1])));
        }
        ShapeKind::RoundedRectangle { rect, radius } => {
            let r = norm(*rect);
            let (w, h) = (r[2] - r[0], r[3] - r[1]);
            let rad = radius.clamp(0.0, (w / 2.0).min(h / 2.0));
            if rad < 1e-4 {
                out.push_str(&format!("{} {} {} {} re\n", n(r[0]), n(r[1]), n(w), n(h)));
            } else {
                let k = rad * KAPPA;
                let (x0, y0, x1, y1) = (r[0], r[1], r[2], r[3]);
                out.push_str(&format!("{} {} m\n", n(x0 + rad), n(y0)));
                out.push_str(&format!("{} {} l\n", n(x1 - rad), n(y0)));
                out.push_str(&format!("{} {} {} {} {} {} c\n", n(x1 - rad + k), n(y0), n(x1), n(y0 + rad - k), n(x1), n(y0 + rad)));
                out.push_str(&format!("{} {} l\n", n(x1), n(y1 - rad)));
                out.push_str(&format!("{} {} {} {} {} {} c\n", n(x1), n(y1 - rad + k), n(x1 - rad + k), n(y1), n(x1 - rad), n(y1)));
                out.push_str(&format!("{} {} l\n", n(x0 + rad), n(y1)));
                out.push_str(&format!("{} {} {} {} {} {} c\n", n(x0 + rad - k), n(y1), n(x0), n(y1 - rad + k), n(x0), n(y1 - rad)));
                out.push_str(&format!("{} {} l\n", n(x0), n(y0 + rad)));
                out.push_str(&format!("{} {} {} {} {} {} c\nh\n", n(x0), n(y0 + rad - k), n(x0 + rad - k), n(y0), n(x0 + rad), n(y0)));
            }
        }
        ShapeKind::Ellipse { rect } => {
            let r = norm(*rect);
            let (cx, cy) = ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
            let (rx, ry) = ((r[2] - r[0]) / 2.0, (r[3] - r[1]) / 2.0);
            let (kx, ky) = (rx * KAPPA, ry * KAPPA);
            out.push_str(&format!("{} {} m\n", n(cx + rx), n(cy)));
            out.push_str(&format!("{} {} {} {} {} {} c\n", n(cx + rx), n(cy + ky), n(cx + kx), n(cy + ry), n(cx), n(cy + ry)));
            out.push_str(&format!("{} {} {} {} {} {} c\n", n(cx - kx), n(cy + ry), n(cx - rx), n(cy + ky), n(cx - rx), n(cy)));
            out.push_str(&format!("{} {} {} {} {} {} c\n", n(cx - rx), n(cy - ky), n(cx - kx), n(cy - ry), n(cx), n(cy - ry)));
            out.push_str(&format!("{} {} {} {} {} {} c\nh\n", n(cx + kx), n(cy - ry), n(cx + rx), n(cy - ky), n(cx + rx), n(cy)));
        }
        ShapeKind::Polyline { points } | ShapeKind::Freehand { points } => {
            if let Some((first, rest)) = points.split_first() {
                out.push_str(&format!("{} {} m\n", n(first[0]), n(first[1])));
                for p in rest {
                    out.push_str(&format!("{} {} l\n", n(p[0]), n(p[1])));
                }
            }
        }
        ShapeKind::Polygon { points } => {
            if let Some((first, rest)) = points.split_first() {
                out.push_str(&format!("{} {} m\n", n(first[0]), n(first[1])));
                for p in rest {
                    out.push_str(&format!("{} {} l\n", n(p[0]), n(p[1])));
                }
                out.push_str("h\n");
            }
        }
        ShapeKind::Bezier { start, segments, closed } => {
            out.push_str(&format!("{} {} m\n", n(start[0]), n(start[1])));
            for (c1, c2, end) in segments {
                out.push_str(&format!("{} {} {} {} {} {} c\n", n(c1[0]), n(c1[1]), n(c2[0]), n(c2[1]), n(end[0]), n(end[1])));
            }
            if *closed {
                out.push_str("h\n");
            }
        }
    }
}

/// Build an ISO 32000-2 Type 2 (2 stops) or Type 3 stitching (3+ stops) colour interpolation `/Function`.
fn gradient_function(stops: &[GradientStop]) -> Dict {
    let mut sorted: Vec<GradientStop> =
        stops.iter().map(|s| GradientStop { offset: s.offset.clamp(0.0, 1.0), color: s.color.map(|v| v.clamp(0.0, 1.0)) }).collect();
    sorted.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    if sorted.is_empty() {
        sorted.push(GradientStop { offset: 0.0, color: [0.0, 0.0, 0.0] });
    }
    if sorted.first().is_some_and(|s| s.offset > 0.0) {
        let first_color = sorted.first().map_or([0.0; 3], |s| s.color);
        sorted.insert(0, GradientStop { offset: 0.0, color: first_color });
    }
    if sorted.last().is_some_and(|s| s.offset < 1.0) {
        let last_color = sorted.last().map_or([0.0; 3], |s| s.color);
        sorted.push(GradientStop { offset: 1.0, color: last_color });
    }
    // Collapse duplicate offsets so Type 3 `/Bounds` are strictly increasing.
    let mut clean: Vec<GradientStop> = Vec::with_capacity(sorted.len());
    for stop in sorted {
        if let Some(prev) = clean.last_mut()
            && (stop.offset - prev.offset).abs() < 1e-6
        {
            prev.color = stop.color;
            continue;
        }
        clean.push(stop);
    }
    if clean.len() == 1 {
        let c = clean[0].color;
        clean.push(GradientStop { offset: 1.0, color: c });
    }
    let type2 = |c0: [f64; 3], c1: [f64; 3]| -> Dict {
        let mut f = Dict::new();
        f.set(b"FunctionType".to_vec(), Object::Int(2));
        f.set(b"Domain".to_vec(), Object::Array(vec![Object::Real(0.0), Object::Real(1.0)]));
        f.set(b"C0".to_vec(), Object::Array(c0.iter().map(|v| Object::Real(*v)).collect()));
        f.set(b"C1".to_vec(), Object::Array(c1.iter().map(|v| Object::Real(*v)).collect()));
        f.set(b"N".to_vec(), Object::Real(1.0));
        f
    };
    if clean.len() == 2 {
        return type2(clean[0].color, clean[1].color);
    }
    let mut funcs = Vec::with_capacity(clean.len() - 1);
    let mut bounds = Vec::with_capacity(clean.len() - 2);
    let mut encode = Vec::with_capacity((clean.len() - 1) * 2);
    for pair in clean.windows(2) {
        funcs.push(Object::Dict(type2(pair[0].color, pair[1].color)));
        encode.push(Object::Real(0.0));
        encode.push(Object::Real(1.0));
    }
    for stop in clean.iter().skip(1).take(clean.len().saturating_sub(2)) {
        bounds.push(Object::Real(stop.offset));
    }
    let mut stitch = Dict::new();
    stitch.set(b"FunctionType".to_vec(), Object::Int(3));
    stitch.set(b"Domain".to_vec(), Object::Array(vec![Object::Real(0.0), Object::Real(1.0)]));
    stitch.set(b"Functions".to_vec(), Object::Array(funcs));
    stitch.set(b"Bounds".to_vec(), Object::Array(bounds));
    stitch.set(b"Encode".to_vec(), Object::Array(encode));
    stitch
}

/// Emit stroke style operators (`w`, `J`, `j`, `d`, `RG`).
fn emit_stroke_state(shape: &PageShape, stroke_rgb: [f64; 3], out: &mut String) {
    let c = stroke_rgb.map(|v| v.clamp(0.0, 1.0));
    out.push_str(&format!("{} w {} J {} j\n", n(shape.stroke_width), shape.line_cap, shape.line_join));
    if !shape.dash.is_empty() {
        let dashes: Vec<String> = shape.dash.iter().map(|v| n(*v)).collect();
        out.push_str(&format!("[{}] 0 d\n", dashes.join(" ")));
    }
    out.push_str(&format!("{} {} {} RG\n", n(c[0]), n(c[1]), n(c[2])));
}

/// Format an `/ExtGState` resource dictionary entry for `opacity` and return its resource name.
pub(crate) fn opacity_extgstate(opacity: f64, res: &mut Dict) -> String {
    let o = opacity.clamp(0.0, 1.0);
    let millis = (o * 1000.0).round() as i64;
    let name = if millis % 10 == 0 { format!("PCGS{}", millis / 10) } else { format!("PCGSm{millis}") };
    let mut gs_dict = Dict::new();
    gs_dict.set(b"Type".to_vec(), Object::name("ExtGState"));
    gs_dict.set(b"CA".to_vec(), Object::Real(o));
    gs_dict.set(b"ca".to_vec(), Object::Real(o));
    let mut table = res.get(b"ExtGState").and_then(Object::as_dict).cloned().unwrap_or_default();
    table.set(name.as_bytes().to_vec(), Object::Dict(gs_dict));
    res.set(b"ExtGState".to_vec(), Object::Dict(table));
    name
}

/// Draw `shape` into `out` and attach any required `/ExtGState` or `/Shading` resources to `res`.
/// `taken`: the page's `/Shading` resources, whose names a gradient must not take over.
pub(super) fn draw_shape(shape: &PageShape, taken: &Dict, res: &mut Dict, out: &mut Vec<u8>) {
    let mut body = String::new();
    let rotated = shape.rotation.abs() > 1e-6;
    if rotated {
        let base = shape.unrotated_bounds();
        let (cx, cy) = ((base[0] + base[2]) / 2.0, (base[1] + base[3]) / 2.0);
        let (s, c) = shape.rotation.to_radians().sin_cos();
        let e = cx - c * cx + s * cy;
        let f = cy - s * cx - c * cy;
        body.push_str(&format!(
            "q {} {} {} {} {} {} cm\n",
            matrix_number(c),
            matrix_number(s),
            matrix_number(-s),
            matrix_number(c),
            matrix_number(e),
            matrix_number(f)
        ));
    }
    if (shape.opacity - 1.0).abs() > 1e-6 {
        let gs_name = opacity_extgstate(shape.opacity, res);
        body.push_str(&format!("/{gs_name} gs\n"));
    }

    let stroke = shape.stroke_color.filter(|_| shape.stroke_width > 0.0);
    match &shape.fill {
        ShapeFill::None => {
            if let Some(sc) = stroke {
                emit_stroke_state(shape, sc, &mut body);
                emit_path(&shape.kind, &mut body);
                body.push_str("S\n");
            }
        }
        ShapeFill::Solid(fc) => {
            let fc = fc.map(|v| v.clamp(0.0, 1.0));
            body.push_str(&format!("{} {} {} rg\n", n(fc[0]), n(fc[1]), n(fc[2])));
            if let Some(sc) = stroke {
                emit_stroke_state(shape, sc, &mut body);
                emit_path(&shape.kind, &mut body);
                body.push_str("B\n");
            } else {
                emit_path(&shape.kind, &mut body);
                body.push_str("f\n");
            }
        }
        ShapeFill::LinearGradient { start, end, stops } => {
            let sh = shading(2, &[start[0], start[1], end[0], end[1]], stops);
            draw_gradient(shape, stroke, sh, taken, res, &mut body);
        }
        ShapeFill::RadialGradient { center, radius, stops } => {
            let sh = shading(3, &[center[0], center[1], 0.0, center[0], center[1], *radius], stops);
            draw_gradient(shape, stroke, sh, taken, res, &mut body);
        }
    }

    if rotated {
        body.push_str("Q\n");
    }
    out.extend_from_slice(body.as_bytes());
}

/// An axial (2) or radial (3) `/Shading` with `coords` and the colours of `stops`.
fn shading(kind: i64, coords: &[f64], stops: &[GradientStop]) -> Dict {
    let mut sh = Dict::new();
    sh.set(b"ShadingType".to_vec(), Object::Int(kind));
    sh.set(b"ColorSpace".to_vec(), Object::name("DeviceRGB"));
    sh.set(b"Coords".to_vec(), Object::Array(coords.iter().map(|v| Object::Real(*v)).collect()));
    sh.set(b"Function".to_vec(), Object::Dict(gradient_function(stops)));
    sh.set(b"Extend".to_vec(), Object::Array(vec![Object::Bool(true), Object::Bool(true)]));
    sh
}

/// The resource names [`draw_gradient`] gives start with this.
pub(super) const SHADING_PREFIX: &str = "PCSh";

/// Fill the shape's path with `sh`, clipped to it, then stroke it.
fn draw_gradient(shape: &PageShape, stroke: Option<[f64; 3]>, sh: Dict, taken: &Dict, res: &mut Dict, body: &mut String) {
    let name = (1..=taken.len().saturating_add(1))
        .map(|k| format!("{SHADING_PREFIX}{k}"))
        .find(|name| !taken.contains(name.as_bytes()))
        .unwrap_or_else(|| SHADING_PREFIX.to_string());
    let mut shadings = Dict::new();
    shadings.set(name.as_bytes().to_vec(), Object::Dict(sh));
    res.set(b"Shading".to_vec(), Object::Dict(shadings));
    body.push_str("q\n");
    emit_path(&shape.kind, body);
    body.push_str(&format!("W n\n/{name} sh\nQ\n"));
    if let Some(sc) = stroke {
        emit_stroke_state(shape, sc, body);
        emit_path(&shape.kind, body);
        body.push_str("S\n");
    }
}

/// Serialize a [`PageShape`] into its `/PCAdded` parameter dictionary.
pub(crate) fn params_shape(shape: &PageShape) -> Dict {
    let mut d = Dict::new();
    let arr = |v: &[f64]| Object::Array(v.iter().map(|x| Object::Real(*x)).collect());
    d.set(b"Kind".to_vec(), Object::name("Shape"));
    d.set(b"Rect".to_vec(), arr(&shape.bounds()));
    match &shape.kind {
        ShapeKind::Line { start, end } => {
            d.set(b"ShapeKind".to_vec(), Object::name("Line"));
            d.set(b"Start".to_vec(), arr(start));
            d.set(b"End".to_vec(), arr(end));
        }
        ShapeKind::Rectangle { rect } => {
            d.set(b"ShapeKind".to_vec(), Object::name("Rectangle"));
            d.set(b"ShapeRect".to_vec(), arr(&norm(*rect)));
        }
        ShapeKind::RoundedRectangle { rect, radius } => {
            d.set(b"ShapeKind".to_vec(), Object::name("RoundedRectangle"));
            d.set(b"ShapeRect".to_vec(), arr(&norm(*rect)));
            d.set(b"Radius".to_vec(), Object::Real(*radius));
        }
        ShapeKind::Ellipse { rect } => {
            d.set(b"ShapeKind".to_vec(), Object::name("Ellipse"));
            d.set(b"ShapeRect".to_vec(), arr(&norm(*rect)));
        }
        ShapeKind::Polyline { points } => {
            d.set(b"ShapeKind".to_vec(), Object::name("Polyline"));
            let flat: Vec<f64> = points.iter().flat_map(|p| *p).collect();
            d.set(b"Points".to_vec(), arr(&flat));
        }
        ShapeKind::Polygon { points } => {
            d.set(b"ShapeKind".to_vec(), Object::name("Polygon"));
            let flat: Vec<f64> = points.iter().flat_map(|p| *p).collect();
            d.set(b"Points".to_vec(), arr(&flat));
        }
        ShapeKind::Bezier { start, segments, closed } => {
            d.set(b"ShapeKind".to_vec(), Object::name("Bezier"));
            d.set(b"Start".to_vec(), arr(start));
            let flat: Vec<f64> = segments.iter().flat_map(|(c1, c2, e)| [c1[0], c1[1], c2[0], c2[1], e[0], e[1]]).collect();
            d.set(b"Segments".to_vec(), arr(&flat));
            d.set(b"Closed".to_vec(), Object::Bool(*closed));
        }
        ShapeKind::Freehand { points } => {
            d.set(b"ShapeKind".to_vec(), Object::name("Freehand"));
            let flat: Vec<f64> = points.iter().flat_map(|p| *p).collect();
            d.set(b"Points".to_vec(), arr(&flat));
        }
    }
    if let Some(sc) = shape.stroke_color {
        d.set(b"StrokeColor".to_vec(), arr(&sc));
    }
    d.set(b"StrokeWidth".to_vec(), Object::Real(shape.stroke_width));
    if !shape.dash.is_empty() {
        d.set(b"Dash".to_vec(), arr(&shape.dash));
    }
    if shape.line_cap != 0 {
        d.set(b"LineCap".to_vec(), Object::Int(i64::from(shape.line_cap)));
    }
    if shape.line_join != 0 {
        d.set(b"LineJoin".to_vec(), Object::Int(i64::from(shape.line_join)));
    }
    let encode_stops = |stops: &[GradientStop]| -> Object {
        let flat: Vec<f64> = stops.iter().flat_map(|s| [s.offset, s.color[0], s.color[1], s.color[2]]).collect();
        arr(&flat)
    };
    match &shape.fill {
        ShapeFill::None => {
            d.set(b"FillKind".to_vec(), Object::name("None"));
        }
        ShapeFill::Solid(c) => {
            d.set(b"FillKind".to_vec(), Object::name("Solid"));
            d.set(b"FillColor".to_vec(), arr(c));
        }
        ShapeFill::LinearGradient { start, end, stops } => {
            d.set(b"FillKind".to_vec(), Object::name("LinearGradient"));
            d.set(b"GradStart".to_vec(), arr(start));
            d.set(b"GradEnd".to_vec(), arr(end));
            d.set(b"GradStops".to_vec(), encode_stops(stops));
        }
        ShapeFill::RadialGradient { center, radius, stops } => {
            d.set(b"FillKind".to_vec(), Object::name("RadialGradient"));
            d.set(b"GradCenter".to_vec(), arr(center));
            d.set(b"GradRadius".to_vec(), Object::Real(*radius));
            d.set(b"GradStops".to_vec(), encode_stops(stops));
        }
    }
    if (shape.opacity - 1.0).abs() > 1e-6 {
        d.set(b"Opacity".to_vec(), Object::Real(shape.opacity));
    }
    if shape.rotation.abs() > 1e-6 {
        d.set(b"Rotation".to_vec(), Object::Real(shape.rotation));
    }
    d
}

/// Parse a [`PageShape`] back from its `/PCAdded` parameter dictionary.
pub(crate) fn parse_shape(doc: &Document, d: &Dict) -> Option<PageShape> {
    let pt = |k: &[u8]| -> Option<[f64; 2]> {
        let v = nums(doc, d.get(k));
        v.try_into().ok()
    };
    let rect_of = |k: &[u8]| -> Option<[f64; 4]> {
        let v = nums(doc, d.get(k));
        v.try_into().ok()
    };
    let pts = |k: &[u8]| -> Vec<[f64; 2]> {
        let v = nums(doc, d.get(k));
        v.as_chunks::<2>().0.to_vec()
    };
    let kind = match d.name(b"ShapeKind")? {
        b"Line" => ShapeKind::Line { start: pt(b"Start")?, end: pt(b"End")? },
        b"Rectangle" => ShapeKind::Rectangle { rect: rect_of(b"ShapeRect").or_else(|| rect_of(b"Rect"))? },
        b"RoundedRectangle" => ShapeKind::RoundedRectangle {
            rect: rect_of(b"ShapeRect").or_else(|| rect_of(b"Rect"))?,
            radius: d.get(b"Radius").and_then(Object::as_f64).unwrap_or(0.0),
        },
        b"Ellipse" => ShapeKind::Ellipse { rect: rect_of(b"ShapeRect").or_else(|| rect_of(b"Rect"))? },
        b"Polyline" => ShapeKind::Polyline { points: pts(b"Points") },
        b"Polygon" => ShapeKind::Polygon { points: pts(b"Points") },
        b"Bezier" => {
            let start = pt(b"Start")?;
            let flat = nums(doc, d.get(b"Segments"));
            let segments = flat.as_chunks::<6>().0.iter().map(|s| ([s[0], s[1]], [s[2], s[3]], [s[4], s[5]])).collect();
            let closed = matches!(d.get(b"Closed"), Some(Object::Bool(true)));
            ShapeKind::Bezier { start, segments, closed }
        }
        b"Freehand" => ShapeKind::Freehand { points: pts(b"Points") },
        _ => return None,
    };
    let stroke_color = {
        let v = nums(doc, d.get(b"StrokeColor"));
        <[f64; 3]>::try_from(v).ok()
    };
    let stroke_width = d.get(b"StrokeWidth").and_then(Object::as_f64).filter(|v| v.is_finite()).unwrap_or(1.0);
    let dash = nums(doc, d.get(b"Dash"));
    let line_cap = d.int(b"LineCap").unwrap_or(0).clamp(0, 2) as u8;
    let line_join = d.int(b"LineJoin").unwrap_or(0).clamp(0, 2) as u8;
    let parse_stops = |k: &[u8]| -> Vec<GradientStop> {
        let flat = nums(doc, d.get(k));
        flat.as_chunks::<4>().0.iter().map(|s| GradientStop { offset: s[0], color: [s[1], s[2], s[3]] }).collect()
    };
    let fill = match d.name(b"FillKind").unwrap_or(b"None") {
        b"Solid" => {
            let c: [f64; 3] = nums(doc, d.get(b"FillColor")).try_into().ok()?;
            ShapeFill::Solid(c)
        }
        b"LinearGradient" => ShapeFill::LinearGradient { start: pt(b"GradStart")?, end: pt(b"GradEnd")?, stops: parse_stops(b"GradStops") },
        b"RadialGradient" => ShapeFill::RadialGradient {
            center: pt(b"GradCenter")?,
            radius: d.get(b"GradRadius").and_then(Object::as_f64)?,
            stops: parse_stops(b"GradStops"),
        },
        _ => ShapeFill::None,
    };
    let opacity = d.get(b"Opacity").and_then(Object::as_f64).filter(|v| v.is_finite() && (0.0..=1.0).contains(v)).unwrap_or(1.0);
    let rotation = d.get(b"Rotation").and_then(Object::as_f64).filter(|v| v.is_finite()).unwrap_or(0.0);
    let shape = PageShape { kind, stroke_color, stroke_width, dash, line_cap, line_join, fill, opacity, rotation };
    validate_shape(&shape).ok()?;
    // A move with other objects rewrites only /Rect: the geometry follows it.
    let (now, rect) = (shape.bounds(), rect_of(b"Rect")?);
    let (dx, dy) = (rect[0] - now[0], rect[1] - now[1]);
    Some(if dx.abs() > 1e-3 || dy.abs() > 1e-3 { shape.translated(dx, dy) } else { shape })
}
