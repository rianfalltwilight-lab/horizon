//! Rekindle Launcher's opening: the 复活企划 iron block and the Space Creator EX staff build side
//! by side, a spark leaps from the block's core to the staff's earth, both wordmarks wipe in, and
//! "for Horizon" sits at the foot. Every frame is a pure function of the time since the opening
//! started and of the reveal's progress, drawn in a 1280×800 design space scaled to the window.
//! The shapes match `rekindle-logo/splash/prototype.html`.

use gpui::{
    canvas, fill, point, px, size, Bounds, IntoElement, PathBuilder, Pixels, Point, Rgba, Styled,
    Window,
};

// ---------- timeline (seconds) ----------
const SPARK_END: f32 = 0.50;
const FACES: f32 = 0.15;
const FACE_STAGGER: f32 = 0.10;
const FACE_DUR: f32 = 0.30;
const CRACK: f32 = 0.55;
const CRACK_DUR: f32 = 0.20;
const STAFF_AT: f32 = 0.15;
const SEG_STAGGER: f32 = 0.07;
const SEG_DUR: f32 = 0.22;
const LEAP: f32 = 0.78;
const LEAP_DUR: f32 = 0.20;
const EARTH_AT: f32 = 0.98;
const EARTH_DUR: f32 = 0.30;
const WORDS: f32 = 1.00;
const WORDS_DUR: f32 = 0.40;
pub const FOOT: f32 = 1.20;
pub const FOOT_DUR: f32 = 0.30;

// ---------- colours ----------
pub const BG: u32 = 0x111317;
const EMBER: u32 = 0xE8742A;
const CORE: u32 = 0xF7A257;
const LEFT: u32 = 0x5A626D;
const RIGHT: u32 = 0x3B414A;
const INK: u32 = 0xF5F5F2;
const MUTED: u32 = 0x6E737A;
/// The "for Horizon" line.
pub const FOOT_INK: u32 = 0x8E939B;
const TRACK: u32 = 0x2A2E35;
const RED: u32 = 0x833735;
const GRAY: u32 = 0x585858;
const BROWN: u32 = 0x775833;
const GOLD: u32 = 0xD7963A;
const DARK: u32 = 0x5C4329;
const BLUE: u32 = 0x005AA6;
const GREEN: u32 = 0x336633;
const MARK: u32 = 0xEEF2EE;
const SPACE: u32 = 0xB98B5A;
const CREATOR: u32 = 0xC4504B;
const EX: u32 = 0x8C8C8C;

pub fn rgb(hex: u32, a: f32) -> Rgba {
    Rgba {
        r: ((hex >> 16) & 255) as f32 / 255.,
        g: ((hex >> 8) & 255) as f32 / 255.,
        b: (hex & 255) as f32 / 255.,
        a: a.clamp(0., 1.),
    }
}

fn clamp01(x: f32) -> f32 {
    x.clamp(0., 1.)
}
fn ease_out(x: f32) -> f32 {
    1. - (1. - clamp01(x)).powi(3)
}
fn ease_back(x: f32) -> f32 {
    let x = clamp01(x);
    let (c1, c3) = (1.1, 2.1);
    1. + c3 * (x - 1.).powi(3) + c1 * (x - 1.).powi(2)
}
fn phase(t: f32, start: f32, dur: f32) -> f32 {
    clamp01((t - start) / dur)
}
/// A fixed pseudo-random number in 0..1 for `i`, so the embers are the same on every run.
fn rng(i: f32) -> f32 {
    let x = (i * 127.1).sin() * 43758.545;
    x - x.floor()
}

type P = (f32, f32);

// ---------- Rekindle block (the logo generator's geometry) ----------
const R: f32 = 80.;
const COS30: f32 = 0.866_025_4;
const W: f32 = R * COS30;
const S: f32 = 2.;
const CUBE: (f32, f32, f32) = (440., 330., 0.95);

fn shift(pts: [P; 4], dx: f32, dy: f32) -> [P; 4] {
    pts.map(|(x, y)| (x + dx, y + dy))
}
fn faces() -> [[P; 4]; 3] {
    let (t, rt, c, l, b, br, bl) = (
        (0., -R),
        (W, -R / 2.),
        (0., 0.),
        (-W, -R / 2.),
        (0., R),
        (W, R / 2.),
        (-W, R / 2.),
    );
    [
        shift([l, c, b, bl], -S * COS30, S * 0.5),
        shift([c, rt, br, b], S * COS30, S * 0.5),
        shift([t, rt, c, l], 0., -S),
    ]
}
const TOP_CENTRE: P = (0., -R / 2. - S);

