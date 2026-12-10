//! Симуляции «залипалок»: частицы, физика и отрисовка сцен.

use super::render::Renderer;
use std::collections::HashMap;

pub const DW: f32 = 1080.0;
pub const DH: f32 = 1920.0;
pub const CX: f32 = 540.0;
pub const CY: f32 = 980.0;
pub const SQUARE_VIEW_SIZE: f32 = DW;
pub const SQUARE_VIEW_TOP: f32 = CY - SQUARE_VIEW_SIZE * 0.5;
const TAU: f32 = std::f32::consts::TAU;
/// Внутренний и внешний радиусы колец сцены 2.
const COIL_RI: f32 = 90.0;
const COIL_RO: f32 = 470.0;
/// Размер шарика сцены 2 фиксирован — как у шарика сцены 1.
pub const COIL_BALL_R: f32 = 20.0;
/// Невидимая граница за внешним кольцом: шарик может выйти через прорезь
/// и вернуться обратно, но не улетает из сцены.
const COIL_WALL: f32 = 520.0;
/// Длина дуги прорези: от внутреннего кольца к внешнему она растёт.
const COIL_GAP_INNER: f32 = 150.0;
const COIL_GAP_OUTER: f32 = 260.0;
/// Базовая угловая скорость колец (умножается на параметр «Вращение»).
const COIL_SPIN: f32 = 2.0;
const COIL_RING_TH: f32 = 2.3;
/// Минимальная скорость отскока шарика от кольца (как от стенки в сцене 1).
const COIL_MIN_BOUNCE: f32 = 820.0;
const COIL_MAX_SPEED: f32 = 1500.0;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Dome,
    Coil,
}

impl Kind {
    pub fn key(self) -> &'static str {
        match self {
            Kind::Dome => "dome",
            Kind::Coil => "coil",
        }
    }
    pub fn from_key(s: &str) -> Option<Kind> {
        match s.to_lowercase().as_str() {
            "dome" | "купол" | "сцена 1" => Some(Kind::Dome),
            "coil" | "rings" | "сцена 2" => Some(Kind::Coil),
            _ => None,
        }
    }
    pub fn count_range(self) -> (u32, u32) {
        match self {
            Kind::Dome => (100, 6000),
            Kind::Coil => (10, 30),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    pub count: u32,
    pub size: f32,
    pub gravity: f32,
    pub bounce: f32,
    pub speed: f32,
    pub swirl: f32,
    /// Масштаб прорезей колец сцены 2: 1.0 — обычный размер, 0.5 — вдвое меньше.
    pub gap: f32,
    pub trail: f32,
    pub restart_secs: u32,
}

impl Params {
    pub fn defaults(kind: Kind) -> Self {
        match kind {
            Kind::Dome => Params {
                count: 4800,
                size: 5.8,
                gravity: 650.0,
                bounce: 0.92,
                speed: 1.0,
                swirl: 0.0,
                gap: 1.0,
                trail: 0.0,
                restart_secs: 60,
            },
            Kind::Coil => Params {
                count: 10,
                size: 20.0,
                gravity: 650.0,
                bounce: 0.92,
                speed: 1.0,
                swirl: 0.65,
                gap: 1.0,
                trail: 0.0,
                restart_secs: 60,
            },
        }
    }
}

// ---------------------------------------------------------------------------
// Палитры
// ---------------------------------------------------------------------------

pub const PALETTE_NAMES: [&str; 6] = ["Кислота", "Матрица", "Неон", "Радуга", "Магма", "Изумруд"];

const STOPS: [&[(f32, [f32; 3])]; 6] = [
    &[
        (0.00, [1.00, 0.16, 0.34]),
        (0.22, [1.00, 0.48, 0.10]),
        (0.42, [1.00, 0.86, 0.14]),
        (0.62, [0.55, 1.00, 0.24]),
        (0.82, [0.18, 0.94, 1.00]),
        (1.00, [0.56, 0.42, 1.00]),
    ],
    &[
        (0.00, [0.02, 0.14, 0.05]),
        (0.35, [0.10, 0.62, 0.20]),
        (0.70, [0.45, 1.00, 0.32]),
        (1.00, [0.88, 1.00, 0.58]),
    ],
    &[
        (0.00, [0.62, 1.00, 0.22]),
        (0.28, [0.28, 1.00, 0.60]),
        (0.52, [0.18, 0.88, 1.00]),
        (0.76, [0.52, 0.42, 1.00]),
        (1.00, [1.00, 0.46, 0.88]),
    ],
    &[
        (0.00, [1.00, 0.16, 0.28]),
        (0.17, [1.00, 0.62, 0.10]),
        (0.33, [0.88, 1.00, 0.14]),
        (0.50, [0.20, 1.00, 0.48]),
        (0.67, [0.20, 0.78, 1.00]),
        (0.83, [0.64, 0.30, 1.00]),
        (1.00, [1.00, 0.16, 0.28]),
    ],
    &[
        (0.00, [0.12, 0.02, 0.00]),
        (0.30, [0.90, 0.16, 0.02]),
        (0.56, [1.00, 0.46, 0.04]),
        (0.80, [1.00, 0.78, 0.18]),
        (1.00, [1.00, 0.96, 0.70]),
    ],
    &[
        (0.00, [0.00, 0.50, 0.32]),
        (0.34, [0.00, 1.00, 0.60]),
        (0.70, [0.52, 1.00, 0.74]),
        (1.00, [0.84, 1.00, 0.92]),
    ],
];

pub fn palette_color(id: usize, t: f32) -> [f32; 3] {
    let stops = STOPS[id.min(STOPS.len() - 1)];
    let t = t.rem_euclid(1.0);
    let mut i = 0;
    while i + 1 < stops.len() && t > stops[i + 1].0 {
        i += 1;
    }
    let (t0, c0) = stops[i];
    let (t1, c1) = stops[(i + 1).min(stops.len() - 1)];
    let k = if t1 > t0 {
        ((t - t0) / (t1 - t0)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    [
        c0[0] + (c1[0] - c0[0]) * k,
        c0[1] + (c1[1] - c0[1]) * k,
        c0[2] + (c1[2] - c0[2]) * k,
    ]
}

pub fn palette_tint(id: usize) -> [f32; 3] {
    match id {
        0 => [0.42, 0.85, 0.42],
        1 => [0.20, 0.75, 0.28],
        2 => [0.35, 0.70, 0.90],
        3 => [0.60, 0.55, 0.85],
        4 => [0.85, 0.35, 0.15],
        5 => [0.20, 0.80, 0.60],
        _ => [0.4, 0.7, 0.4],
    }
}

pub fn background_tint(kind: Kind, palette: usize) -> [f32; 3] {
    match kind {
        Kind::Dome => palette_tint(palette),
        Kind::Coil => [0.0; 3],
    }
}

// ---------------------------------------------------------------------------
// Генератор случайных чисел (детерминированный)
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }
    pub fn f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }
    pub fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.f32()
    }
}

// ---------------------------------------------------------------------------
// Частицы и сцена
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
pub struct Part {
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    pub r: f32,
    pub cr: f32,
    pub cg: f32,
    pub cb: f32,
    /// Служебный параметр сцены (угол / фаза).
    pub u: f32,
    /// Служебный параметр сцены (радиус / скорость).
    pub ring: f32,
}

