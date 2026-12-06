//! Random numbers and the warps that turn them into directions (ADR-886). Every sample of every
//! pixel draws from its own generator, seeded by the render's seed, the pixel and the sample's
//! number, so a picture is the same whatever thread draws which tile and however many samples
//! were drawn before it: a still rendered with 64 samples is the first 64 of one with 256.

use super::vector::Vector;
use std::f32::consts::PI;

/// O'Neill's PCG32 ("PCG: A Family of Simple Fast Space-Efficient Statistically Good Algorithms
/// for Random Number Generation", 2014): 64 bits of state, 32 of output, its XSH RR permutation.
#[derive(Clone, Debug)]
pub struct Random {
    state: u64,
    increment: u64,
}

const MULTIPLIER: u64 = 6_364_136_223_846_793_005;

/// Steele, Lea and Flood's SplitMix64 finaliser: a 64-bit hash that scatters nearby inputs.
pub fn mix(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9e37_79b9_7f4a_7c15);
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

impl Random {
    /// A generator for one stream: `seed` and `stream` together pick it.
    pub fn new(seed: u64, stream: u64) -> Random {
        let mut random = Random {
            state: 0,
            increment: (mix(stream) << 1) | 1,
        };
        random.next_u32();
        random.state = random.state.wrapping_add(mix(seed));
        random.next_u32();
        random
    }

    /// The generator of sample `sample` of pixel `pixel` in a render seeded `seed`.
    pub fn for_sample(seed: u64, pixel: u64, sample: u64) -> Random {
        Random::new(mix(seed ^ mix(pixel)), sample)
    }

    pub fn next_u32(&mut self) -> u32 {
        let old = self.state;
        self.state = old.wrapping_mul(MULTIPLIER).wrapping_add(self.increment);
        let shifted = (((old >> 18) ^ old) >> 27) as u32;
        let rotation = (old >> 59) as u32;
        shifted.rotate_right(rotation)
    }

    /// A number in [0, 1), never 1.
    pub fn next(&mut self) -> f32 {
        // (24 bits: every value exactly representable, the largest 1 − 2⁻²⁴)
        (self.next_u32() >> 8) as f32 * (1.0 / 16_777_216.0)
    }

    pub fn pair(&mut self) -> [f32; 2] {
        [self.next(), self.next()]
    }
}

/// A direction on the hemisphere about +z with density cos θ / π (Malley's method over
/// Shirley and Chiu's concentric disc).
pub fn cosine_hemisphere(numbers: [f32; 2]) -> Vector {
    let [across, down] = concentric_disc(numbers);
    let height = (1.0 - across * across - down * down).max(0.0).sqrt();
    Vector::new(across, down, height)
}

pub fn cosine_hemisphere_pdf(cosine: f32) -> f32 {
    cosine.max(0.0) / PI
}

/// A point on the unit disc, uniform in area (Shirley and Chiu, "A Low Distortion Map Between
/// Disk and Square", 1997).
pub fn concentric_disc(numbers: [f32; 2]) -> [f32; 2] {
    let across = 2.0 * numbers[0] - 1.0;
    let down = 2.0 * numbers[1] - 1.0;
    if across == 0.0 && down == 0.0 {
        return [0.0, 0.0];
    }
    let (radius, angle) = if across.abs() > down.abs() {
        (across, PI / 4.0 * (down / across))
    } else {
        (down, PI / 2.0 - PI / 4.0 * (across / down))
    };
    [radius * angle.cos(), radius * angle.sin()]
}

/// A direction on the whole sphere, uniform; density 1 / 4π.
pub fn uniform_sphere(numbers: [f32; 2]) -> Vector {
    let height = 1.0 - 2.0 * numbers[0];
    let radius = (1.0 - height * height).max(0.0).sqrt();
    let angle = 2.0 * PI * numbers[1];
    Vector::new(radius * angle.cos(), radius * angle.sin(), height)
}

pub const UNIFORM_SPHERE_PDF: f32 = 1.0 / (4.0 * PI);

/// A direction on the hemisphere about +z, uniform; density 1 / 2π.
pub fn uniform_hemisphere(numbers: [f32; 2]) -> Vector {
    let height = numbers[0];
    let radius = (1.0 - height * height).max(0.0).sqrt();
    let angle = 2.0 * PI * numbers[1];
    Vector::new(radius * angle.cos(), radius * angle.sin(), height)
}

pub const UNIFORM_HEMISPHERE_PDF: f32 = 1.0 / (2.0 * PI);

/// A direction within the cone about +z whose half-angle's cosine is `cos_max`, uniform in solid
/// angle; its density is [`uniform_cone_pdf`].
pub fn uniform_cone(numbers: [f32; 2], cos_max: f32) -> Vector {
    let height = 1.0 - numbers[0] * (1.0 - cos_max);
    let radius = (1.0 - height * height).max(0.0).sqrt();
    let angle = 2.0 * PI * numbers[1];
    Vector::new(radius * angle.cos(), radius * angle.sin(), height)
}

pub fn uniform_cone_pdf(cos_max: f32) -> f32 {
    1.0 / (2.0 * PI * (1.0 - cos_max)).max(1e-12)
}

/// Veach's power heuristic (β = 2) for the sample whose density is `chosen` against one other
/// strategy's `other`.
pub fn power_heuristic(chosen: f32, other: f32) -> f32 {
    let chosen = chosen * chosen;
    let other = other * other;
    if chosen + other <= 0.0 {
        0.0
    } else {
        chosen / (chosen + other)
    }
}

/// The `index`th of `count` Hammersley points: the deterministic set the precomputed tables
/// integrate over.
pub fn hammersley(index: u32, count: u32) -> [f32; 2] {
    [
        (index as f32 + 0.5) / count as f32,
        index.reverse_bits() as f32 * (1.0 / 4_294_967_296.0),
    ]
}