/// The crack down the right face: a band around a stepped centre line, in face (u, v) units.
fn crack() -> Vec<P> {
    let pts: [P; 6] = [
        (0.43, 0.),
        (0.43, 0.36),
        (0.62, 0.36),
        (0.62, 0.72),
        (0.49, 0.72),
        (0.49, 0.95),
    ];
    let (hu, hv) = (0.068, 0.058);
    let nrm = |a: P, b: P| -> P {
        let (du, dv) = (b.0 - a.0, b.1 - a.1);
        if du.abs() < 1e-6 {
            (if dv > 0. { hu } else { -hu }, 0.)
        } else {
            (0., if du > 0. { -hv } else { hv })
        }
    };
    let ns: Vec<P> = pts.windows(2).map(|w| nrm(w[0], w[1])).collect();
    let mut l = Vec::new();
    let mut r = Vec::new();
    for (i, p) in pts.iter().enumerate() {
        let n = if i == 0 {
            ns[0]
        } else if i == pts.len() - 1 {
            ns[ns.len() - 1]
        } else {
            (ns[i - 1].0 + ns[i].0, ns[i - 1].1 + ns[i].1)
        };
        l.push((p.0 + n.0, p.1 + n.1));
        r.push((p.0 - n.0, p.1 - n.1));
    }
    r.reverse();
    l.extend(r);
    let c0 = faces()[1][0];
    l.into_iter()
        .map(|(u, v)| (c0.0 + u * W, c0.1 - u * R / 2. + v * R))
        .collect()
}

// ---------- Space Creator EX staff, measured from its icon: u along the staff, v across ----------
const SEGMENTS: [(f32, f32, f32, f32, u32); 7] = [
    (-365.9, 34.2, 249.6, 32.5, RED),
    (-271.0, -7.1, 59.4, 34.7, GRAY),
    (-217.0, -6.4, 35.4, 142.8, BROWN),
    (-174.8, 33.5, 37.7, 149.0, GOLD),
    (-111.0, -7.0, 80.7, 35.6, GRAY),
    (-43.2, 87.0, 215.0, 34.8, DARK),
    (87.6, 37.7, 35.4, 148.5, GOLD),
];
const EARTH: (f32, f32, f32, f32) = (-64.4, 64.3, -66.3, 63.1);
const STAFF: (f32, f32, f32, f32, f32) = (840., 328., 0.40, -163.4, 37.0);

/// A rounded rectangle as a polygon, a few points per corner.
fn rrect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Vec<P> {
    let r = r.min(w / 2.).min(h / 2.);
    let corners = [
        (x + w - r, y + r, -90f32),
        (x + w - r, y + h - r, 0.),
        (x + r, y + h - r, 90.),
        (x + r, y + r, 180.),
    ];
    let mut out = Vec::with_capacity(20);
    for (cx, cy, a0) in corners {
        for k in 0..=4 {
            let a = (a0 + k as f32 * 22.5).to_radians();
            out.push((cx + r * a.cos(), cy + r * a.sin()));
        }
    }
    out
}

/// The part of a polygon where `side` is not negative (one Sutherland–Hodgman pass).
fn clip(pts: &[P], side: impl Fn(P) -> f32) -> Vec<P> {
    let mut out = Vec::new();
    for i in 0..pts.len() {
        let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
        let (sa, sb) = (side(a), side(b));
        if sa >= 0. {
            out.push(a);
        }
        if (sa >= 0.) != (sb >= 0.) {
            let k = sa / (sa - sb);
            out.push((a.0 + (b.0 - a.0) * k, a.1 + (b.1 - a.1) * k));
        }
    }
    out
}

