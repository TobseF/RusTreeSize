//! Colors and themes. Each top-level group gets a base color of the theme,
//! deeper levels become lighter/paler. The active theme is global (one UI).

use eframe::egui::{self, ecolor::Hsva, Color32, Stroke};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

pub struct Theme {
    pub id: &'static str,
    pub name: &'static str,
    pub dark: bool,
    /// background of the drawing areas
    pub bg: Color32,
    /// panels and windows
    pub panel: Color32,
    /// summarized "smaller items"
    pub rest: Color32,
    /// selection, highlight
    pub accent: Color32,
    /// filled part of bars
    pub bar: Color32,
    /// background of bars
    pub track: Color32,
    pub text: Color32,
    pub weak: Color32,
    /// status messages
    pub info: Color32,
    pub warn: Color32,
    pub danger: Color32,
    /// base colors for groups, order = size rank
    pub colors: [Color32; 12],
}

const fn c(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

pub static THEMES: [Theme; 7] = [
    Theme {
        id: "hazelnut",
        name: "Hazelnut",
        dark: true,
        bg: c(24, 22, 34),
        panel: c(34, 31, 48),
        rest: c(40, 38, 52),
        accent: c(139, 108, 239),
        bar: c(95, 110, 210),
        track: c(52, 49, 66),
        text: c(228, 224, 240),
        weak: c(150, 145, 168),
        info: c(190, 220, 255),
        warn: c(240, 200, 120),
        danger: c(240, 140, 120),
        colors: [
            c(178, 68, 114), c(178, 68, 171), c(130, 68, 178), c(73, 68, 178), c(68, 119, 178), c(68, 175, 178),
            c(68, 178, 125), c(68, 178, 69), c(123, 178, 68), c(178, 177, 68), c(178, 121, 68), c(178, 68, 71),
        ],
    },
    Theme {
        id: "midnight",
        name: "Midnight Neon",
        dark: true,
        bg: c(8, 10, 20),
        panel: c(14, 17, 32),
        rest: c(26, 30, 48),
        accent: c(0, 229, 255),
        bar: c(176, 38, 255),
        track: c(32, 36, 58),
        text: c(225, 235, 255),
        weak: c(120, 135, 170),
        info: c(120, 240, 255),
        warn: c(255, 230, 0),
        danger: c(255, 70, 110),
        colors: [
            c(255, 43, 214), c(0, 229, 255), c(255, 230, 0), c(57, 255, 20), c(176, 38, 255), c(255, 107, 0),
            c(0, 255, 163), c(255, 56, 96), c(61, 123, 255), c(220, 255, 60), c(255, 150, 230), c(0, 170, 255),
        ],
    },
    Theme {
        id: "forest",
        name: "Autumn Forest",
        dark: true,
        bg: c(18, 24, 18),
        panel: c(27, 35, 27),
        rest: c(36, 44, 34),
        accent: c(214, 132, 58),
        bar: c(120, 150, 70),
        track: c(46, 56, 44),
        text: c(232, 228, 210),
        weak: c(150, 156, 132),
        info: c(230, 205, 140),
        warn: c(232, 178, 70),
        danger: c(218, 104, 74),
        colors: [
            c(196, 98, 45), c(214, 160, 60), c(120, 150, 70), c(160, 82, 45), c(90, 128, 80), c(205, 133, 63),
            c(150, 160, 60), c(139, 69, 50), c(184, 134, 11), c(107, 142, 35), c(170, 110, 80), c(80, 110, 60),
        ],
    },
    Theme {
        id: "dracula",
        name: "Dracula",
        dark: true,
        bg: c(33, 34, 44),
        panel: c(40, 42, 54),
        rest: c(54, 56, 72),
        accent: c(189, 147, 249),
        bar: c(98, 114, 164),
        track: c(60, 62, 80),
        text: c(248, 248, 242),
        weak: c(140, 148, 190),
        info: c(139, 233, 253),
        warn: c(241, 250, 140),
        danger: c(255, 85, 85),
        colors: [
            c(255, 121, 198), c(189, 147, 249), c(139, 233, 253), c(80, 250, 123), c(241, 250, 140), c(255, 184, 108),
            c(255, 85, 85), c(98, 114, 164), c(255, 160, 220), c(150, 120, 240), c(100, 210, 200), c(200, 230, 110),
        ],
    },
    Theme {
        id: "nordic",
        name: "Nordic",
        dark: true,
        bg: c(36, 41, 51),
        panel: c(46, 52, 64),
        rest: c(59, 66, 82),
        accent: c(136, 192, 208),
        bar: c(94, 129, 172),
        track: c(67, 76, 94),
        text: c(236, 239, 244),
        weak: c(150, 160, 180),
        info: c(143, 188, 187),
        warn: c(235, 203, 139),
        danger: c(191, 97, 106),
        colors: [
            c(191, 97, 106), c(208, 135, 112), c(235, 203, 139), c(163, 190, 140), c(180, 142, 173), c(136, 192, 208),
            c(129, 161, 193), c(94, 129, 172), c(143, 188, 187), c(200, 160, 130), c(150, 120, 160), c(110, 150, 120),
        ],
    },
    Theme {
        id: "sunset",
        name: "Sunset",
        dark: true,
        bg: c(32, 14, 24),
        panel: c(43, 20, 32),
        rest: c(56, 30, 44),
        accent: c(255, 126, 103),
        bar: c(214, 84, 130),
        track: c(66, 36, 52),
        text: c(255, 236, 228),
        weak: c(190, 150, 160),
        info: c(255, 202, 150),
        warn: c(254, 202, 87),
        danger: c(255, 90, 90),
        colors: [
            c(255, 107, 107), c(255, 159, 67), c(254, 202, 87), c(255, 126, 179), c(197, 108, 240), c(255, 77, 109),
            c(248, 165, 194), c(225, 112, 85), c(255, 190, 118), c(160, 90, 200), c(240, 140, 160), c(255, 140, 90),
        ],
    },
    Theme {
        id: "paper",
        name: "Paper",
        dark: false,
        bg: c(246, 242, 234),
        panel: c(236, 231, 220),
        rest: c(214, 208, 196),
        accent: c(80, 110, 200),
        bar: c(90, 130, 200),
        track: c(220, 214, 202),
        text: c(40, 38, 46),
        weak: c(110, 104, 112),
        info: c(40, 90, 170),
        warn: c(170, 110, 0),
        danger: c(190, 50, 40),
        colors: [
            c(214, 96, 77), c(230, 160, 60), c(196, 186, 70), c(100, 170, 90), c(60, 160, 160), c(70, 130, 200),
            c(130, 100, 190), c(200, 90, 150), c(150, 120, 80), c(90, 150, 120), c(180, 120, 60), c(110, 110, 170),
        ],
    },
];

static CUR: AtomicUsize = AtomicUsize::new(0);
static HATCH: AtomicBool = AtomicBool::new(true);

pub fn theme() -> &'static Theme {
    &THEMES[CUR.load(Relaxed).min(THEMES.len() - 1)]
}