impl Part {
    fn color(&self) -> [f32; 3] {
        [self.cr, self.cg, self.cb]
    }
}

#[derive(Clone, Copy, Default)]
pub struct Seg {
    pub ax: f32,
    pub ay: f32,
    pub bx: f32,
    pub by: f32,
    pub th: f32,
}

#[derive(Clone, Default)]
pub struct Ring {
    pub rad: f32,
    pub th: f32,
    pub omega: f32,
    pub ang: f32,
    pub gaps: Vec<(f32, f32)>, // (центр, половина ширины) в радианах
}

#[derive(Clone, Default)]
pub struct Extra {
    pub ro: f32,
    pub ri: f32,
    pub segs: Vec<Seg>,
    pub rings: Vec<Ring>,
    pub pad: [f32; 4],
    pub top: f32,
    pub bottom: f32,
    /// Количество колец/полос для аналитически рисуемых сцен.
    pub rings_n: usize,
}

#[derive(Clone)]
pub struct Sim {
    pub kind: Kind,
    pub p: Params,
    pub palette: usize,
    pub t: f32,
    pub parts: Vec<Part>,
    pub core: Option<Part>,
    pub extra: Extra,
    pub base_count: usize,
    pub hero_held: bool,
    pub hero_target: (f32, f32),
    pub hero_vel: (f32, f32),
    pub fade: f32,
    fade_dir: i8,
    restart_elapsed: f32,
    spawned_parts: usize,
    rng: Rng,
}

impl Sim {
    pub fn new(kind: Kind, p: Params, palette: usize, cap: Option<usize>) -> Self {
        let seed = 0x9E37_79B9_7F4A_7C15u64 ^ (kind as u64).wrapping_mul(0xD1B5_4A32_D192_ED03);
        Self::with_seed(kind, p, palette, cap, seed)
    }

    /// Сцена с явным зерном: одно и то же зерно даёт одинаковую анимацию,
    /// разные зёрна — разные проигрывания одного пресета.
    pub fn with_seed(kind: Kind, p: Params, palette: usize, cap: Option<usize>, seed: u64) -> Self {
        let mut sim = Sim {
            kind,
            p,
            palette,
            t: 0.0,
            parts: Vec::new(),
            core: None,
            extra: Extra::default(),
            base_count: 0,
            hero_held: false,
            hero_target: (CX, CY),
            hero_vel: (0.0, 0.0),
            fade: 1.0,
            fade_dir: 0,
            restart_elapsed: 0.0,
            spawned_parts: 0,
            rng: Rng::new(seed),
        };
        sim.rebuild(cap);
        sim
    }

    pub fn rebuild(&mut self, cap: Option<usize>) {
        self.parts.clear();
        self.core = None;
        self.t = 0.0;
        self.restart_elapsed = 0.0;
        self.spawned_parts = 0;
        self.hero_held = false;
        self.hero_vel = (0.0, 0.0);
        self.extra = Extra::default();
        match self.kind {
            Kind::Dome => self.build_dome(cap),
            Kind::Coil => self.build_coil(cap),
        }
    }

    pub fn release_hero(&mut self) {
        self.hero_held = false;
        if let Some(h) = &mut self.core {
            h.vx = self.hero_vel.0.clamp(-2600.0, 2600.0);
            h.vy = self.hero_vel.1.clamp(-2600.0, 2600.0);
        }
    }

    /// Плавное появление сцены из чёрного (после склейки повторов).
    pub fn begin_fade_in(&mut self) {
        self.fade = 0.0;
        self.fade_dir = 1;
    }

    /// Плавное затухание сцены в чёрный перед склейкой со следующим повтором.
    pub fn begin_fade_out(&mut self) {
        if self.fade > 0.0 {
            self.fade_dir = -1;
        }
    }

    pub fn grab_hero(&mut self, x: f32, y: f32, vx: f32, vy: f32) {
        self.hero_held = true;
        self.hero_target = (x, y);
        self.hero_vel = (vx, vy);
    }

    pub fn n(&self, cap: Option<usize>) -> usize {
        (self.p.count as usize)
            .max(1)
            .min(cap.unwrap_or(usize::MAX))
    }

    fn color_at(&mut self, t: f32) -> [f32; 3] {
        palette_color(self.palette, t)
    }

    // --- построение сцен -------------------------------------------------

    fn build_dome(&mut self, cap: Option<usize>) {
        let ro = 470.0;
        let ri = 0.0;
        self.extra.ro = ro;
        self.extra.ri = ri;
        let n = self.n(cap);
        self.base_count = n;
        let r = self.p.size;
        let r0 = r + 1.0;
        let r1 = ro - r - 2.0;
        for i in 0..n {
            let u = (i as f32 + 0.5) / n as f32;
            let a = i as f32 * 2.399_963 + self.rng.range(0.0, 0.15);
            let rr = (r0 * r0 + u * (r1 * r1 - r0 * r0)).sqrt();
            let x = CX + rr * a.cos();
            let y = CY + rr * a.sin();
            let t = 0.02 + (rr / ro) * 0.92 + (a / TAU) * 0.03;
            let c = self.color_at(t);
            self.parts.push(Part {
                x,
                y,
                vx: 0.0,
                vy: 0.0,
                r,
                cr: c[0],
                cg: c[1],
                cb: c[2],
                u: a,
                ring: rr,
            });
        }
        // белый шарик, который падает сверху, скачет по чаше и выедает шарики
        let hr = 20.0;
        self.core = Some(Part {
            x: CX,
            y: CY - ro * 0.55,
            vx: self.rng.range(60.0, 90.0),
            vy: 0.0,
            r: hr,
            cr: 1.0,
            cg: 1.0,
            cb: 1.0,
            u: 0.0,
            ring: 0.0,
        });
        // осаживаем шарики, чтобы сразу получить плотную упаковку
        let iters = if n > 4000 {
            120
        } else if n > 2200 {
            70
        } else {
            55
        };
        for _ in 0..iters {
            self.resolve_pairs(0.0);
            self.contain_dome();
        }
        for p in &mut self.parts {
            p.vx = 0.0;
            p.vy = 0.0;
        }
        // убираем шарики, которые оказались под белым с самого начала
        if let Some(h) = self.core {
            let eat = h.r * 1.5;
            self.parts.retain(|q| {
                let dx = q.x - h.x;
                let dy = q.y - h.y;
                let reach = eat + q.r;
                dx * dx + dy * dy > reach * reach
            });
        }
    }