// ---------- pixel font: each row OR-ed with itself one cell right ----------
const CN: [(char, &str); 4] = [
    ('复', "..#.........|.##########.|.#..........|..########..|..#......#..|..########..|..#......#..|..########..|...##.......|..########..|.#....##....|...###..####"),
    ('活', ".#........#.|..#..#####..|.......#....|#...########|.#.....#....|.......#....|.....######.|..#..#....#.|..#..#....#.|.#...#....#.|.#...######.|#..........."),
    ('企', ".....##.....|....#..#....|...#....#...|..#......#..|##........##|.....#......|.....#......|.....####...|..#..#......|..#..#......|..#..#......|############"),
    ('划', "...#..#......#|...#...#..#..#|...#......#..#|########..#..#|....#.....#..#|....#.....#..#|.....#.#..#..#|.....#....#..#|...#..#......#|.#....#......#|#......#.....#|.......#....##"),
];
const EN: [(char, &str); 17] = [
    ('R', "####.|#...#|#...#|####.|#.#..|#..#.|#...#"),
    ('E', "#####|#....|#....|####.|#....|#....|#####"),
    ('K', "#...#|#..#.|#.#..|##...|#.#..|#..#.|#...#"),
    ('I', ".###.|..#..|..#..|..#..|..#..|..#..|.###."),
    ('N', "#...#|##..#|#.#.#|#..##|#...#|#...#|#...#"),
    ('D', "####.|#...#|#...#|#...#|#...#|#...#|####."),
    ('L', "#....|#....|#....|#....|#....|#....|#####"),
    ('S', ".####|#....|#....|.###.|....#|....#|####."),
    ('P', "####.|#...#|#...#|####.|#....|#....|#...."),
    ('A', ".###.|#...#|#...#|#####|#...#|#...#|#...#"),
    ('C', ".####|#....|#....|#....|#....|#....|.####"),
    ('T', "#####|..#..|..#..|..#..|..#..|..#..|..#.."),
    ('O', ".###.|#...#|#...#|#...#|#...#|#...#|.###."),
    ('X', "#...#|#...#|.#.#.|..#..|.#.#.|#...#|#...#"),
    ('.', "..|..|..|..|..|##|##"),
    (' ', "..|..|..|..|..|..|.."),
    ('_', "."),
];

/// A glyph's rows, bolded.
fn glyph(table: &[(char, &str)], c: char) -> Vec<Vec<bool>> {
    let src = table.iter().find(|g| g.0 == c).map_or(".", |g| g.1);
    src.split('|')
        .map(|row| {
            let cells: Vec<bool> = row.chars().map(|c| c == '#').chain([false]).collect();
            (0..cells.len())
                .map(|i| cells[i] || (i > 0 && cells[i - 1]))
                .collect()
        })
        .collect()
}

type Rect = (f32, f32, f32, f32);

/// One rectangle per horizontal run of filled cells.
fn runs(rows: &[Vec<bool>], ox: f32, oy: f32, p: f32, out: &mut Vec<Rect>) {
    for (y, row) in rows.iter().enumerate() {
        let mut x = 0;
        while x < row.len() {
            if row[x] {
                let s = x;
                while x < row.len() && row[x] {
                    x += 1;
                }
                out.push((ox + s as f32 * p, oy + y as f32 * p, (x - s) as f32 * p, p));
            } else {
                x += 1;
            }
        }
    }
}

struct Line {
    glyphs: Vec<Vec<Vec<bool>>>,
    p: f32,
}
impl Line {
    fn new(text: &str, table: &[(char, &str)], p: f32) -> Self {
        Self {
            glyphs: text.chars().map(|c| glyph(table, c)).collect(),
            p,
        }
    }
    fn ink(&self) -> f32 {
        self.glyphs.iter().map(|g| g[0].len() as f32 * self.p).sum()
    }
    fn height(&self) -> f32 {
        self.glyphs[0].len() as f32 * self.p
    }
    /// Glyphs one `gap` cells apart.
    fn width(&self, gap: f32) -> f32 {
        self.ink() + gap * self.p * (self.glyphs.len() - 1) as f32
    }
    fn draw(&self, ox: f32, oy: f32, gap_px: f32, out: &mut Vec<Rect>) {
        let mut x = ox;
        for g in &self.glyphs {
            runs(g, x, oy, self.p, out);
            x += g[0].len() as f32 * self.p + gap_px;
        }
    }
}

/// The wordmarks' rectangles in design space, with their colours and the x their wipe starts at.
struct Words {
    left: Vec<(Rect, u32)>,
    right: Vec<(Rect, u32)>,
    left_x: f32,
    left_w: f32,
    right_x: f32,
    right_w: f32,
}

