//! Маленький программный рендер: рисуем в буфер f32 аддитивным светом.
//! Один и тот же код используется и для предпросмотра, и для записи видео.

pub struct Renderer {
    pub w: usize,
    pub h: usize,
    pub scale: f32,
    world_top: f32,
    buf: Vec<f32>,
    bg: Vec<f32>,
    /// Отдельный слой для шлейфа движущихся объектов.
    trail_buf: Vec<f32>,
    to_trail: bool,
}

#[inline]
fn clamp01(v: f32) -> f32 {
    v.max(0.0).min(1.0)
}

impl Renderer {
    pub fn new(w: usize, h: usize, tint: [f32; 3]) -> Self {
        Self::new_with_top(w, h, tint, 0.0)
    }

    pub fn new_cropped(w: usize, h: usize, tint: [f32; 3], world_top: f32) -> Self {
        Self::new_with_top(w, h, tint, world_top)
    }

    fn new_with_top(w: usize, h: usize, tint: [f32; 3], world_top: f32) -> Self {
        let mut bg = vec![0.0f32; w * h * 3];
        let cx = w as f32 * 0.5;
        let cy = h as f32 * 0.48;
        let inv = 1.0 / (w.min(h) as f32);
        for y in 0..h {
            for x in 0..w {
                let dx = (x as f32 - cx) * inv;
                let dy = (y as f32 - cy) * inv;
                let d = (dx * dx + dy * dy).sqrt();
                let glow = (1.0 - (d * 1.15).clamp(0.0, 1.0)).powf(2.4);
                let base = 0.004 + 0.045 * glow;
                let i = (y * w + x) * 3;
                bg[i] = base * tint[0] + 0.002;
                bg[i + 1] = base * tint[1] + 0.002;
                bg[i + 2] = base * tint[2] + 0.003;
            }
        }
        Self {
            w,
            h,
            scale: w as f32 / 1080.0,
            world_top,
            buf: vec![0.0; w * h * 3],
            bg,
            trail_buf: vec![0.0; w * h * 3],
            to_trail: false,
        }
    }

    #[inline]
    fn screen_y(&self, y: f32) -> f32 {
        (y - self.world_top) * self.scale
    }

    /// Начать кадр. trail — сколько света остаётся от прошлого кадра (шлейф).
    pub fn begin(&mut self, trail: f32) {
        self.to_trail = false;
        if trail <= 0.002 {
            self.buf.copy_from_slice(&self.bg);
        } else {
            let a = trail.clamp(0.0, 0.98);
            let b = 1.0 - a;
            for i in 0..self.buf.len() {
                self.buf[i] = self.buf[i] * a + self.bg[i] * b;
            }
        }
    }

    /// Очистить кадр до фона: статичная графика рисуется заново каждый кадр
    /// и не должна оставлять шлейф.
    pub fn begin_clean(&mut self) {
        self.to_trail = false;
        self.buf.copy_from_slice(&self.bg);
    }

    /// Начать слой шлейфа: старые следы затухают, новое рисуется отдельно.
    pub fn begin_moving(&mut self, trail: f32) {
        self.to_trail = true;
        if trail <= 0.002 {
            self.trail_buf.fill(0.0);
        } else {
            let a = trail.clamp(0.0, 0.98);
            for v in &mut self.trail_buf {
                *v *= a;
            }
        }
    }

    /// Наложить слой шлейфа на кадр.
    pub fn end_moving(&mut self) {
        self.to_trail = false;
        for i in 0..self.buf.len() {
            self.buf[i] += self.trail_buf[i];
        }
    }

    #[inline]
    fn add(&mut self, idx: usize, c: [f32; 3], a: f32) {
        if a <= 0.0 {
            return;
        }
        let buf = if self.to_trail {
            &mut self.trail_buf
        } else {
            &mut self.buf
        };
        buf[idx] += c[0] * a;
        buf[idx + 1] += c[1] * a;
        buf[idx + 2] += c[2] * a;
    }