    fn build_coil(&mut self, cap: Option<usize>) {
        let n = self.n(cap);
        self.base_count = n;
        self.extra.ro = COIL_WALL;
        self.extra.ri = COIL_RI;
        // Все прорези изначально смотрят вверх (в экранных координатах
        // верх — это -PI/2), но кольца вращаются с разной скоростью,
        // поэтому прорези постепенно расходятся.
        let ang0 = -std::f32::consts::FRAC_PI_2;
        let base_omega = self.p.swirl * COIL_SPIN;
        let gap_scale = self.p.gap.clamp(0.5, 1.0);
        for i in 0..n {
            let t = if n > 1 {
                i as f32 / (n - 1) as f32
            } else {
                0.5
            };
            let rad = COIL_RI + (COIL_RO - COIL_RI) * t;
            // Внутреннее кольцо вращается ровно в 5 раз быстрее внешнего.
            let omega = base_omega * (5.0 - 4.0 * t);
            // Прорезь растёт от внутреннего кольца к внешнему.
            let gap_px = (COIL_GAP_INNER + (COIL_GAP_OUTER - COIL_GAP_INNER) * t) * gap_scale;
            let gap_half = (gap_px * 0.5 / rad).min(1.2);
            self.extra.rings.push(Ring {
                rad,
                th: COIL_RING_TH,
                omega,
                ang: ang0,
                gaps: vec![(0.0, gap_half)],
            });
        }

        // Полностью белый шарик — как в сцене 1. Появляется в центре
        // и падает вниз, как шарик в первой сцене.
        self.core = Some(Part {
            x: CX,
            y: CY,
            vx: self.rng.range(60.0, 90.0),
            vy: 0.0,
            r: COIL_BALL_R,
            cr: 1.0,
            cg: 1.0,
            cb: 1.0,
            u: 0.0,
            ring: 0.0,
        });
    }

    fn build_shaft(&mut self, cap: Option<usize>) {
        let top = 160.0;
        let bottom = 1700.0;
        let half = 252.0;
        let depth = 118.0;
        let steps = 9;
        self.extra.top = top;
        self.extra.bottom = bottom;
        self.extra.pad = [CX - 64.0, bottom - 12.0, 128.0, 10.0];
        let mut left = Vec::new();
        let mut right = Vec::new();
        for k in 0..=steps {
            let y = top + (bottom - top) * k as f32 / steps as f32;
            let l_in = if k % 2 == 0 { depth } else { 0.0 };
            let r_in = if k % 2 == 1 { depth } else { 0.0 };
            left.push((CX - half + l_in, y));
            right.push((CX + half - r_in, y));
        }
        let mut segs = Vec::new();
        for pts in [&left, &right] {
            for i in 0..pts.len() - 1 {
                let (ax, ay) = pts[i];
                let (bx, by) = pts[i + 1];
                segs.push(Seg {
                    ax,
                    ay,
                    bx,
                    by,
                    th: 7.0,
                });
            }
        }
        self.extra.segs = segs;

        let n = self.n(cap);
        let r = self.p.size;
        for i in 0..n {
            let x = CX + self.rng.range(-90.0, 90.0);
            let y = top + self.rng.range(0.0, bottom - top - 120.0);
            let t = (y - top) / (bottom - top) * 0.8 + i as f32 * 0.002;
            let c = self.color_at(t);
            self.parts.push(Part {
                x,
                y,
                vx: self.rng.range(-180.0, 180.0),
                vy: self.rng.range(0.0, 120.0),
                r,
                cr: c[0],
                cg: c[1],
                cb: c[2],
                u: 0.0,
                ring: self.rng.range(0.6, 1.4),
            });
        }
    }

    fn build_rings(&mut self, cap: Option<usize>) {
        let ro = 470.0;
        self.extra.ro = ro;
        self.extra.ri = 0.0;
        let sw = if self.p.swirl.abs() < 0.05 {
            0.05
        } else {
            self.p.swirl
        };
        self.extra.rings = vec![
            Ring {
                rad: 172.0,
                th: 8.0,
                omega: 0.85 * sw,
                ang: 0.4,
                gaps: vec![(0.25, 0.34), (3.45, 0.30)],
            },
            Ring {
                rad: 278.0,
                th: 8.0,
                omega: -1.15 * sw,
                ang: 2.1,
                gaps: vec![(1.30, 0.30), (4.55, 0.34)],
            },
            Ring {
                rad: 382.0,
                th: 8.0,
                omega: 1.55 * sw,
                ang: 4.2,
                gaps: vec![(0.80, 0.32), (3.90, 0.28)],
            },
        ];
        let n = self.n(cap);
        let r = self.p.size;
        for i in 0..n {
            let a = self.rng.range(0.0, TAU);
            let rr = self.rng.range(40.0, 430.0);
            let t = i as f32 / n as f32 * 0.95;
            let c = self.color_at(t);
            self.parts.push(Part {
                x: CX + rr * a.cos(),
                y: CY + rr * a.sin(),
                vx: self.rng.range(-140.0, 140.0),
                vy: self.rng.range(-140.0, 140.0),
                r,
                cr: c[0],
                cg: c[1],
                cb: c[2],
                u: 0.0,
                ring: 0.0,
            });
        }
    }

    fn build_pulse(&mut self, cap: Option<usize>) {
        let n = self.n(cap);
        // кольца рисуются аналитически, число частиц задаёт «плотность» сцены
        self.extra.ro = 470.0;
        self.extra.rings_n = (n / 110).max(4).min(9);
    }

    fn build_vortex(&mut self, cap: Option<usize>) {
        let n = self.n(cap);
        self.extra.ro = 470.0;
        self.extra.rings_n = (18 + n / 100).min(48);
        let dust = (n / 9).clamp(40, 260);
        for _ in 0..dust {
            let rr = self.rng.range(75.0, 465.0);
            let a = self.rng.range(0.0, TAU);
            let c = palette_color(self.palette, self.rng.range(0.35, 0.95));
            self.parts.push(Part {
                x: CX + rr * a.cos(),
                y: CY + rr * a.sin(),
                vx: 0.0,
                vy: 0.0,
                r: self.rng.range(1.0, 2.4),
                cr: c[0],
                cg: c[1],
                cb: c[2],
                u: a,
                ring: rr,
            });
        }
    }

    fn build_orbits(&mut self, cap: Option<usize>) {
        let n = self.n(cap);
        self.extra.ro = 470.0;
        let r = self.p.size;
        for i in 0..n {
            let u = self.rng.range(0.0, TAU);
            let sp = self.rng.range(0.65, 1.35);
            let t = u / TAU;
            let c = self.color_at(t);
            self.parts.push(Part {
                x: CX,
                y: CY,
                vx: 0.0,
                vy: 0.0,
                r,
                cr: c[0],
                cg: c[1],
                cb: c[2],
                u,
                ring: sp,
            });
            let _ = i;
        }
    }

    // --- шаг симуляции ---------------------------------------------------

    pub fn step(&mut self, dt: f32) {
        let dt = dt.clamp(0.0001, 0.05);
        let sub = 2;
        for _ in 0..sub {
            self.substep(dt / sub as f32);
        }
    }

    fn substep(&mut self, dt: f32) {
        self.restart_elapsed += dt;
        let scene_dt = dt * self.p.speed.clamp(0.05, 3.0);
        self.t += scene_dt;
        match self.kind {
            Kind::Dome => self.step_dome(scene_dt),
            Kind::Coil => self.step_coil(scene_dt),
        }
    }