fn words() -> Words {
    const Y: f32 = 455.;
    let cn = Line::new("复活企划", &CN, 3.2);
    let bw = cn.width(1.);
    let lx = CUBE.0 - bw / 2.;
    let mut rects = Vec::new();
    cn.draw(lx, Y, cn.p, &mut rects);
    let mut left: Vec<_> = rects.drain(..).map(|r| (r, INK)).collect();
    left.push(((lx, Y + cn.height() + 6., bw, 2.), EMBER));
    let en = Line::new("REKINDLE", &EN, 2.4);
    let gap = (bw - en.ink()) / (en.glyphs.len() - 1) as f32;
    en.draw(lx, Y + cn.height() + 14., gap, &mut rects);
    left.extend(rects.drain(..).map(|r| (r, EMBER)));

    let p2 = 2.76;
    let lines = [("SPACE", SPACE), ("CREATOR", CREATOR), ("EX.", EX)]
        .map(|(s, c)| (Line::new(s, &EN, p2), c));
    let rw = lines.iter().map(|l| l.0.width(1.)).fold(0., f32::max);
    let rx0 = STAFF.0 + rw / 2.;
    let mut right = Vec::new();
    for (i, (l, c)) in lines.iter().enumerate() {
        l.draw(rx0 - l.width(1.), Y + i as f32 * 9. * p2, p2, &mut rects);
        right.extend(rects.drain(..).map(|r| (r, *c)));
    }
    Words {
        left,
        right,
        left_x: lx - 4.,
        left_w: bw + 8.,
        right_x: rx0 - rw - 4.,
        right_w: rw + 8.,
    }
}

// ---------- painting ----------

/// Maps design space to the window: scaled to fit, centred, lifted by the reveal.
#[derive(Clone, Copy)]
struct View {
    k: f32,
    ox: f32,
    oy: f32,
}
impl View {
    fn at(&self, (x, y): P) -> Point<Pixels> {
        point(px(self.ox + x * self.k), px(self.oy + y * self.k))
    }
    fn poly(&self, window: &mut Window, pts: &[P], color: Rgba) {
        if pts.len() < 3 || color.a <= 0. {
            return;
        }
        let pts: Vec<_> = pts.iter().map(|&p| self.at(p)).collect();
        let mut b = PathBuilder::fill();
        b.add_polygon(&pts, true);
        if let Ok(path) = b.build() {
            window.paint_path(path, color);
        }
    }
    fn rect(&self, window: &mut Window, (x, y, w, h): Rect, color: Rgba) {
        if w <= 0. || h <= 0. || color.a <= 0. {
            return;
        }
        let o = self.at((x, y));
        window.paint_quad(fill(
            Bounds::new(o, size(px(w * self.k), px(h * self.k))),
            color,
        ));
    }
    fn stroke(&self, window: &mut Window, pts: &[P], width: f32, color: Rgba) {
        if pts.len() < 2 || color.a <= 0. {
            return;
        }
        let mut b = PathBuilder::stroke(px(width * self.k));
        b.move_to(self.at(pts[0]));
        for &p in &pts[1..] {
            b.line_to(self.at(p));
        }
        if let Ok(path) = b.build() {
            window.paint_path(path, color);
        }
    }
}

fn cube_at((x, y): P) -> P {
    (CUBE.0 + x * CUBE.2, CUBE.1 + y * CUBE.2)
}
fn staff_at((u, v): P) -> P {
    let (sx, sy, s, cu, cv) = STAFF;
    let (x, y) = ((u - cu) * s, (v - cv) * s);
    let k = std::f32::consts::FRAC_1_SQRT_2;
    (sx + (x + y) * k, sy + (-x + y) * k)
}