    pub fn circle(&mut self, x: f32, y: f32, r: f32, c: [f32; 3], intensity: f32) {
        if r <= 0.0 || intensity <= 0.0 {
            return;
        }
        let s = self.scale;
        let cx = x * s;
        let cy = self.screen_y(y);
        let rr = (r * s).max(0.5);
        let x0 = ((cx - rr - 1.0).floor().max(0.0)) as usize;
        let y0 = ((cy - rr - 1.0).floor().max(0.0)) as usize;
        let x1 = ((cx + rr + 1.0).ceil() as usize).min(self.w);
        let y1 = ((cy + rr + 1.0).ceil() as usize).min(self.h);
        for py in y0..y1 {
            let dy = py as f32 + 0.5 - cy;
            let row = py * self.w;
            for px in x0..x1 {
                let dx = px as f32 + 0.5 - cx;
                let d = (dx * dx + dy * dy).sqrt();
                let cov = clamp01(rr + 0.5 - d) * intensity;
                if cov > 0.0 {
                    self.add((row + px) * 3, c, cov);
                }
            }
        }
    }

    /// Светящаяся точка: ядро + мягкий ореол.
    pub fn dot(&mut self, x: f32, y: f32, r: f32, c: [f32; 3], intensity: f32) {
        if r > 4.0 {
            self.circle(x, y, r * 2.1, c, intensity * 0.10);
            self.circle(x, y, r * 1.45, c, intensity * 0.17);
        }
        self.circle(x, y, r, c, intensity);
    }

    pub fn capsule(
        &mut self,
        ax: f32,
        ay: f32,
        bx: f32,
        by: f32,
        th: f32,
        c: [f32; 3],
        intensity: f32,
    ) {
        let s = self.scale;
        let ax = ax * s;
        let ay = self.screen_y(ay);
        let bx = bx * s;
        let by = self.screen_y(by);
        let th = (th * s).max(0.6);
        let half = th * 0.5;
        let vx = bx - ax;
        let vy = by - ay;
        let len2 = (vx * vx + vy * vy).max(1e-6);
        let x0 = ((ax.min(bx) - half - 1.0).floor().max(0.0)) as usize;
        let y0 = ((ay.min(by) - half - 1.0).floor().max(0.0)) as usize;
        let x1 = ((ax.max(bx) + half + 1.0).ceil() as usize).min(self.w);
        let y1 = ((ay.max(by) + half + 1.0).ceil() as usize).min(self.h);
        for py in y0..y1 {
            let dy = py as f32 + 0.5 - ay;
            let row = py * self.w;
            for px in x0..x1 {
                let dx = px as f32 + 0.5 - ax;
                let t = clamp01((dx * vx + dy * vy) / len2);
                let qx = dx - vx * t;
                let qy = dy - vy * t;
                let d = (qx * qx + qy * qy).sqrt();
                let cov = clamp01(half + 0.5 - d) * intensity;
                if cov > 0.0 {
                    self.add((row + px) * 3, c, cov);
                }
            }
        }
    }

    /// Затемняющая капсула: рисует «вырез» — тонкие надписи и крепёж на светлых
    /// деталях (аддитивный рендер не умеет рисовать чёрный цвет напрямую).
    pub fn shade_capsule(&mut self, ax: f32, ay: f32, bx: f32, by: f32, th: f32, amount: f32) {
        if amount <= 0.0 {
            return;
        }
        let s = self.scale;
        let ax = ax * s;
        let ay = self.screen_y(ay);
        let bx = bx * s;
        let by = self.screen_y(by);
        let th = (th * s).max(0.6);
        let half = th * 0.5;
        let vx = bx - ax;
        let vy = by - ay;
        let len2 = (vx * vx + vy * vy).max(1e-6);
        let x0 = ((ax.min(bx) - half - 1.0).floor().max(0.0)) as usize;
        let y0 = ((ay.min(by) - half - 1.0).floor().max(0.0)) as usize;
        let x1 = ((ax.max(bx) + half + 1.0).ceil() as usize).min(self.w);
        let y1 = ((ay.max(by) + half + 1.0).ceil() as usize).min(self.h);
        for py in y0..y1 {
            let dy = py as f32 + 0.5 - ay;
            let row = py * self.w;
            for px in x0..x1 {
                let dx = px as f32 + 0.5 - ax;
                let t = clamp01((dx * vx + dy * vy) / len2);
                let qx = dx - vx * t;
                let qy = dy - vy * t;
                let d = (qx * qx + qy * qy).sqrt();
                let cov = clamp01(half + 0.5 - d) * amount;
                if cov > 0.0 {
                    let i = (row + px) * 3;
                    let k = 1.0 - cov;
                    self.buf[i] *= k;
                    self.buf[i + 1] *= k;
                    self.buf[i + 2] *= k;
                }
            }
        }
    }

