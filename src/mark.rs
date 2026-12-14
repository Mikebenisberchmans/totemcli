//! Totem's spinning top, sampled at two by four dots per terminal cell.
use std::{f32::consts::TAU, fmt::Write};

// From handle to tip, each pair gives the height and radius of a ring.
const PROFILE: [(f32, f32); 15] = [
    (-14., 0.55),
    (-13.5, 1.05),
    (-5., 1.65),
    (-1., 2.3),
    (0.6, 3.0),
    (2., 4.5),
    (3.2, 7.2),
    (4., 12.2),
    (4.8, 12.5),
    (5.2, 11.9),
    (5.7, 7.4),
    (6.6, 6.1),
    (8.7, 4.8),
    (13.6, 1.1),
    (14., 0.3),
];
const DOTS: [[u8; 2]; 4] = [[1, 8], [2, 16], [4, 32], [64, 128]];
const WORD_OFFSET: usize = 13;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Animation {
    Spin,
    Flip,
    Precession,
    Orbit,
    Bounce,
    Scatter,
}

impl Animation {
    pub const ALL: [Self; 6] = [
        Self::Spin,
        Self::Flip,
        Self::Precession,
        Self::Orbit,
        Self::Bounce,
        Self::Scatter,
    ];
}

struct Pose {
    roll: f32,
    pitch: f32,
    x: f32,
    y: f32,
    scale: f32,
    spread: f32,
}