/// The opening's picture at `t` seconds, `reveal` (0..1) into the reveal: everything but the
/// "for Horizon" line, which the caller sets as text.
pub fn picture(t: f32, reveal: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| paint(window, bounds, t, reveal),
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn paint(window: &mut Window, bounds: Bounds<Pixels>, t: f32, reveal: f32) {
    let (bw, bh) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let k = (bw / 1280.).min(bh / 800.);
    let gone = 1. - ease_out(reveal / 0.6);
    let view = View {
        k,
        ox: f32::from(bounds.origin.x) + bw / 2. - 640. * k,
        oy: f32::from(bounds.origin.y) + bh / 2. - 400. * k - 24. * (1. - gone) * k,
    };
    let a = gone;
    let c = |hex: u32, alpha: f32| rgb(hex, alpha * a);

    // sparks where each mark will stand
    if t < SPARK_END {
        let flick = 0.6 + 0.4 * (t * 60.).sin();
        for (at, start) in [(cube_at((0., 0.)), FACES), (staff_at((0., 0.)), STAFF_AT)] {
            let alpha = flick * (1. - phase(t, start, 0.3));
            view.rect(window, (at.0 - 3., at.1 - 3., 6., 6.), c(CORE, alpha));
        }
    }

    // the block's faces land: left, right, top
    let dirs = [(-COS30, 0.5), (COS30, 0.5), (0., -1.)];
    let faces = faces();
    for (i, (face, colour)) in faces.iter().zip([LEFT, RIGHT, EMBER]).enumerate() {
        let p = ease_back(phase(t, FACES + i as f32 * FACE_STAGGER, FACE_DUR));
        let off = (1. - p) * 40.;
        let pts: Vec<P> = face
            .iter()
            .map(|&(x, y)| cube_at((x + dirs[i].0 * off, y + dirs[i].1 * off)))
            .collect();
        view.poly(window, &pts, c(colour, p * 2.));
    }
    let top = ease_back(phase(t, FACES + 2. * FACE_STAGGER, FACE_DUR));
    let core: Vec<P> = faces[2]
        .iter()
        .map(|&(x, y)| {
            let (cx, cy) = TOP_CENTRE;
            cube_at((
                cx + (x - cx) * 0.52,
                cy + (y - cy) * 0.52 - (1. - top) * 40.,
            ))
        })
        .collect();
    view.poly(
        window,
        &core,
        c(CORE, top * 2. * (0.85 + 0.15 * (t * 3.).sin())),
    );
    let crack = crack();
    let (y0, y1) = crack
        .iter()
        .fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p.1), b.max(p.1)));
    let limit = y0 + (y1 - y0 + 4.) * ease_out(phase(t, CRACK, CRACK_DUR));
    if limit > y0 {
        let shown: Vec<P> = clip(&crack, |p| limit - p.1)
            .into_iter()
            .map(cube_at)
            .collect();
        view.poly(window, &shown, c(EMBER, 1.));
    }

    // the staff's segments snap in from the handle's end
    for (i, &(cu, cv, lu, lv, colour)) in SEGMENTS.iter().enumerate() {
        let p = ease_back(phase(t, STAFF_AT + i as f32 * SEG_STAGGER, SEG_DUR));
        let du = -(1. - p) * 70.;
        let pts: Vec<P> = rrect(cu - lu / 2. + du, cv - lv / 2., lu, lv, 5.)
            .into_iter()
            .map(staff_at)
            .collect();
        view.poly(window, &pts, c(colour, p * 2.));
    }

    // the spark leaps from the block's core to the earth
    let from = cube_at(TOP_CENTRE);
    let to = staff_at((0., -1.5));
    let lp = phase(t, LEAP, LEAP_DUR);
    let le = ease_out(lp);
    let arc = |s: f32| -> P {
        (
            from.0 + (to.0 - from.0) * s,
            from.1 + (to.1 - from.1) * s - (s * std::f32::consts::PI).sin() * 70.,
        )
    };
    if lp > 0. && lp < 1. {
        let trail: Vec<P> = (0..=8)
            .map(|k| arc((le - 0.25 + 0.25 * k as f32 / 8.).max(0.)))
            .collect();
        view.stroke(window, &trail, 3., c(EMBER, 0.7));
        let h = arc(le);
        view.rect(window, (h.0 - 3.5, h.1 - 3.5, 7., 7.), c(CORE, 1.));
    }

    // the earth pops in, then bobs
    let ep = phase(t, EARTH_AT, EARTH_DUR);
    if ep > 0. {
        let es = 0.55 + 0.45 * ease_back(ep);
        let bob = if t > EARTH_AT + EARTH_DUR {
            ((t - EARTH_AT) * 2.2).sin() * 2.5
        } else {
            0.
        };
        let earth = |(u, v): P| staff_at((u * es, (v + 1.5 + bob) * es - 1.5));
        let ea = clamp01(ep * 3.);
        let (u0, u1, v0, v1) = EARTH;
        let body: Vec<P> = rrect(u0, v0, u1 - u0, v1 - v0, 8.)
            .into_iter()
            .map(earth)
            .collect();
        view.poly(window, &body, c(BLUE, ea));
        let inside = |pts: Vec<P>| -> Vec<P> {
            let pts = clip(&pts, |p| p.1 - v0);
            let pts = clip(&pts, |p| v1 - p.1);
            let pts = clip(&pts, |p| p.0 - u0);
            clip(&pts, |p| u1 - p.0).into_iter().map(earth).collect()
        };
        let land = vec![
            (-16.4, -66.3),
            (43.6, -66.3),
            (43.6, 13.7),
            (-24.4, 13.7),
            (-24.4, -26.3),
            (-16.4, -26.3),
        ];
        view.poly(window, &inside(land), c(GREEN, ea));
        view.poly(
            window,
            &inside(rrect(-36.4, 33.7, 36., 28., 6.)),
            c(GREEN, ea),
        );
        for (x, y, w, h, r) in [
            (-30., -70., 14., 40., 7.),
            (-42., -8., 8., 36., 4.),
            (10., -38., 10., 42., 4.),
            (22., -32., 12., 50., 4.),
            (10., -20., 24., 8., 2.),
            (4., 52., 8., 8., 4.),
        ] {
            view.poly(window, &inside(rrect(x, y, w, h, r)), c(MARK, ea));
        }
    }

    // the wordmarks wipe in from the left, the × between them fades in
    let wp = ease_out(phase(t, WORDS, WORDS_DUR));
    if wp > 0. {
        let w = words();
        for (rects, x0, width) in [
            (&w.left, w.left_x, w.left_w),
            (&w.right, w.right_x, w.right_w),
        ] {
            let edge = x0 + width * wp;
            for &((x, y, rw, rh), colour) in rects {
                view.rect(window, (x, y, rw.min(edge - x), rh), c(colour, 1.));
            }
        }
        for line in [[(633., 323.), (647., 337.)], [(647., 323.), (633., 337.)]] {
            view.stroke(window, &line, 2., c(MUTED, wp));
        }
    }

    // the loading line
    let fp = ease_out(phase(t, FOOT, FOOT_DUR));
    if fp > 0. {
        view.rect(window, (540., 590., 200., 2.), c(TRACK, fp));
        let done = if reveal > 0. {
            1.
        } else {
            (t / crate::OPENING_MAX.as_secs_f32()).min(1.) * 0.92
        };
        view.rect(window, (540., 590., 200. * done, 2.), c(EMBER, fp));
    }

    // embers rising from the core while it holds
    let hold = crate::OPENING_HOLD.as_secs_f32();
    if t > hold - 0.4 {
        for i in 0..10 {
            let fi = i as f32;
            let born = hold - 0.4 + fi * 0.22 + rng(fi) * 0.1;
            if t < born {
                continue;
            }
            let age = (t - born) % 2.2;
            let life = age / 1.4;
            if life > 1. {
                continue;
            }
            let (x, y) = cube_at((TOP_CENTRE.0 + (rng(fi + 9.) - 0.5) * 60., TOP_CENTRE.1));
            let colour = if i % 2 == 1 { EMBER } else { CORE };
            view.rect(
                window,
                (x + (age * 3. + fi).sin() * 4., y - life * 70., 3., 3.),
                c(colour, (1. - life) * 0.8),
            );
        }
    }
}