pub fn set_theme(id: &str) {
    CUR.store(THEMES.iter().position(|t| t.id == id).unwrap_or(0), Relaxed);
}

pub fn hatch_hidden() -> bool {
    HATCH.load(Relaxed)
}

pub fn set_hatch_hidden(on: bool) {
    HATCH.store(on, Relaxed);
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t)
}

/// Applies the active theme to egui
pub fn apply(ctx: &egui::Context) {
    let t = theme();
    let mut v = if t.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.panel_fill = t.panel;
    v.window_fill = t.panel;
    v.extreme_bg_color = t.bg;
    v.faint_bg_color = mix(t.panel, t.text, 0.04);
    v.code_bg_color = t.bg;
    v.hyperlink_color = t.accent;
    v.warn_fg_color = t.warn;
    v.error_fg_color = t.danger;
    v.selection.bg_fill = mix(t.panel, t.accent, 0.55);
    v.selection.stroke = Stroke::new(1.0, t.text);
    v.window_stroke = Stroke::new(1.0, mix(t.panel, t.text, 0.15));
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = t.panel;
    w.noninteractive.weak_bg_fill = t.panel;
    w.noninteractive.bg_stroke = Stroke::new(1.0, mix(t.panel, t.text, 0.14));
    w.noninteractive.fg_stroke = Stroke::new(1.0, t.text);
    for (st, k) in [(&mut w.inactive, 0.08), (&mut w.hovered, 0.16), (&mut w.active, 0.24), (&mut w.open, 0.12)] {
        let fill = mix(t.panel, t.text, k);
        st.bg_fill = fill;
        st.weak_bg_fill = fill;
        st.fg_stroke = Stroke::new(1.0, t.text);
    }
    w.hovered.bg_stroke = Stroke::new(1.0, mix(t.panel, t.accent, 0.6));
    w.active.bg_stroke = Stroke::new(1.0, t.accent);
    ctx.set_visuals(v);
}

pub fn bg() -> Color32 {
    theme().bg
}

pub fn panel() -> Color32 {
    theme().panel
}

pub fn rest() -> Color32 {
    theme().rest
}

