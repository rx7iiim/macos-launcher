//! Vector glyphs of the menu bar. Each is drawn around a vertical centre `cy`.

use crate::gfx::*;
use windows::core::Result;

/// Apple silhouette on a 24-unit grid: start point, then relative cubic curves.
const LEAF: ([f32; 2], &[[f32; 6]]) = (
    [15.53, 3.83],
    &[
        [0.843, -1.012, 1.4, -2.427, 1.245, -3.83],
        [-1.207, 0.052, -2.662, 0.805, -3.532, 1.818],
        [-0.78, 0.896, -1.454, 2.338, -1.273, 3.714],
        [1.338, 0.104, 2.715, -0.688, 3.559, -1.701],
    ],
);
const BODY: ([f32; 2], &[[f32; 6]]) = (
    [12.152, 6.896],
    &[
        [-0.948, 0.0, -2.415, -1.078, -3.96, -1.04],
        [-2.04, 0.027, -3.91, 1.183, -4.961, 3.014],
        [-2.117, 3.675, -0.546, 9.103, 1.519, 12.09],
        [1.013, 1.454, 2.208, 3.09, 3.792, 3.039],
        [1.52, -0.065, 2.09, -0.987, 3.935, -0.987],
        [1.831, 0.0, 2.35, 0.987, 3.96, 0.948],
        [1.637, -0.026, 2.676, -1.48, 3.676, -2.948],
        [1.156, -1.688, 1.636, -3.325, 1.662, -3.415],
        [-0.039, -0.013, -3.182, -1.221, -3.22, -4.857],
        [-0.026, -3.04, 2.48, -4.494, 2.597, -4.559],
        [-1.429, -2.09, -3.623, -2.324, -4.39, -2.376],
        [-2.0, -0.156, -3.675, 1.09, -4.61, 1.09],
    ],
);

pub const APPLE_W: f32 = 14.0;

pub fn apple(p: &Painter, x: f32, cy: f32, c: Color) -> Result<()> {
    // The silhouette spans x 2.7..21.4 and y 0..24 on its grid.
    let k = APPLE_W / 18.7;
    let (ox, oy) = (x - 2.7 * k, cy - 12.0 * k - 0.5);
    let mut ops = Vec::new();
    for (start, curves) in [LEAF, BODY] {
        let [mut px, mut py] = start;
        let at = |x: f32, y: f32| v(ox + x * k, oy + y * k);
        ops.push(Op::Move(at(px, py)));
        for q in curves {
            ops.push(Op::Curve(at(px + q[0], py + q[1]), at(px + q[2], py + q[3]), at(px + q[4], py + q[5])));
            px += q[4];
            py += q[5];
        }
        ops.push(Op::Close);
    }
    p.path(&ops, c, None)
}

pub const BATTERY_W: f32 = 25.0;

pub fn battery(p: &Painter, x: f32, cy: f32, percent: u8, charging: bool, c: Color) -> Result<()> {
    let faint = Color { a: c.a * 0.45, ..c };
    let y = cy - 5.75;
    p.stroke(Rect::new(x + 0.5, y + 0.5, 21.5, 10.5), 3.3, 1.0, faint);
    p.path(
        &[
            Op::Move(v(x + 23.3, cy - 2.0)),
            Op::Curve(v(x + 25.1, cy - 1.4), v(x + 25.1, cy + 1.4), v(x + 23.3, cy + 2.0)),
            Op::Close,
        ],
        faint,
        None,
    )?;
    let level = 18.5 * f32::from(percent.min(100)) / 100.0;
    let ink = if charging {
        rgba(0.2, 0.78, 0.35, 1.0)
    } else if percent <= 20 {
        rgba(1.0, 0.23, 0.19, 1.0)
    } else {
        c
    };
    p.fill(Rect::new(x + 2.0, y + 2.0, level.max(1.5), 7.5), 2.0_f32.min(level / 2.0), ink);
    if charging {
        let bolt = [(12.6, -6.4), (7.4, 0.9), (10.6, 0.9), (9.6, 6.4), (14.9, -1.1), (11.6, -1.1)];
        let mut ops: Vec<Op> = Vec::new();
        for (i, (dx, dy)) in bolt.into_iter().enumerate() {
            let q = v(x + dx, cy + dy);
            ops.push(if i == 0 { Op::Move(q) } else { Op::Line(q) });
        }
        ops.push(Op::Close);
        let edge = if c.r > 0.5 { rgba(0.0, 0.0, 0.0, 0.55) } else { rgba(1.0, 1.0, 1.0, 0.8) };
        p.path(&ops, edge, Some(1.6))?;
        p.path(&ops, c, None)?;
    }
    Ok(())
}

pub const WIFI_W: f32 = 16.0;

/// `bars` is 0..=3; unlit bands stay visible but faint.
pub fn wifi(p: &Painter, x: f32, cy: f32, bars: u8, c: Color) -> Result<()> {
    let (cx, base) = (x + WIFI_W / 2.0, cy + 5.4);
    let s = std::f32::consts::FRAC_1_SQRT_2;
    let tone = |lit: bool| if lit { c } else { Color { a: c.a * 0.3, ..c } };
    let r = 3.4;
    p.path(
        &[
            Op::Move(v(cx, base)),
            Op::Line(v(cx - r * s, base - r * s)),
            Op::Arc(r, v(cx + r * s, base - r * s)),
            Op::Close,
        ],
        tone(bars >= 1),
        None,
    )?;
    for (i, r) in [(2, 6.2), (3, 10.0)] {
        p.path(
            &[Op::Move(v(cx - r * s, base - r * s)), Op::Arc(r, v(cx + r * s, base - r * s))],
            tone(bars >= i),
            Some(2.1),
        )?;
    }
    Ok(())
}

pub const SEARCH_W: f32 = 14.0;

pub fn search(p: &Painter, x: f32, cy: f32, c: Color) {
    p.ring(x + 5.7, cy - 1.0, 4.7, 1.6, c);
    p.line(v(x + 9.2, cy + 2.5), v(x + 12.7, cy + 6.0), 1.8, c);
}

pub const CONTROL_W: f32 = 15.0;

pub fn control_center(p: &Painter, x: f32, cy: f32, c: Color) -> Result<()> {
    // Upper switch: outlined, knob on the left.
    let top = Rect::new(x + 0.6, cy - 6.2, 13.8, 5.0);
    p.stroke(top, 2.5, 1.2, c);
    p.dot(x + 3.1, cy - 3.7, 1.7, c);
    // Lower switch: solid, with the knob cut out on the right.
    let (l, r, t, h) = (x, x + 15.0, cy + 0.7, 6.2);
    let (q, my, k) = (h / 2.0, cy + 0.7 + 3.1, 1.75);
    p.path(
        &[
            Op::Move(v(l + q, t)),
            Op::Line(v(r - q, t)),
            Op::Arc(q, v(r, my)),
            Op::Arc(q, v(r - q, t + h)),
            Op::Line(v(l + q, t + h)),
            Op::Arc(q, v(l, my)),
            Op::Arc(q, v(l + q, t)),
            Op::Close,
            Op::Move(v(r - q - k, my)),
            Op::Arc(k, v(r - q, my - k)),
            Op::Arc(k, v(r - q + k, my)),
            Op::Arc(k, v(r - q, my + k)),
            Op::Arc(k, v(r - q - k, my)),
            Op::Close,
        ],
        c,
        None,
    )
}