/// How visible the foot line is at `t`.
pub fn foot_opacity(t: f32) -> f32 {
    ease_out(phase(t, FOOT, FOOT_DUR))
}

// ---------- sound ----------

/// When each vanilla sound plays, by the opening's clock: (seconds, sound file, pitch, volume).
pub fn cues() -> Vec<(f32, &'static str, f32, f32)> {
    let mut cues = vec![(0.02, "fire/ignite", 1.0, 0.6)];
    for i in 0..SEGMENTS.len() {
        let file = [
            "block/end_portal/eyeplace1",
            "block/end_portal/eyeplace2",
            "block/end_portal/eyeplace3",
        ][i % 3];
        cues.push((
            STAFF_AT + i as f32 * SEG_STAGGER + SEG_DUR * 0.7,
            file,
            0.9 * 1.07f32.powi(i as i32),
            0.45,
        ));
    }
    cues.push((
        FACES + 2. * FACE_STAGGER + FACE_DUR * 0.6,
        "random/anvil_land",
        1.0,
        0.3,
    ));
    cues.push((EARTH_AT, "block/respawn_anchor/charge1", 1.0, 0.7));
    cues
}
/// The sound the reveal starts with.
pub const REVEAL_SOUND: (&str, f32, f32) = ("block/respawn_anchor/set_spawn1", 1.0, 0.6);