    fn step_dome(&mut self, dt: f32) {
        let ro = self.extra.ro;
        let e = self.p.bounce.clamp(0.3, 0.98);
        let grav = self.p.gravity.max(0.0);
        if let Some(h) = &mut self.core {
            if self.hero_held {
                // шарик ведут мышью: точно следует за курсором
                let lim = ro - h.r - 1.0;
                let mut tx = self.hero_target.0;
                let mut ty = self.hero_target.1;
                let dx = tx - CX;
                let dy = ty - CY;
                let d = (dx * dx + dy * dy).sqrt().max(1e-4);
                if d > lim {
                    tx = CX + dx / d * lim;
                    ty = CY + dy / d * lim;
                }
                h.x = tx;
                h.y = ty;
                h.vx = self.hero_vel.0;
                h.vy = self.hero_vel.1;
            } else {
                // честная физика: падает, разгоняется, отскакивает
                h.vy += grav * dt;
                let damp = 1.0 - 0.03 * dt;
                h.vx *= damp;
                h.vy *= damp;
                // «Вращение» добавляет лёгкую закрутку (по умолчанию 0)
                let sw = self.p.swirl;
                if sw.abs() > 0.001 {
                    let dx = h.x - CX;
                    let dy = h.y - CY;
                    let d = (dx * dx + dy * dy).sqrt().max(1.0);
                    h.vx += (-dy / d) * sw * 60.0 * dt;
                    h.vy += (dx / d) * sw * 60.0 * dt;
                }
                h.x += h.vx * dt;
                h.y += h.vy * dt;

                // стенка чаши
                let dx = h.x - CX;
                let dy = h.y - CY;
                let d = (dx * dx + dy * dy).sqrt().max(1e-4);
                let lim = ro - h.r - 1.0;
                if d > lim {
                    let nx = dx / d;
                    let ny = dy / d;
                    h.x = CX + nx * lim;
                    h.y = CY + ny * lim;
                    let vn = h.vx * nx + h.vy * ny;
                    if vn > 0.0 {
                        // тангенциальная составляющая + трение о стенку
                        let tx = -ny;
                        let ty = nx;
                        let vt = (h.vx * tx + h.vy * ty) * 0.97;
                        // упругий отскок, но без «прилипания» и скольжения по стенке
                        let vn_in = (vn * e).max(820.0);
                        h.vx = -nx * vn_in + tx * vt;
                        h.vy = -ny * vn_in + ty * vt;
                        // не разгоняемся бесконечно
                        let sp = (h.vx * h.vx + h.vy * h.vy).sqrt();
                        if sp > 1500.0 {
                            h.vx *= 1500.0 / sp;
                            h.vy *= 1500.0 / sp;
                        }
                    }
                }
            }
        }
        // Удаляем шарики, пересекающиеся с радиусом выедания белого шарика.
        if let Some(h) = self.core {
            let eat = h.r * 1.5;
            let hx = h.x;
            let hy = h.y;
            self.parts.retain(|q| {
                let dx = q.x - hx;
                let dy = q.y - hy;
                let reach = eat + q.r;
                dx * dx + dy * dy > reach * reach
            });
        }
        self.update_restart(dt, self.parts.is_empty());
    }

    fn step_coil(&mut self, dt: f32) {
        // Каждое кольцо вращается со своей скоростью.
        for ring in &mut self.extra.rings {
            ring.ang = (ring.ang + ring.omega * dt).rem_euclid(TAU);
        }

        let mut core = match self.core {
            Some(core) => core,
            None => {
                self.update_restart(dt, self.extra.rings.is_empty());
                return;
            }
        };

        if self.hero_held {
            let lim = COIL_WALL - core.r - 1.0;
            let mut tx = self.hero_target.0;
            let mut ty = self.hero_target.1;
            let dx = tx - CX;
            let dy = ty - CY;
            let d = (dx * dx + dy * dy).sqrt().max(1e-4);
            if d > lim {
                tx = CX + dx / d * lim;
                ty = CY + dy / d * lim;
            }
            core.x = tx;
            core.y = ty;
            core.vx = self.hero_vel.0;
            core.vy = self.hero_vel.1;
        } else {
            // Физика как у шарика в сцене 1: падает, разгоняется, отскакивает.
            core.vy += self.p.gravity.max(0.0) * dt;
            let damp = 1.0 - 0.03 * dt;
            core.vx *= damp;
            core.vy *= damp;
            core.x += core.vx * dt;
            core.y += core.vy * dt;
        }

        // Кольцо уничтожается, когда шарик оказывается за его радиусом или
        // когда он входит в прорезь. Второе важно при большом числе колец:
        // следующее кольцо может стоять сразу за прорезью и не давать шарику
        // выйти наружу, но пройденное кольцо всё равно должно исчезнуть.
        let dx = core.x - CX;
        let dy = core.y - CY;
        let d = (dx * dx + dy * dy).sqrt().max(1e-4);
        let ang = dy.atan2(dx);
        let mut destroyed = 0usize;
        self.extra.rings.retain(|ring| {
            let hw = COIL_RING_TH * 0.5;
            let outside = d > ring.rad + hw;
            let mut in_gap = false;
            if !outside && d + core.r + hw >= ring.rad {
                let (gap_offset, gap_half) = ring.gaps[0];
                let gap_center = (ring.ang + gap_offset).rem_euclid(TAU);
                let ball_half = (core.r / ring.rad).min(1.0).asin();
                let mut diff = (ang - gap_center).rem_euclid(TAU);
                if diff > std::f32::consts::PI {
                    diff = TAU - diff;
                }
                in_gap = diff + ball_half <= gap_half;
            }
            let keep = !(outside || in_gap);
            if !keep {
                destroyed += 1;
            }
            keep
        });
        if destroyed > 0 {
            // За каждое уничтоженное кольцо направление вращения
            // оставшихся колец меняется на противоположное.
            for _ in 0..destroyed {
                for ring in &mut self.extra.rings {
                    ring.omega = -ring.omega;
                }
            }
        }

        if !self.hero_held {
            self.coil_collide(&mut core);
        }

        self.core = Some(core);
        self.update_restart(dt, self.extra.rings.is_empty());
    }

