//! The gusts of a wind, as a place in them that travels.
//!
//! This is the renderer's field (`helio_frame_api::wind`, `shaders/wind.wgsl`)
//! reckoned on the CPU, number for number, so what a game blows about moves
//! with the gust that its player sees in the grass. The plugin that owns the
//! wind has the test that the two agree.

use glam::{DVec3, IVec3, Vec3, Vec4};

use crate::Air;

/// How wide the patches are that gusts come in, in gusts, and how much faster
/// they go.
const PATCH_SIZE: f64 = 4.0;
const PATCH_SPEED: f64 = 1.4;
/// Makes the noise's standard deviation 1.
const NOISE_SCALE: f32 = 268.0;
/// How much sooner a gust comes than it goes.
const SHARPNESS: f32 = 0.125;
const FRONT_SHARE: f32 = 0.8;
const PATCH_SHARE: f32 = 0.6;
const GUST_FROM: f32 = -0.5;
const GUST_FULL: f32 = 2.2;
/// How much of a gust goes round what it runs into.
const SIDEWAYS: f32 = 0.06;

impl Air {
    /// The wind at `place`, m/s.
    pub fn at(&self, place: DVec3) -> Vec3 {
        self.with_gust(place).0
    }

    /// How much of a gust there is at `place`, 0 to 1.
    pub fn gust(&self, place: DVec3) -> f32 {
        self.with_gust(place).1
    }

    fn with_gust(&self, place: DVec3) -> (Vec3, f32) {
        let wind = &self.wind;
        let (v, speed) = (wind.velocity, wind.velocity.length());
        // Negated, so that what is no number is still air too.
        if !(speed > 0.0 && wind.gust_amplitude > 0.0 && wind.gust_size > 0.0) {
            return (v, 0.0);
        }
        let size = whole_metres(wind.gust_size);
        let noise = |size: f64, faster: f64, seed| {
            let at = (place - self.carried * faster) / size;
            let cell = at.floor();
            simplex(cell.as_ivec3(), (at - cell).as_vec3(), seed)
        };
        let front = noise(size, 1.0, 1);
        let patches = noise(size * PATCH_SIZE, PATCH_SPEED, 2);
        let ahead = v / speed;
        let rises = front.truncate().dot(ahead);
        let sharp = front.w - SHARPNESS * (front.w + 1.0) * rises;
        let gust = smoothstep(
            GUST_FROM,
            GUST_FULL,
            FRONT_SHARE * sharp + PATCH_SHARE * patches.w,
        );
        let aside = (front.truncate() - ahead * rises) * (SIDEWAYS * speed);
        (v + (v + aside) * (wind.gust_amplitude * gust), gust)
    }
}

/// The metres between two gusts, whole as the renderer has them.
pub(crate) fn whole_metres(size: f32) -> f64 {
    f64::from(size.round_ties_even().max(1.0))
}

fn smoothstep(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn corner(cell: IVec3, seed: u32) -> Vec3 {
    let [x, y, z] = cell.to_array().map(|c| c as u32);
    let mut h =
        x.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663) ^ z.wrapping_mul(83_492_791) ^ seed;
    h ^= h >> 16;
    h = h.wrapping_mul(0x7feb_352d);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846c_a68b);
    h ^= h >> 16;
    Vec3::from_array([h, h >> 10, h >> 20].map(|h| (h & 1023) as f32 / 511.5 - 1.0))
}

/// Simplex noise at `cell + p`: how it rises (xyz) and its value (w).
fn simplex(cell: IVec3, p: Vec3, seed: u32) -> Vec4 {
    let sum = cell.x.wrapping_add(cell.y).wrapping_add(cell.z);
    let thirds = sum.div_euclid(3);
    let rest = sum.rem_euclid(3) as f32;
    let j = (p + (p.element_sum() + rest) / 3.0).floor();
    let base = cell
        .wrapping_add(IVec3::splat(thirds))
        .wrapping_add(j.as_ivec3());
    let x0 = p - j + (rest + j.element_sum()) / 6.0;
    let g = Vec3::new(
        f32::from(x0.x >= x0.y),
        f32::from(x0.y >= x0.z),
        f32::from(x0.z >= x0.x),
    );
    let l = Vec3::new(1.0 - g.z, 1.0 - g.x, 1.0 - g.y);
    let mut out = Vec4::ZERO;
    for (k, at) in [Vec3::ZERO, g.min(l), g.max(l), Vec3::ONE]
        .into_iter()
        .enumerate()
    {
        let d = x0 - at + k as f32 / 6.0;
        let t = (0.5 - d.length_squared()).max(0.0);
        let rise = corner(base.wrapping_add(at.as_ivec3()), seed);
        let along = rise.dot(d);
        let t3 = t * t * t;
        out += (rise * (t3 * t) - d * (8.0 * t3 * along)).extend(t3 * t * along);
    }
    out * NOISE_SCALE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Wind;

    fn air() -> Air {
        Air {
            wind: Wind {
                velocity: Vec3::new(4.0, 0.0, 1.0),
                gust_amplitude: 1.5,
                gust_frequency: 0.3,
                gust_size: 20.0,
            },
            carried: DVec3::ZERO,
        }
    }

    #[test]
    fn a_gust_passes_one_place_and_then_the_next() {
        // Where the wind goes in ten seconds, what stood there is what was here:
        // of the fronts, for their patches go faster. So the best match of the
        // gusts along a line is about as far on as they were carried.
        let (then, mut now) = (air(), air());
        now.carried = now.wind.travel().as_dvec3() * 2.0;
        let way = then.wind.travel().normalize().as_dvec3();
        let line = |air: &Air, from: f64| -> Vec<f32> {
            (0..2000)
                .map(|i| air.gust(way * (from + f64::from(i) * 0.5)))
                .collect()
        };
        let was = line(&then, 0.0);
        let apart = |on: f64| -> f32 {
            line(&now, on)
                .iter()
                .zip(&was)
                .map(|(a, b)| (a - b).abs())
                .sum()
        };
        let went = now.carried.length();
        let best = (0..80)
            .map(f64::from)
            .min_by(|a, b| apart(*a).total_cmp(&apart(*b)))
            .unwrap();
        assert!((best - went).abs() <= 2.0, "{best} m, not {went}");
    }

    #[test]
    fn a_gust_comes_sooner_than_it_goes() {
        let air = air();
        let way = air.wind.travel().normalize().as_dvec3();
        // Along the wind, the front of a gust is where it falls off.
        let (mut front, mut back) = (0.0f32, 0.0f32);
        for i in 0..40_000 {
            let at = way * (f64::from(i) * 0.5);
            let rises = air.gust(at + way * 0.25) - air.gust(at - way * 0.25);
            front = front.max(-rises);
            back = back.max(rises);
        }
        assert!(front > 1.2 * back, "front {front}, back {back}");
    }

    #[test]
    fn an_air_without_gusts_or_that_is_no_number_is_even() {
        for change in [
            |wind: &mut Wind| wind.gust_size = 0.0,
            |wind: &mut Wind| wind.gust_amplitude = 0.0,
            |wind: &mut Wind| wind.gust_size = f32::NAN,
        ] {
            let mut air = air();
            change(&mut air.wind);
            assert_eq!(air.at(DVec3::ONE), air.wind.velocity);
        }
    }
}