    /// Заливка повёрнутого скруглённого прямоугольника (фоновые кубы).
    #[allow(clippy::too_many_arguments)]
    pub fn round_rect_rot(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rad: f32,
        angle: f32,
        c: [f32; 3],
        intensity: f32,
    ) {
        if w <= 0.0 || h <= 0.0 || intensity <= 0.0 {
            return;
        }
        let s = self.scale;
        let cx = x * s;
        let cy = self.screen_y(y);
        let hw = (w * 0.5 * s).max(0.0);
        let hh = (h * 0.5 * s).max(0.0);
        let r = (rad * s).clamp(0.0, hw.min(hh));
        let (sn, cs) = angle.sin_cos();
        let ext = (hw * hw + hh * hh).sqrt() + 2.0;
        let x0 = ((cx - ext).floor().max(0.0)) as usize;
        let y0 = ((cy - ext).floor().max(0.0)) as usize;
        let x1 = ((cx + ext).ceil() as usize).min(self.w);
        let y1 = ((cy + ext).ceil() as usize).min(self.h);
        for py in y0..y1 {
            let dy = py as f32 + 0.5 - cy;
            let row = py * self.w;
            for px in x0..x1 {
                let dx = px as f32 + 0.5 - cx;
                let lx = dx * cs + dy * sn;
                let ly = -dx * sn + dy * cs;
                let qx = lx.abs() - (hw - r);
                let qy = ly.abs() - (hh - r);
                let outside = (qx.max(0.0) * qx.max(0.0) + qy.max(0.0) * qy.max(0.0)).sqrt();
                let inside = qx.max(qy).min(0.0);
                let d = outside + inside - r;
                let cov = clamp01(0.5 - d) * intensity;
                if cov > 0.0 {
                    self.add((row + px) * 3, c, cov);
                }
            }
        }
    }

    /// Заливка треугольника (маркер входа в сцене 4).
    #[allow(clippy::too_many_arguments)]
    pub fn triangle(
        &mut self,
        ax: f32,
        ay: f32,
        bx: f32,
        by: f32,
        cx: f32,
        cy: f32,
        c: [f32; 3],
        intensity: f32,
    ) {
        if intensity <= 0.0 {
            return;
        }
        let s = self.scale;
        let ax = ax * s;
        let ay = self.screen_y(ay);
        let bx = bx * s;
        let by = self.screen_y(by);
        let cx = cx * s;
        let cy = self.screen_y(cy);
        let area = (bx - ax) * (cy - ay) - (by - ay) * (cx - ax);
        if area.abs() < 1e-4 {
            return;
        }
        let orient = if area < 0.0 { -1.0 } else { 1.0 };
        let len_ab = ((bx - ax) * (bx - ax) + (by - ay) * (by - ay))
            .sqrt()
            .max(1e-4);
        let len_bc = ((cx - bx) * (cx - bx) + (cy - by) * (cy - by))
            .sqrt()
            .max(1e-4);
        let len_ca = ((ax - cx) * (ax - cx) + (ay - cy) * (ay - cy))
            .sqrt()
            .max(1e-4);
        let x0 = (ax.min(bx).min(cx).floor().max(0.0)) as usize;
        let y0 = (ay.min(by).min(cy).floor().max(0.0)) as usize;
        let x1 = ((ax.max(bx).max(cx).ceil() as usize) + 1).min(self.w);
        let y1 = ((ay.max(by).max(cy).ceil() as usize) + 1).min(self.h);
        for py in y0..y1 {
            let pyf = py as f32 + 0.5;
            let row = py * self.w;
            for px in x0..x1 {
                let pxf = px as f32 + 0.5;
                let d0 = ((bx - ax) * (pyf - ay) - (by - ay) * (pxf - ax)) * orient / len_ab;
                let d1 = ((cx - bx) * (pyf - by) - (cy - by) * (pxf - bx)) * orient / len_bc;
                let d2 = ((ax - cx) * (pyf - cy) - (ay - cy) * (pxf - cx)) * orient / len_ca;
                let cov = clamp01(d0.min(d1).min(d2) + 0.5) * intensity;
                if cov > 0.0 {
                    self.add((row + px) * 3, c, cov);
                }
            }
        }
    }