    fn coil_collide(&self, core: &mut Part) {
        let hw = COIL_RING_TH * 0.5;
        let e = self.p.bounce.clamp(0.3, 0.98);

        let dx = core.x - CX;
        let dy = core.y - CY;
        let d = (dx * dx + dy * dy).sqrt().max(1e-4);
        let nx = dx / d;
        let ny = dy / d;
        let ang = dy.atan2(dx);

        // Достаточно одного кольца: шарик сталкивается только с ближайшим.
        let mut hit: Option<&Ring> = None;
        let mut hit_dist = f32::INFINITY;
        for ring in &self.extra.rings {
            let dist = (d - ring.rad).abs();
            if dist > core.r + hw || dist >= hit_dist {
                continue;
            }
            let (gap_c, gap_half) = ring.gaps[0];
            let gap_c = (ring.ang + gap_c).rem_euclid(TAU);
            let ball_half = (core.r / ring.rad).min(1.0).asin();
            let mut diff = (ang - gap_c).rem_euclid(TAU);
            if diff > std::f32::consts::PI {
                diff = TAU - diff;
            }
            // Если шарик целиком помещается в прорезь — кольцо не мешает.
            if diff + ball_half <= gap_half {
                continue;
            }
            hit = Some(ring);
            hit_dist = dist;
        }

        if let Some(ring) = hit {
            let side = if d >= ring.rad { 1.0 } else { -1.0 };
            let target = ring.rad + side * (core.r + hw + 0.5);
            core.x = CX + nx * target;
            core.y = CY + ny * target;

            let vn = core.vx * nx + core.vy * ny;
            if vn * side < 0.0 {
                // Такой же отскок, как от стенки чаши в сцене 1.
                let tx = -ny;
                let ty = nx;
                let vt = (core.vx * tx + core.vy * ty) * 0.97;
                let vn_in = (vn.abs() * e).max(COIL_MIN_BOUNCE);
                core.vx = tx * vt + side * nx * vn_in;
                core.vy = ty * vt + side * ny * vn_in;
                let sp = (core.vx * core.vx + core.vy * core.vy).sqrt();
                if sp > COIL_MAX_SPEED {
                    core.vx *= COIL_MAX_SPEED / sp;
                    core.vy *= COIL_MAX_SPEED / sp;
                }
            }
        }

        // Внешняя граница — как стенка чаши в сцене 1.
        let dx = core.x - CX;
        let dy = core.y - CY;
        let d = (dx * dx + dy * dy).sqrt().max(1e-4);
        let lim = COIL_WALL - core.r - 1.0;
        if d > lim {
            let nx = dx / d;
            let ny = dy / d;
            core.x = CX + nx * lim;
            core.y = CY + ny * lim;
            let vn = core.vx * nx + core.vy * ny;
            if vn > 0.0 {
                let tx = -ny;
                let ty = nx;
                let vt = (core.vx * tx + core.vy * ty) * 0.97;
                let vn_in = (vn * e).max(COIL_MIN_BOUNCE);
                core.vx = -nx * vn_in + tx * vt;
                core.vy = -ny * vn_in + ty * vt;
                let sp = (core.vx * core.vx + core.vy * core.vy).sqrt();
                if sp > COIL_MAX_SPEED {
                    core.vx *= COIL_MAX_SPEED / sp;
                    core.vy *= COIL_MAX_SPEED / sp;
                }
            }
        }
    }

    fn update_restart(&mut self, dt: f32, empty: bool) {
        if self.fade_dir == 0
            && (empty || self.restart_elapsed >= self.p.restart_secs.max(30) as f32)
        {
            self.fade_dir = -1;
        }
        if self.fade_dir != 0 {
            self.fade += self.fade_dir as f32 * dt / 0.32;
            if self.fade <= 0.0 {
                self.fade = 0.0;
                let n = self.base_count;
                self.rebuild(Some(n));
                self.fade_dir = 1;
            } else if self.fade >= 1.0 {
                self.fade = 1.0;
                self.fade_dir = 0;
            }
        }
    }

    fn step_shaft(&mut self, dt: f32) {
        for p in &mut self.parts {
            p.vy += self.p.gravity * dt;
            p.vx *= 0.999;
            p.vy *= 0.999;
            p.x += p.vx * dt;
            p.y += p.vy * dt;
        }
        self.hit_segments();
        self.resolve_pairs(self.p.bounce);
        // упал вниз — заново наверх
        let bottom = self.extra.bottom;
        let top = self.extra.top;
        for p in &mut self.parts {
            if p.y > bottom + p.r * 3.0 {
                p.x = CX + self.rng.range(-150.0, 150.0);
                p.y = top + self.rng.range(0.0, 90.0);
                p.vx = self.rng.range(-240.0, 240.0);
                p.vy = self.rng.range(0.0, 120.0);
            }
        }
    }

    fn step_rings(&mut self, dt: f32) {
        for ring in &mut self.extra.rings {
            ring.ang = (ring.ang + ring.omega * dt).rem_euclid(TAU);
        }
        for p in &mut self.parts {
            p.vy += self.p.gravity * dt;
            p.vx *= 0.9985;
            p.vy *= 0.9985;
            p.x += p.vx * dt;
            p.y += p.vy * dt;
        }
        self.ring_collisions();
        // не даём шарикам навсегда застрять внизу
        for p in &mut self.parts {
            let dx = p.x - CX;
            let dy = p.y - CY;
            let d = (dx * dx + dy * dy).sqrt();
            if dy > 280.0 && d > 380.0 {
                let sp = (p.vx * p.vx + p.vy * p.vy).sqrt();
                if sp < 110.0 {
                    p.vy -= 620.0 * dt;
                    p.vx += self.rng.range(-120.0, 120.0) * dt;
                }
            }
            if d > 620.0 {
                p.x = CX;
                p.y = CY;
                p.vx = 0.0;
                p.vy = 0.0;
            }
        }
        self.resolve_pairs(self.p.bounce);
    }

    fn step_pulse(&mut self, _dt: f32) {
        // кольца живут за счёт t, частицы не нужны
    }

    fn step_vortex(&mut self, dt: f32) {
        let sw = self.p.swirl;
        for p in &mut self.parts {
            let rr = p.ring.max(40.0);
            p.u += (0.18 + 160.0 / (rr + 90.0)) * sw * dt;
            let a = p.u;
            let rad = rr + 9.0 * (5.0 * a + self.t * 1.2).sin();
            p.x = CX + rad * a.cos();
            p.y = CY + rad * a.sin() * 0.985;
        }
    }

    fn step_orbits(&mut self, dt: f32) {
        let sp = self.p.speed;
        for p in &mut self.parts {
            p.u += (0.55 + 0.45 * sp) * p.ring * dt;
            let u = p.u;
            let (s, c) = u.sin_cos();
            let denom = 1.0 + s * s;
            let a = 430.0;
            p.x = CX + a * c / denom;
            p.y = CY + a * s * c / denom;
        }
    }

    // --- физика ----------------------------------------------------------

    fn contain_dome(&mut self) {
        let ro = self.extra.ro;
        let ri = self.extra.ri;
        let e = self.p.bounce;
        for p in &mut self.parts {
            let dx = p.x - CX;
            let dy = p.y - CY;
            let d = (dx * dx + dy * dy).sqrt().max(1e-4);
            if d > ro - p.r {
                let nx = dx / d;
                let ny = dy / d;
                p.x = CX + nx * (ro - p.r);
                p.y = CY + ny * (ro - p.r);
                let vn = p.vx * nx + p.vy * ny;
                if vn > 0.0 {
                    p.vx -= (1.0 + e) * vn * nx;
                    p.vy -= (1.0 + e) * vn * ny;
                }
            }
            if ri > 1.0 && d < ri + p.r {
                let nx = dx / d;
                let ny = dy / d;
                p.x = CX - nx * (ri + p.r);
                p.y = CY - ny * (ri + p.r);
                let vn = p.vx * nx + p.vy * ny;
                if vn < 0.0 {
                    p.vx -= (1.0 + e) * vn * nx;
                    p.vy -= (1.0 + e) * vn * ny;
                }
            }
        }
    }

