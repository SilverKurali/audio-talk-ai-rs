use ata_core::VoiceState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompositeTrayState {
    IdleEnabled,
    IdleDisabled,
    Busy,
    Recording,
    Error,
}

impl CompositeTrayState {
    pub fn compute(doctor_healthy: bool, voice_state: VoiceState, voice_enabled: bool) -> Self {
        if !doctor_healthy {
            return Self::Error;
        }
        match voice_state {
            VoiceState::Error => Self::Error,
            VoiceState::Recording => Self::Recording,
            VoiceState::Connecting | VoiceState::StoppingDelayed | VoiceState::Stopping => {
                Self::Busy
            }
            VoiceState::Idle => {
                if voice_enabled {
                    Self::IdleEnabled
                } else {
                    Self::IdleDisabled
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Rgba {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

impl Rgba {
    const TRANSPARENT: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };

    const fn from_u8(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: a as f32 / 255.0,
        }
    }

    fn over(self, dst: Self) -> Self {
        let out_a = self.a + dst.a * (1.0 - self.a);
        if out_a <= 1e-6 {
            return Self::TRANSPARENT;
        }
        let r = (self.r * self.a + dst.r * dst.a * (1.0 - self.a)) / out_a;
        let g = (self.g * self.a + dst.g * dst.a * (1.0 - self.a)) / out_a;
        let b = (self.b * self.a + dst.b * dst.a * (1.0 - self.a)) / out_a;
        Self { r, g, b, a: out_a }
    }
}

fn dist_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let abx = bx - ax;
    let aby = by - ay;
    let ab_len2 = abx * abx + aby * aby;
    let t = if ab_len2 <= 1e-9 {
        0.0
    } else {
        (((px - ax) * abx + (py - ay) * aby) / ab_len2).clamp(0.0, 1.0)
    };
    let cx = ax + t * abx;
    let cy = ay + t * aby;
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}

fn inside_microphone(u: f32, v: f32) -> bool {
    let cx = 0.45_f32;
    // Capsule: rounded vertical pill from y=0.22 to y=0.50, radius=0.135
    if dist_segment(u, v, cx, 0.25, cx, 0.48) <= 0.135 {
        return true;
    }
    // U-shaped cradle around lower capsule (semicircle centered at (cx, 0.47), r=0.225, stroke=0.042)
    let dx = u - cx;
    let dy = v - 0.47;
    let dist_c = (dx * dx + dy * dy).sqrt();
    if dy >= 0.0 && (dist_c - 0.225).abs() <= 0.042 {
        return true;
    }
    // Short vertical arms of the cradle
    if (0.41..=0.47).contains(&v) && ((dx - 0.225).abs() <= 0.042 || (dx + 0.225).abs() <= 0.042) {
        return true;
    }
    // Stem from bottom of cradle (0.695) to base (0.83)
    if dist_segment(u, v, cx, 0.695, cx, 0.83) <= 0.042 {
        return true;
    }
    // Horizontal base foot
    if dist_segment(u, v, cx - 0.145, 0.835, cx + 0.145, 0.835) <= 0.042 {
        return true;
    }
    false
}

fn sample_tray_pixel(state: CompositeTrayState, u: f32, v: f32) -> Rgba {
    let mic_color = match state {
        CompositeTrayState::IdleEnabled => Rgba::from_u8(238, 238, 240, 255),
        CompositeTrayState::IdleDisabled => Rgba::from_u8(152, 156, 164, 175),
        CompositeTrayState::Busy => Rgba::from_u8(242, 242, 246, 255),
        CompositeTrayState::Recording => Rgba::from_u8(255, 242, 242, 255),
        CompositeTrayState::Error => Rgba::from_u8(246, 238, 238, 255),
    };

    let mut color = Rgba::TRANSPARENT;
    if inside_microphone(u, v) {
        color = mic_color;
    }

    // Subtle slash across disabled microphone for clear monochrome distinguishability.
    if state == CompositeTrayState::IdleDisabled && dist_segment(u, v, 0.20, 0.20, 0.72, 0.72) <= 0.036 {
        color = Rgba::from_u8(120, 124, 132, 225).over(color);
    }

    // Bottom-right status badge with dark contrast halo.
    let bx = 0.75_f32;
    let by = 0.74_f32;
    let bdist = ((u - bx).powi(2) + (v - by).powi(2)).sqrt();
    let outer_r = 0.21_f32;
    let inner_r = 0.165_f32;

    if bdist <= outer_r {
        color = Rgba::from_u8(24, 24, 28, 230).over(color);
    }
    if bdist <= inner_r {
        let badge = match state {
            CompositeTrayState::IdleEnabled => Rgba::from_u8(51, 209, 122, 255),
            CompositeTrayState::IdleDisabled => Rgba::from_u8(130, 134, 142, 240),
            CompositeTrayState::Busy => Rgba::from_u8(246, 178, 46, 255),
            CompositeTrayState::Recording => Rgba::from_u8(237, 51, 59, 255),
            CompositeTrayState::Error => Rgba::from_u8(224, 27, 36, 255),
        };
        color = badge.over(color);

        match state {
            CompositeTrayState::Recording if bdist <= 0.068 => {
                // Bright pulsing core dot inside the recording badge.
                color = Rgba::from_u8(255, 220, 220, 255).over(color);
            }
            CompositeTrayState::Error => {
                // White exclamation mark ("!") inside the error badge.
                let in_bar = dist_segment(u, v, bx, by - 0.085, bx, by + 0.015) <= 0.028;
                let in_dot = ((u - bx).powi(2) + (v - (by + 0.082)).powi(2)).sqrt() <= 0.030;
                if in_bar || in_dot {
                    color = Rgba::from_u8(255, 255, 255, 255).over(color);
                }
            }
            _ => {}
        }
    }

    color
}

/// Renders a crisp anti-aliased microphone + status badge icon in StatusNotifierItem
/// ARGB32 network byte order (`[A, R, G, B]` per pixel).
pub fn render_tray_icon_argb32(state: CompositeTrayState, size: i32) -> ksni::Icon {
    let dim = size.clamp(1, 256);
    let dim_u = dim as usize;
    let mut data = vec![0u8; dim_u * dim_u * 4];
    let inv_dim = 1.0 / dim as f32;
    const SAMPLES: i32 = 4;
    let sample_step = 1.0 / SAMPLES as f32;
    let sample_weight = 1.0 / (SAMPLES * SAMPLES) as f32;

    for y in 0..dim {
        for x in 0..dim {
            let mut sum_a = 0.0_f32;
            let mut sum_pr = 0.0_f32;
            let mut sum_pg = 0.0_f32;
            let mut sum_pb = 0.0_f32;

            for sy in 0..SAMPLES {
                let v = (y as f32 + (sy as f32 + 0.5) * sample_step) * inv_dim;
                for sx in 0..SAMPLES {
                    let u = (x as f32 + (sx as f32 + 0.5) * sample_step) * inv_dim;
                    let c = sample_tray_pixel(state, u, v);
                    sum_a += c.a;
                    sum_pr += c.r * c.a;
                    sum_pg += c.g * c.a;
                    sum_pb += c.b * c.a;
                }
            }

            let avg_a = (sum_a * sample_weight).clamp(0.0, 1.0);
            let idx = (y as usize * dim_u + x as usize) * 4;
            if avg_a > 1e-4 {
                let r = (sum_pr / sum_a).clamp(0.0, 1.0);
                let g = (sum_pg / sum_a).clamp(0.0, 1.0);
                let b = (sum_pb / sum_a).clamp(0.0, 1.0);
                // StatusNotifierItem IconPixmap uses ARGB32 in big-endian (network) byte order.
                data[idx] = (avg_a * 255.0 + 0.5) as u8;
                data[idx + 1] = (r * 255.0 + 0.5) as u8;
                data[idx + 2] = (g * 255.0 + 0.5) as u8;
                data[idx + 3] = (b * 255.0 + 0.5) as u8;
            }
        }
    }

    ksni::Icon {
        width: dim,
        height: dim,
        data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composite_state_gives_doctor_error_precedence_over_idle_and_renders_distinct_icons() {
        // Review Focus #3: doctor_healthy == false must always yield Error, never Idle.
        assert_eq!(
            CompositeTrayState::compute(false, VoiceState::Idle, true),
            CompositeTrayState::Error
        );
        assert_eq!(
            CompositeTrayState::compute(false, VoiceState::Idle, false),
            CompositeTrayState::Error
        );
        assert_eq!(
            CompositeTrayState::compute(false, VoiceState::Recording, true),
            CompositeTrayState::Error
        );

        assert_eq!(
            CompositeTrayState::compute(true, VoiceState::Idle, true),
            CompositeTrayState::IdleEnabled
        );
        assert_eq!(
            CompositeTrayState::compute(true, VoiceState::Idle, false),
            CompositeTrayState::IdleDisabled
        );
        assert_eq!(
            CompositeTrayState::compute(true, VoiceState::Connecting, true),
            CompositeTrayState::Busy
        );
        assert_eq!(
            CompositeTrayState::compute(true, VoiceState::StoppingDelayed, true),
            CompositeTrayState::Busy
        );
        assert_eq!(
            CompositeTrayState::compute(true, VoiceState::Stopping, true),
            CompositeTrayState::Busy
        );
        assert_eq!(
            CompositeTrayState::compute(true, VoiceState::Recording, true),
            CompositeTrayState::Recording
        );
        assert_eq!(
            CompositeTrayState::compute(true, VoiceState::Error, true),
            CompositeTrayState::Error
        );

        let size = 32;
        let expected_len = (size * size * 4) as usize;
        let states = [
            CompositeTrayState::IdleEnabled,
            CompositeTrayState::IdleDisabled,
            CompositeTrayState::Busy,
            CompositeTrayState::Recording,
            CompositeTrayState::Error,
        ];
        let icons: Vec<ksni::Icon> = states
            .iter()
            .map(|&s| render_tray_icon_argb32(s, size))
            .collect();

        for icon in &icons {
            assert_eq!(icon.width, size);
            assert_eq!(icon.height, size);
            assert_eq!(icon.data.len(), expected_len);
            // Corner pixel (0, 0) in ARGB32 network order [A, R, G, B] must be transparent.
            assert_eq!(icon.data[0], 0);
            // Icon must have visible non-transparent pixels.
            assert!(icon.data.as_chunks::<4>().0.iter().any(|px| px[0] > 0));
        }

        // Every state must produce a distinct ARGB32 icon buffer.
        for i in 0..icons.len() {
            for j in (i + 1)..icons.len() {
                assert_ne!(
                    icons[i].data, icons[j].data,
                    "states {:?} and {:?} rendered identical icons",
                    states[i], states[j]
                );
            }
        }
    }
}