    pub fn ring(&mut self, x: f32, y: f32, rad: f32, th: f32, c: [f32; 3], intensity: f32) {
        let s = self.scale;
        let cx = x * s;
        let cy = self.screen_y(y);
        let r = rad * s;
        let half = (th * s * 0.5).max(0.5);
        let x0 = ((cx - r - half - 1.0).floor().max(0.0)) as usize;
        let y0 = ((cy - r - half - 1.0).floor().max(0.0)) as usize;
        let x1 = ((cx + r + half + 1.0).ceil() as usize).min(self.w);
        let y1 = ((cy + r + half + 1.0).ceil() as usize).min(self.h);
        for py in y0..y1 {
            let dy = py as f32 + 0.5 - cy;
            let row = py * self.w;
            for px in x0..x1 {
                let dx = px as f32 + 0.5 - cx;
                let d = (dx * dx + dy * dy).sqrt();
                let cov = clamp01(half + 0.5 - (d - r).abs()) * intensity;
                if cov > 0.0 {
                    self.add((row + px) * 3, c, cov);
                }
            }
        }
    }

    /// Затемнить круг (для тёмного диска вихря / ядра).
    pub fn shade_disc(&mut self, x: f32, y: f32, rad: f32, amount: f32) {
        let s = self.scale;
        let cx = x * s;
        let cy = self.screen_y(y);
        let rr = rad * s;
        let x0 = ((cx - rr - 1.0).floor().max(0.0)) as usize;
        let y0 = ((cy - rr - 1.0).floor().max(0.0)) as usize;
        let x1 = ((cx + rr + 1.0).ceil() as usize).min(self.w);
        let y1 = ((cy + rr + 1.0).ceil() as usize).min(self.h);
        for py in y0..y1 {
            let dy = py as f32 + 0.5 - cy;
            let row = py * self.w;
            for px in x0..x1 {
                let dx = px as f32 + 0.5 - cx;
                let d = (dx * dx + dy * dy).sqrt();
                let cov = clamp01(rr + 0.5 - d) * amount;
                let i = (row + px) * 3;
                let k = 1.0 - cov;
                self.buf[i] *= k;
                self.buf[i + 1] *= k;
                self.buf[i + 2] *= k;
            }
        }
    }

    pub fn to_rgba(&self, out: &mut [u8]) {
        let n = self.w * self.h;
        let radius = (self.w.min(self.h) as f32 * 18.0 / 360.0).clamp(4.0, 18.0);
        let cx = (self.w - 1) as f32 * 0.5;
        let cy = (self.h - 1) as f32 * 0.5;
        let half_x = cx - radius;
        let half_y = cy - radius;
        for i in 0..n {
            let s = i * 3;
            let d = i * 4;
            let x = i % self.w;
            let y = i / self.w;
            let dx = ((x as f32 - cx).abs() - half_x).max(0.0);
            let dy = ((y as f32 - cy).abs() - half_y).max(0.0);
            let outside = (dx * dx + dy * dy).sqrt();
            out[d] = (self.buf[s].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            out[d + 1] = (self.buf[s + 1].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            out[d + 2] = (self.buf[s + 2].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            out[d + 3] = if outside <= radius { 255 } else { 0 };
        }
    }
}