    fn hit_segments(&mut self) {
        let segs = &self.extra.segs;
        let e = self.p.bounce;
        for p in &mut self.parts {
            for s in segs {
                let vx = s.bx - s.ax;
                let vy = s.by - s.ay;
                let len2 = (vx * vx + vy * vy).max(1e-6);
                let t = (((p.x - s.ax) * vx + (p.y - s.ay) * vy) / len2).clamp(0.0, 1.0);
                let qx = s.ax + vx * t;
                let qy = s.ay + vy * t;
                let dx = p.x - qx;
                let dy = p.y - qy;
                let d2 = dx * dx + dy * dy;
                let min = p.r + s.th * 0.5;
                if d2 < min * min {
                    let d = d2.sqrt().max(1e-4);
                    let nx = dx / d;
                    let ny = dy / d;
                    p.x = qx + nx * min;
                    p.y = qy + ny * min;
                    let vn = p.vx * nx + p.vy * ny;
                    if vn < 0.0 {
                        p.vx -= (1.0 + e) * vn * nx;
                        p.vy -= (1.0 + e) * vn * ny;
                        // немного трения
                        let tx = -ny;
                        let ty = nx;
                        let vt = p.vx * tx + p.vy * ty;
                        p.vx -= vt * 0.02 * tx;
                        p.vy -= vt * 0.02 * ty;
                    }
                }
            }
        }
    }

    fn ring_collisions(&mut self) {
        let e = self.p.bounce;
        for p in &mut self.parts {
            let dx = p.x - CX;
            let dy = p.y - CY;
            let d = (dx * dx + dy * dy).sqrt().max(1e-4);
            let ang = dy.atan2(dx);
            for ring in &self.extra.rings {
                if (d - ring.rad).abs() < p.r + ring.th * 0.5 {
                    let rel = (ang - ring.ang).rem_euclid(TAU);
                    let mut in_gap = false;
                    for &(gc, gw) in &ring.gaps {
                        let mut diff = (rel - gc).rem_euclid(TAU);
                        if diff > std::f32::consts::PI {
                            diff = TAU - diff;
                        }
                        if diff.abs() < gw {
                            in_gap = true;
                            break;
                        }
                    }
                    if in_gap {
                        continue;
                    }
                    let side = if d >= ring.rad { 1.0 } else { -1.0 };
                    let nx = dx / d * side;
                    let ny = dy / d * side;
                    let target = ring.rad + side * (p.r + ring.th * 0.5);
                    p.x = CX + dx / d * target;
                    p.y = CY + dy / d * target;
                    // скорость точки кольца
                    let wvx = -dy / d * ring.omega * ring.rad;
                    let wvy = dx / d * ring.omega * ring.rad;
                    let rvx = p.vx - wvx;
                    let rvy = p.vy - wvy;
                    let vn = rvx * nx + rvy * ny;
                    if vn < 0.0 {
                        p.vx -= (1.0 + e) * vn * nx;
                        p.vy -= (1.0 + e) * vn * ny;
                        // увлекаем шарик кольцом
                        p.vx += (wvx - p.vx) * 0.06;
                        p.vy += (wvy - p.vy) * 0.06;
                    }
                }
            }
            // внешняя граница
            let ro = self.extra.ro;
            if d > ro - p.r {
                let nx = dx / d;
                let ny = dy / d;
                p.x = CX + nx * (ro - p.r);
                p.y = CY + ny * (ro - p.r);
                let vn = p.vx * nx + p.vy * ny;
                if vn > 0.0 {
                    p.vx -= (1.0 + e) * vn * nx;
                    p.vy -= (1.0 + e) * vn * ny;
                }
            }
        }
    }

    fn resolve_pairs(&mut self, restitution: f32) {
        let n = self.parts.len();
        if n < 2 {
            return;
        }
        let max_r = self.parts.iter().fold(1.0f32, |m, p| m.max(p.r));
        let cell = max_r * 2.0 + 1.0;
        let mut grid: HashMap<(i32, i32), Vec<u32>> = HashMap::with_capacity(n * 2);
        for (i, p) in self.parts.iter().enumerate() {
            let gx = (p.x / cell).floor() as i32;
            let gy = (p.y / cell).floor() as i32;
            grid.entry((gx, gy)).or_default().push(i as u32);
        }
        let mut pairs: Vec<(usize, usize)> = Vec::new();
        for (i, p) in self.parts.iter().enumerate() {
            let gx = (p.x / cell).floor() as i32;
            let gy = (p.y / cell).floor() as i32;
            for dx in -1..=1 {
                for dy in -1..=1 {
                    if let Some(v) = grid.get(&(gx + dx, gy + dy)) {
                        for &j in v {
                            let j = j as usize;
                            if j <= i {
                                continue;
                            }
                            let q = &self.parts[j];
                            let ddx = q.x - p.x;
                            let ddy = q.y - p.y;
                            let min = p.r + q.r;
                            if ddx * ddx + ddy * ddy < min * min {
                                pairs.push((i, j));
                            }
                        }
                    }
                }
            }
        }
        let e = restitution.clamp(0.0, 1.0);
        for (i, j) in pairs {
            let (a, b) = self.parts.split_at_mut(j);
            let pa = &mut a[i];
            let pb = &mut b[0];
            let dx = pb.x - pa.x;
            let dy = pb.y - pa.y;
            let min = pa.r + pb.r;
            let d2 = dx * dx + dy * dy;
            if d2 >= min * min {
                continue;
            }
            let d = d2.sqrt().max(1e-4);
            let nx = dx / d;
            let ny = dy / d;
            let overlap = (min - d) * 0.5;
            pa.x -= nx * overlap;
            pa.y -= ny * overlap;
            pb.x += nx * overlap;
            pb.y += ny * overlap;
            let rvx = pb.vx - pa.vx;
            let rvy = pb.vy - pa.vy;
            let vn = rvx * nx + rvy * ny;
            if vn < 0.0 {
                let imp = -(1.0 + e) * vn * 0.5;
                pa.vx -= imp * nx;
                pa.vy -= imp * ny;
                pb.vx += imp * nx;
                pb.vy += imp * ny;
                // трение по касательной
                let tx = -ny;
                let ty = nx;
                let vt = rvx * tx + rvy * ty;
                let fr = vt * 0.04;
                pa.vx += fr * tx;
                pa.vy += fr * ty;
                pb.vx -= fr * tx;
                pb.vy -= fr * ty;
            }
        }
    }

    // --- отрисовка -------------------------------------------------------

    pub fn draw(&self, rd: &mut Renderer) {
        match self.kind {
            Kind::Dome => self.draw_dome(rd),
            Kind::Coil => self.draw_coil(rd),
        }
    }

    fn draw_parts(&self, rd: &mut Renderer, glow: bool) {
        for p in &self.parts {
            if glow {
                rd.dot(p.x, p.y, p.r, p.color(), 1.0);
            } else {
                rd.circle(p.x, p.y, p.r, p.color(), 1.0);
            }
        }
    }