impl Pose {
    fn at(animation: Animation, phase: f32) -> Self {
        let mut pose = Self {
            roll: 0.34,
            pitch: 0.15,
            x: 0.,
            y: 0.,
            scale: 1.,
            spread: 0.,
        };
        let (sin, cos) = phase.sin_cos();
        let lift = (1. - cos) * 0.5;
        match animation {
            Animation::Spin => pose.roll += phase,
            Animation::Flip => {
                pose.pitch += phase;
                pose.roll -= 0.42 * sin;
            }
            Animation::Precession => {
                pose.roll *= cos;
                pose.pitch += 0.35 * sin;
                pose.x = 14. * (pose.roll.sin() - 0.34_f32.sin());
            }
            Animation::Orbit => {
                pose.scale -= 0.45 * lift;
                pose.x = 16. * sin;
                pose.y = 4. * lift - 3. * sin;
                pose.roll -= 0.7 * sin;
            }
            Animation::Bounce => {
                let (t, height) = if phase < TAU * 0.62 {
                    (phase / (TAU * 0.62), 6.)
                } else {
                    ((phase / TAU - 0.62) / 0.38, 2.25)
                };
                let arc = height * 4. * t * (1. - t);
                pose.y = -arc;
                pose.scale -= 0.06 * arc;
                pose.roll += 0.085 * arc;
            }
            Animation::Scatter => pose.spread = lift * lift,
        }
        pose
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mark {
    top: usize,
    left: usize,
    height: usize,
    width: usize,
}

impl Mark {
    pub fn bottom(self) -> usize {
        self.top + self.height + 3
    }

    pub fn centered(cols: usize, rows: usize, details: usize) -> Option<Self> {
        let head = 4 + details;
        let room = rows.checked_sub(head + 8)?;
        if cols < 62 || room < 12 {
            return None;
        }
        let height = (rows / 3).clamp(9, 31).min(room - 3).min((cols - 6) / 4);
        let width = height * 4;
        Some(Self {
            top: head + (room - height) / 2,
            left: (cols - width) / 2 + 1,
            height,
            width,
        })
    }

    pub fn wordmark(self) -> String {
        let mut out = String::new();
        for (i, line) in super::WORD.iter().enumerate() {
            let col = self.left + self.width / 2 - WORD_OFFSET;
            write!(out, "\x1b[{};{col}H{line}", self.top + self.height + 1 + i).unwrap();
        }
        out
    }

    pub fn still(self) -> String {
        self.render(Animation::Spin, 0.)
    }

    pub fn render(self, animation: Animation, progress: f32) -> String {
        self.encode(&self.raster(animation, progress))
    }

    fn raster(self, animation: Animation, progress: f32) -> Vec<(f32, u8)> {
        let w = self.width * 2;
        let h = self.height * 4;
        let scale = h as f32 / 32.;
        let mut pixels = vec![(f32::NEG_INFINITY, 0u8); w * h];
        let mut plot = |x: f32, y: f32, z: f32, light: u8| {
            let x = (x * scale + w as f32 * 0.5).floor() as i32;
            let y = (y * scale + h as f32 * 0.5).floor() as i32;
            if (0..w as i32).contains(&x) && (0..h as i32).contains(&y) {
                let pixel = &mut pixels[y as usize * w + x as usize];
                if z >= pixel.0 {
                    *pixel = (z, light);
                }
            }
        };

        // Reuse the exact resting geometry at both endpoints. Even a tiny
        // floating-point rotation can otherwise leave one dot out of place.
        let t = if progress >= 1. { 0. } else { progress };
        let phase = TAU * t * t * (3. - 2. * t);
        let pose = Pose::at(animation, phase);
        let (roll, cr) = pose.roll.sin_cos();
        let (pitch, cp) = pose.pitch.sin_cos();
        let samples = h * 5;
        for i in 0..samples {
            let theta = i as f32 * TAU / samples as f32;
            let (sz, sx) = theta.sin_cos();
            let glint = (theta - phase * 3.).cos().max(0.).powi(10);
            let light = (6. + 4. * sz - 3. * sx + 7. * glint).clamp(2., 16.) as u8;
            // Every longitude follows the same path out and back so the
            // particles stay coherent while the top opens into a halo.
            let (dy, dx) = (theta * 17. + phase).sin_cos();
            for (band, pair) in PROFILE.windows(2).enumerate() {
                let [(y, radius), (y2, r2)] = [pair[0], pair[1]];
                let count = ((y2 - y).max((r2 - radius).abs()) * scale * 2.).ceil() as usize;
                let tone = match band {
                    0 | 7 => 17,
                    8 => 2,
                    9..=11 => light.saturating_sub(5).max(2),
                    _ => light,
                };
                for j in 0..count {
                    if pose.spread > 0. && (((31 * i + j * 7) % 101) as f32) < pose.spread * 94. {
                        continue;
                    }
                    let t = j as f32 / count as f32;
                    let r = radius + (r2 - radius) * t;
                    let v = y + (y2 - y) * t;
                    let x = r * sx;
                    let y = v * cp - r * sz * pitch;
                    plot(
                        (x * cr - y * roll) * pose.scale + pose.x + pose.spread * dx * 16.,
                        (y * cr + x * roll) * pose.scale
                            + pose.y
                            + pose.spread * (dy * 7. - y * 0.6),
                        v * pitch + r * sz * cp,
                        tone,
                    );
                }
            }
        }

        // A broken ellipse travels behind the top and crosses in front.
        for i in 0..h * 2 {
            let angle = i as f32 * TAU / (h * 2) as f32;
            let (s, c) = angle.sin_cos();
            let bright = (angle - phase).cos();
            if i % 3 == 0 || bright > 0.75 {
                let tone = if bright > 0.96 {
                    14
                } else if bright > 0.75 {
                    6
                } else {
                    2
                };
                plot(c * 24., s * 4.5 - c * 4.7, 25. * s, tone);
            }
        }
        for (i, (x, y)) in [(-19., -6.), (15., -10.), (21., 6.5), (-13., 11.)]
            .iter()
            .enumerate()
        {
            let pulse = (phase * 2. + i as f32 * 1.6).cos();
            let radius = ((0.8 + 0.65 * pulse) * scale).round() as i32;
            for d in -radius..=radius {
                let offset = d as f32 / scale;
                let tone = (10. + pulse * 6.) as u8;
                plot(x + offset, *y, 28., tone);
                plot(*x, y + offset, 28., tone);
            }
        }

        pixels
    }

    fn encode(self, pixels: &[(f32, u8)]) -> String {
        let w = self.width * 2;
        let mut out = String::with_capacity(self.width * self.height * 3);
        let mut shade = 0;
        for row in 0..self.height {
            write!(out, "\x1b[{};{}H", self.top + row, self.left).unwrap();
            for col in 0..self.width {
                let mut bits = 0;
                let mut tone = 0;
                for (dy, dots) in DOTS.iter().enumerate() {
                    let start = (row * 4 + dy) * w + col * 2;
                    for dx in 0..2 {
                        let light = pixels[start + dx].1;
                        if light > 0 {
                            bits |= dots[dx];
                            tone = tone.max(light);
                        }
                    }
                }
                if bits == 0 {
                    out.push(' ');
                    continue;
                }
                if tone != shade {
                    write!(out, "\x1b[38;5;{}m", 238 + tone).unwrap();
                    shade = tone;
                }
                out.push(char::from_u32(0x2800 + u32::from(bits)).unwrap());
            }
        }
        out.push_str("\x1b[0m");
        out
    }

    // Keep every shard below the committed prompt and inside the viewport.
    pub fn burst(self, (cols, rows): (usize, usize), first_free: usize) -> Option<Burst> {
        // Short windows can put a few rows of the handle behind the prompt.
        // Clip those dots so the rest stays in place on Enter.
        if first_free > self.top + self.height / 2
            || self.bottom() >= rows
            || self.left + self.width > cols
        {
            return None;
        }
        let margin = self.height / 2;
        let top = self.top.saturating_sub(margin).max(first_free);
        let pad = (2 * margin).min(self.left - 1);
        let area = Mark {
            top,
            left: self.left - pad,
            width: self.width + 2 * pad,
            height: (self.bottom() + margin + 1).min(rows) - top,
        };
        let mut particles = Vec::new();
        let mut dot = |x: usize, y: usize, tone: u8| {
            let seed = (x + y * 257) as u32;
            let seed = seed.wrapping_mul(0x9e37_79b9);
            let seed = seed ^ seed.rotate_left(13);
            let pick = seed as f32 / u32::MAX as f32;
            let x = x as f32 + 0.5 - self.width as f32;
            let y = y as f32 + 0.5 - self.height as f32 * 2.;
            let angle = y.atan2(x) + (pick - 0.5) * 0.75;
            let (dy, dx) = angle.sin_cos();
            let speed = self.height as f32 * (0.8 + 3.6 * pick);
            particles.push(Particle {
                x,
                y,
                vx: dx * speed,
                vy: dy * speed,
                fade: 1. + 2.4 * (seed & 255) as f32 / 255.,
                tone,
            });
        };
        for (i, (_, tone)) in self.raster(Animation::Spin, 0.).into_iter().enumerate() {
            if tone > 0 {
                dot(i % (self.width * 2), i / (self.width * 2), tone);
            }
        }
        for (r, line) in super::WORD.iter().enumerate() {
            for (c, ch) in line.chars().enumerate().filter(|(_, ch)| *ch != ' ') {
                for (dy, pair) in DOTS.iter().enumerate() {
                    for (dx, mask) in pair.iter().enumerate() {
                        if ch as u8 & mask != 0 {
                            dot(
                                self.width - WORD_OFFSET * 2 + c * 2 + dx,
                                (self.height + 1 + r) * 4 + dy,
                                17,
                            );
                        }
                    }
                }
            }
        }
        Some(Burst {
            area,
            cy: (self.top as f32 - top as f32) * 4. + self.height as f32 * 2.,
            particles,
        })
    }
}

pub struct Burst {
    area: Mark,
    cy: f32,
    particles: Vec<Particle>,
}

struct Particle {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    fade: f32,
    tone: u8,
}

impl Burst {
    pub fn frame(&self, t: f32) -> String {
        let w = self.area.width * 2;
        let h = self.area.height * 4;
        let mut pixels = vec![(0., 0u8); w * h];
        // A quick intake and flash, then an expanding cloud that slows down.
        let flight = ((t - 0.14) / 0.86).clamp(0., 1.);
        let spread = flight * (2. - flight);
        let scale = 1. - 0.11 * (t / 0.14).min(1.);
        for dot in &self.particles {
            let life = 1. - flight * dot.fade;
            if life <= 0. {
                continue;
            }
            let light = ((dot.tone as f32 + 9. * (1. - flight)) * life).min(17.);
            let x = self.area.width as f32 + dot.x * scale;
            let y = self.cy + dot.y * scale + 0.12 * h as f32 * flight * flight;
            // Long-lived sparks leave short, dimmer streaks.
            let trail = if dot.fade < 1.14 { 4 } else { 0 };
            for i in 0..=trail {
                let distance = (spread - 0.018 * i as f32).max(0.);
                let x = (x + dot.vx * distance).floor() as i32;
                let y = (y + dot.vy * distance).floor() as i32;
                if (0..w as i32).contains(&x) && (0..h as i32).contains(&y) {
                    let pixel = &mut pixels[y as usize * w + x as usize].1;
                    *pixel = (*pixel).max((light * (1. - 0.18 * i as f32)) as u8);
                }
            }
        }
        self.area.encode(&pixels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn burst_stays_below_the_prompt_and_fades_to_blank() {
        for (cols, rows) in [(62, 24), (82, 24), (112, 38), (487, 98)] {
            let mark = Mark::centered(cols, rows, 0).unwrap();
            let burst = mark.burst((cols, rows), 8).unwrap();
            assert!(burst.area.top >= 8);
            assert!(burst.area.top + burst.area.height <= rows);
            assert!(burst.area.left + burst.area.width <= cols + 1);
            assert!(burst.frame(0.).contains(crate::WORD[0]));
            let has_dots = |t| {
                burst
                    .frame(t)
                    .chars()
                    .any(|c| ('\u{2801}'..='\u{28ff}').contains(&c))
            };
            assert!(has_dots(0.5));
            assert!(!has_dots(1.));
            assert!(mark.burst((cols, rows), rows - 1).is_none());
        }
    }

    #[test]
    fn each_animation_leaves_and_returns_to_the_exact_same_mark() {
        for (cols, rows) in [(82, 24), (99, 41), (487, 98)] {
            let mark = Mark::centered(cols, rows, 0).unwrap();
            assert!(mark.bottom() < rows - 3);
            assert_eq!(mark.left, (cols - mark.width) / 2 + 1);
            let rest = mark.still();
            let mut frames = std::collections::HashSet::new();
            for motion in Animation::ALL {
                assert!(mark.render(motion, 0.) == rest, "{motion:?} start");
                assert!(mark.render(motion, 1.) == rest, "{motion:?} end");
                let frame = mark.render(motion, 0.37);
                assert!(frame != rest && frames.insert(frame), "{motion:?}");
            }
        }
        assert!(Mark::centered(40, 48, 0).is_none());
        assert!(Mark::centered(100, 24, 1).is_none());
    }
}