/// Base color (as index) for the i-th of n siblings
pub fn hue_for(i: usize, _n: usize) -> f32 {
    i as f32
}

fn base(t: &Theme, h: f32) -> Hsva {
    let cols = &t.colors;
    Hsva::from(cols[(h.max(0.0) as usize) % cols.len()])
}

/// Tiles: lighter and paler with depth
pub fn tile(hue: f32, depth: u32, is_dir: bool) -> Color32 {
    let b = base(theme(), hue);
    let d = depth.min(10) as f32;
    let (s, v) = if is_dir {
        (b.s * (1.0 - d * 0.048), b.v + d * 0.022)
    } else {
        (b.s * 0.68 * (1.0 - d * 0.048), (b.v + 0.18).min(0.97) + d * 0.008)
    };
    Hsva::new(b.h, s.clamp(0.12, 1.0), v.clamp(0.0, 1.0), 1.0).into()
}

/// Color of the file type with this rank by size, 0 = largest.
/// After the colors of the theme come darker variants of them, and then no own colors anymore.
pub fn type_color(rank: usize) -> Color32 {
    let t = theme();
    let n = t.colors.len();
    match rank / n {
        0 => t.colors[rank],
        1 => mix(t.colors[rank - n], Color32::BLACK, 0.42),
        _ => other_type(),
    }
}

/// Files without a type of their own; lighter than the summarized small entries
pub fn other_type() -> Color32 {
    let t = theme();
    mix(t.rest, t.text, 0.25)
}

/// Folders while the colors stand for file types
pub fn neutral_folder(depth: u32) -> Color32 {
    let t = theme();
    mix(t.panel, t.text, 0.05 + 0.015 * depth.min(8) as f32)
}

/// Sunburst: ring depth makes the color lighter
pub fn ring(hue: f32, depth: u32, is_dir: bool) -> Color32 {
    ring_in(theme(), hue, depth, is_dir)
}

/// like `ring`, but for a specific theme (preview)
pub fn ring_in(t: &Theme, hue: f32, depth: u32, is_dir: bool) -> Color32 {
    let b = base(t, hue);
    let d = depth.min(10) as f32;
    let (s, v) = if is_dir {
        (b.s * 1.1 * (1.0 - d * 0.06), b.v + 0.08 + d * 0.022)
    } else {
        (b.s * 0.61, b.v + 0.22)
    };
    Hsva::new(b.h, s.clamp(0.12, 1.0), v.clamp(0.0, 1.0), 1.0).into()
}

/// Outline for hover/highlight on tiles
pub fn outline() -> Color32 {
    if theme().dark {
        Color32::WHITE
    } else {
        Color32::from_rgb(30, 28, 40)
    }
}

/// Readable text color on a background
pub fn text_on(c: Color32) -> Color32 {
    let l = 0.299 * c.r() as f32 + 0.587 * c.g() as f32 + 0.114 * c.b() as f32;
    if l > 140.0 {
        Color32::from_rgb(25, 22, 35)
    } else {
        Color32::from_rgb(235, 232, 245)
    }
}

/// Hatch color on an area: only slightly lighter or darker than the area itself
pub fn hatch_on(c: Color32) -> Color32 {
    let l = 0.299 * c.r() as f32 + 0.587 * c.g() as f32 + 0.114 * c.b() as f32;
    if l > 150.0 {
        c.lerp_to_gamma(Color32::BLACK, 0.10)
    } else {
        c.lerp_to_gamma(Color32::WHITE, 0.13)
    }
}

/// Stripe spacing (period) and width of one stripe in px
pub const HATCH_PERIOD: f32 = 16.0;
pub const HATCH_BAND: f32 = 7.0;

/// Wide diagonal stripes (bottom left to top right) in a rectangle.
/// Aligned to the screen so that they continue across tile borders.
pub fn hatch_rect(p: &egui::Painter, r: egui::Rect, color: Color32) {
    if r.width() < 3.0 || r.height() < 3.0 {
        return;
    }
    let p = p.with_clip_rect(r.intersect(p.clip_rect()));
    // stripe = area between the lines x + y = k and x + y = k + width (measured in x)
    let mut k = ((r.min.x + r.min.y) / HATCH_PERIOD).floor() * HATCH_PERIOD;
    let (y0, y1) = (r.min.y - 1.0, r.max.y + 1.0);
    while k < r.max.x + r.max.y {
        let pts = vec![
            egui::pos2(k - y1, y1),
            egui::pos2(k - y1 + HATCH_BAND, y1),
            egui::pos2(k - y0 + HATCH_BAND, y0),
            egui::pos2(k - y0, y0),
        ];
        p.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
        k += HATCH_PERIOD;
    }
}