    fn draw_dome(&self, rd: &mut Renderer) {
        let ro = self.extra.ro;
        let fa = self.fade;
        let trail_factor = (1.0 - self.p.trail.clamp(0.0, 0.95)).max(0.05);
        // обод чаши
        rd.ring(
            CX,
            CY,
            ro + 2.0,
            6.0,
            [0.55, 0.75, 0.5],
            0.05 * fa * trail_factor,
        );
        rd.ring(
            CX,
            CY,
            ro + 1.0,
            2.0,
            [0.75, 0.9, 0.65],
            0.30 * fa * trail_factor,
        );
        for p in &self.parts {
            let dx = p.x - CX;
            let dy = p.y - CY;
            let d = (dx * dx + dy * dy).sqrt().min(ro);
            let a = dy.atan2(dx);
            let t = 0.02 + (d / ro) * 0.92 + (a / TAU) * 0.02;
            let c = palette_color(self.palette, t);
            rd.circle(p.x, p.y, p.r, c, fa * trail_factor);
        }
        if let Some(h) = &self.core {
            // Полностью белый шарик.
            rd.circle(h.x, h.y, h.r, h.color(), fa);
        }
    }

    fn draw_coil(&self, rd: &mut Renderer) {
        // Кольца — статичная часть кадра: рисуем их заново каждый кадр,
        // чтобы они не оставляли шлейф при вращении.
        rd.begin_clean();
        self.draw_coil_rings(rd);

        // Шлейф оставляет только шарик — ровно как в сцене 1.
        rd.begin_moving(self.p.trail);
        if let Some(core) = &self.core {
            rd.circle(core.x, core.y, core.r, [1.0, 1.0, 1.0], self.fade);
        }
        rd.end_moving();
    }

    fn draw_coil_rings(&self, rd: &mut Renderer) {
        let fade = self.fade;
        let color_t = (0.18 + self.t * 0.045).rem_euclid(1.0);
        let color = palette_color(self.palette, color_t);
        for (i, ring) in self.extra.rings.iter().enumerate() {
            let steps = ((ring.rad * 3.0) as usize).clamp(720, 1500);
            let mut prev: Option<(f32, f32)> = None;
            for k in 0..=steps {
                let a = k as f32 / steps as f32 * TAU;
                let rel = (a - ring.ang).rem_euclid(TAU);
                let in_gap = ring.gaps.iter().any(|&(center, half_width)| {
                    let diff = (rel - center + std::f32::consts::PI).rem_euclid(TAU)
                        - std::f32::consts::PI;
                    diff.abs() < half_width
                });
                let point = (CX + ring.rad * a.cos(), CY + ring.rad * a.sin());
                if let Some((px, py)) = prev {
                    if !in_gap {
                        let intensity = (0.42 + (i % 4) as f32 * 0.025) * fade;
                        rd.capsule(px, py, point.0, point.1, ring.th * 3.2, color, 0.045 * fade);
                        rd.capsule(px, py, point.0, point.1, ring.th, color, intensity);
                    }
                }
                prev = Some(point);
            }
        }
    }

    fn draw_shaft(&self, rd: &mut Renderer) {
        let wall = [0.55, 0.95, 0.45];
        for s in &self.extra.segs {
            rd.capsule(s.ax, s.ay, s.bx, s.by, s.th * 2.6, wall, 0.05);
            rd.capsule(s.ax, s.ay, s.bx, s.by, s.th, wall, 0.85);
        }
        let pad = self.extra.pad;
        let pc = [0.45, 1.0, 0.35];
        rd.capsule(
            pad[0],
            pad[1],
            pad[0] + pad[2],
            pad[1],
            pad[3] * 1.9,
            pc,
            0.10,
        );
        rd.capsule(pad[0], pad[1], pad[0] + pad[2], pad[1], pad[3], pc, 1.0);
        self.draw_parts(rd, true);
    }

    fn draw_rings(&self, rd: &mut Renderer) {
        let base = [0.55, 0.95, 0.5];
        rd.ring(CX, CY, self.extra.ro, 1.5, base, 0.18);
        for ring in &self.extra.rings {
            let steps = 520;
            let mut prev: Option<(f32, f32)> = None;
            for k in 0..=steps {
                let a = k as f32 / steps as f32 * TAU;
                let rel = (a - ring.ang).rem_euclid(TAU);
                let mut gap = false;
                for &(gc, gw) in &ring.gaps {
                    let mut diff = (rel - gc).rem_euclid(TAU);
                    if diff > std::f32::consts::PI {
                        diff = TAU - diff;
                    }
                    if diff.abs() < gw {
                        gap = true;
                        break;
                    }
                }
                let x = CX + ring.rad * a.cos();
                let y = CY + ring.rad * a.sin();
                if let Some((px, py)) = prev {
                    if !gap {
                        rd.capsule(px, py, x, y, ring.th * 3.0, base, 0.035);
                        rd.capsule(px, py, x, y, ring.th, base, 0.5);
                    }
                }
                prev = Some((x, y));
            }
            // закраины прорезей
            for &(gc, gw) in &ring.gaps {
                let a0 = ring.ang + gc - gw;
                let a1 = ring.ang + gc + gw;
                for a in [a0, a1] {
                    let x = CX + ring.rad * a.cos();
                    let y = CY + ring.rad * a.sin();
                    rd.circle(x, y, ring.th * 0.9, [0.9, 1.0, 0.85], 0.55);
                }
            }
        }
        self.draw_parts(rd, true);
    }

    fn draw_pulse(&self, rd: &mut Renderer) {
        let rings = self.extra.rings_n.max(1);
        let sp = self.p.speed;
        let amp = 24.0 + 22.0 * sp;
        let th = (self.p.size * 1.15).max(2.0);
        let steps = 300;
        for k in 0..rings {
            let base = 118.0 + k as f32 * 39.0;
            let rr = base + amp * (self.t * 1.7 * sp + k as f32 * 0.6).sin();
            let mut prev: Option<(f32, f32)> = None;
            for i in 0..=steps {
                let a = i as f32 / steps as f32 * TAU;
                let x = CX + rr * a.cos();
                let y = CY + rr * a.sin();
                let tcol = 0.04 + k as f32 / rings as f32 * 0.4 + a / TAU * 0.52;
                let c = palette_color(self.palette, tcol);
                if let Some((px, py)) = prev {
                    rd.capsule(px, py, x, y, th * 3.0, c, 0.05);
                    rd.capsule(px, py, x, y, th, c, 0.28);
                }
                prev = Some((x, y));
                if i % 2 == 0 {
                    rd.dot(x, y, th * 0.62, c, 0.85);
                }
            }
        }
    }

    fn draw_vortex(&self, rd: &mut Renderer) {
        rd.shade_disc(CX, CY, 476.0, 0.5);
        rd.ring(CX, CY, 476.0, 2.0, [0.95, 0.45, 0.12], 0.4);
        let bands = self.extra.rings_n.max(1);
        let rot = self.t * 0.6 * self.p.swirl;
        let th = (1.4 + self.p.size * 0.16).max(1.2);
        let steps = 220;
        for b in 0..bands {
            let base = 50.0 + b as f32 * 9.5;
            let mut prev: Option<(f32, f32)> = None;
            for i in 0..=steps {
                let a = i as f32 / steps as f32 * TAU;
                let rr = base + 6.5 * (5.0 * a + rot + b as f32 * 0.31).sin();
                let x = CX + rr * a.cos();
                let y = CY + rr * a.sin() * 0.985;
                let tcol = 0.4 + b as f32 / bands as f32 * 0.5 + 0.06 * (a * 3.0).sin();
                let c = palette_color(self.palette, tcol);
                if let Some((px, py)) = prev {
                    rd.capsule(px, py, x, y, th * 3.0, c, 0.08);
                    rd.capsule(px, py, x, y, th * 1.1, c, 0.32);
                }
                prev = Some((x, y));
                if i % 3 == 0 {
                    rd.dot(x, y, th * 0.55, c, 0.7);
                }
            }
        }
        for p in &self.parts {
            rd.dot(p.x, p.y, p.r, p.color(), 0.8);
        }
    }

    fn draw_orbits(&self, rd: &mut Renderer) {
        rd.ring(CX, CY, 465.0, 1.4, [0.1, 0.5, 0.4], 0.22);
        for p in &self.parts {
            rd.dot(p.x, p.y, p.r, p.color(), 1.0);
        }
    }
}

/// Надпись «x1»..«x4» на кнопке-множителе. Чёрные штрихи делаются
/// затемнением уже нарисованной цветной кнопки.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coil_scene_has_equal_gaps_varied_spin_and_white_ball() {
        let params = Params::defaults(Kind::Coil);
        let mut sim = Sim::new(Kind::Coil, params, 3, None);
        let initial_angle = sim.extra.rings[0].ang;

        assert_eq!(sim.extra.rings.len(), params.count as usize);
        // Прорези расширяются от внутреннего кольца к внешнему.
        let mut prev_arc = 0.0;
        let up = (-std::f32::consts::FRAC_PI_2).rem_euclid(TAU);
        for (i, ring) in sim.extra.rings.iter().enumerate() {
            assert_eq!(ring.gaps.len(), 1, "у каждого кольца ровно одна прорезь");
            // Изначально прорезь каждого кольца смотрит вверх.
            let gap_dir = (ring.ang + ring.gaps[0].0).rem_euclid(TAU);
            assert!(
                (gap_dir - up).abs() < 1e-5,
                "прорези должны изначально смотреть вверх"
            );
            let arc = ring.gaps[0].1 * ring.rad * 2.0;
            if i == 0 {
                assert!(
                    (arc - COIL_GAP_INNER).abs() < 1e-3,
                    "у внутреннего кольца самая маленькая прорезь"
                );
            } else {
                assert!(arc > prev_arc, "прорезь растёт с каждым кольцом");
            }
            prev_arc = arc;
        }
        let outer_arc = prev_arc;
        assert!(
            (outer_arc - COIL_GAP_OUTER).abs() < 1e-3,
            "у внешнего кольца самая большая прорезь"
        );
        let inner_speed = sim.extra.rings.first().unwrap().omega;
        let outer_speed = sim.extra.rings.last().unwrap().omega;
        assert!(
            inner_speed.abs() > outer_speed.abs(),
            "внутреннее кольцо должно вращаться быстрее внешнего"
        );
        assert!(
            (inner_speed.abs() / outer_speed.abs() - 5.0).abs() < 1e-4,
            "внутреннее кольцо должно быть ровно в 5 раз быстрее внешнего"
        );

        let ball = sim.core.unwrap();
        assert!((ball.r - 20.0).abs() < 1e-6, "шарик как в сцене 1");
        assert_eq!((ball.cr, ball.cg, ball.cb), (1.0, 1.0, 1.0));
        assert!(
            (ball.x - CX).abs() < 1e-6 && (ball.y - CY).abs() < 1e-6,
            "шарик появляется по центру"
        );

        for _ in 0..60 {
            sim.step(1.0 / 60.0);
        }

        let core = sim.core.unwrap();
        assert!(
            (core.x - CX).abs() + (core.y - CY).abs() > 1.0,
            "шарик должен вылететь из центра"
        );
        assert!((sim.extra.rings[0].ang - initial_angle).abs() > 0.01);
    }

    #[test]
    fn coil_gap_size_param_scales_holes() {
        let mut params = Params::defaults(Kind::Coil);
        params.gap = 0.5;
        let sim = Sim::new(Kind::Coil, params, 3, None);

        let inner = sim.extra.rings.first().unwrap();
        let inner_arc = inner.gaps[0].1 * inner.rad * 2.0;
        assert!(
            (inner_arc - COIL_GAP_INNER * 0.5).abs() < 1e-3,
            "минимальный размер дырок вдвое меньше обычного"
        );

        let outer = sim.extra.rings.last().unwrap();
        let outer_arc = outer.gaps[0].1 * outer.rad * 2.0;
        assert!(
            (outer_arc - COIL_GAP_OUTER * 0.5).abs() < 1e-3,
            "у внешнего кольца дырка тоже вдвое меньше"
        );
    }

    #[test]
    fn coil_ring_disappears_when_ball_enters_gap_even_if_next_ring_is_behind() {
        let mut params = Params::defaults(Kind::Coil);
        params.count = 30;
        params.swirl = 0.0;
        params.gravity = 0.0;
        let mut sim = Sim::new(Kind::Coil, params, 7, None);
        assert_eq!(sim.extra.rings.len(), 30);

        let (inner_rad, inner_ang, gap_offset) = {
            let inner = &sim.extra.rings[0];
            (inner.rad, inner.ang, inner.gaps[0].0)
        };
        let gap_center = inner_ang + gap_offset;
        let start_d = inner_rad - COIL_BALL_R - COIL_RING_TH * 0.5 - 1.0;
        let mut core = sim.core.unwrap();
        core.x = CX + gap_center.cos() * start_d;
        core.y = CY + gap_center.sin() * start_d;
        core.vx = gap_center.cos() * 400.0;
        core.vy = gap_center.sin() * 400.0;
        sim.core = Some(core);

        let before = sim.extra.rings.len();
        sim.step(1.0 / 60.0);
        assert!(
            sim.extra.rings.len() < before,
            "кольцо должно исчезнуть, когда шарик входит в его прорезь, даже если за ней сразу следующее кольцо"
        );
    }

    #[test]
    fn coil_ball_escapes_rings_through_gaps_and_reverses_spin() {
        let params = Params::defaults(Kind::Coil);
        let mut sim = Sim::new(Kind::Coil, params, 3, None);
        let total = sim.extra.rings.len();
        let mut prev_sign = sim.extra.rings[0].omega.signum();
        let mut reversed = false;
        let mut destroyed = 0usize;
        for _ in 0..(60 * 120) {
            sim.step(1.0 / 60.0);
            let sign = sim
                .extra
                .rings
                .first()
                .map(|r| r.omega.signum())
                .unwrap_or(0.0);
            if sign != 0.0 && sign != prev_sign {
                reversed = true;
            }
            prev_sign = sign;
            destroyed = total - sim.extra.rings.len();
            if sim.extra.rings.is_empty() {
                break;
            }
        }
        assert!(
            destroyed >= 1,
            "шарик должен пробиваться сквозь кольца (уничтожено: {destroyed})"
        );
        assert!(
            reversed || sim.extra.rings.is_empty(),
            "после уничтожения кольца вращение должно меняться на противоположное"
        );
    }

    #[test]
    fn removed_scene_presets_are_not_accepted() {
        assert_eq!(Kind::from_key("scene3"), None);
        assert_eq!(Kind::from_key("double-loop"), None);
        assert_eq!(Kind::from_key("scene4"), None);
        assert_eq!(Kind::from_key("multiplier"), None);
    }
}
