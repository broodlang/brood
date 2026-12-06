//! The path tracer's three numbers (ADR-886): a point, a direction or a colour (linear RGB), with
//! the arithmetic the rest of it is written in. Single precision, as the painters shade.

use std::ops::{Add, AddAssign, Div, Index, Mul, MulAssign, Neg, Sub};

/// Three numbers: a point or a direction in the world, or a linear RGB colour (multiplied
/// channel by channel).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vector {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vector {
    pub const ZERO: Vector = Vector::splat(0.0);
    pub const ONE: Vector = Vector::splat(1.0);

    pub const fn new(x: f32, y: f32, z: f32) -> Vector {
        Vector { x, y, z }
    }

    pub const fn splat(value: f32) -> Vector {
        Vector::new(value, value, value)
    }

    pub const fn from_array(values: [f32; 3]) -> Vector {
        Vector::new(values[0], values[1], values[2])
    }

    pub const fn to_array(self) -> [f32; 3] {
        [self.x, self.y, self.z]
    }

    pub fn dot(self, other: Vector) -> f32 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    pub fn cross(self, other: Vector) -> Vector {
        Vector::new(
            self.y * other.z - self.z * other.y,
            self.z * other.x - self.x * other.z,
            self.x * other.y - self.y * other.x,
        )
    }

    pub fn length_squared(self) -> f32 {
        self.dot(self)
    }

    pub fn length(self) -> f32 {
        self.length_squared().sqrt()
    }

    /// Unit length, or +z when it has none (the painters' `normalize` guard).
    pub fn normalized(self) -> Vector {
        let length = self.length();
        if length > 1e-20 {
            self / length
        } else {
            Vector::new(0.0, 0.0, 1.0)
        }
    }

    pub fn map(self, function: impl Fn(f32) -> f32) -> Vector {
        Vector::new(function(self.x), function(self.y), function(self.z))
    }

    pub fn zip(self, other: Vector, function: impl Fn(f32, f32) -> f32) -> Vector {
        Vector::new(
            function(self.x, other.x),
            function(self.y, other.y),
            function(self.z, other.z),
        )
    }

    pub fn min(self, other: Vector) -> Vector {
        self.zip(other, f32::min)
    }

    pub fn max(self, other: Vector) -> Vector {
        self.zip(other, f32::max)
    }

    pub fn largest(self) -> f32 {
        self.x.max(self.y).max(self.z)
    }

    /// A colour's luminance (Rec. 709's weights, as the tone curve reads it, ADR-830).
    pub fn luminance(self) -> f32 {
        0.2126 * self.x + 0.7152 * self.y + 0.0722 * self.z
    }

    pub fn is_black(self) -> bool {
        self.x <= 0.0 && self.y <= 0.0 && self.z <= 0.0
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }
}

impl Index<usize> for Vector {
    type Output = f32;
    fn index(&self, axis: usize) -> &f32 {
        match axis {
            0 => &self.x,
            1 => &self.y,
            _ => &self.z,
        }
    }
}

impl Add for Vector {
    type Output = Vector;
    fn add(self, other: Vector) -> Vector {
        self.zip(other, |left, right| left + right)
    }
}

impl AddAssign for Vector {
    fn add_assign(&mut self, other: Vector) {
        *self = *self + other;
    }
}

impl Sub for Vector {
    type Output = Vector;
    fn sub(self, other: Vector) -> Vector {
        self.zip(other, |left, right| left - right)
    }
}

impl Neg for Vector {
    type Output = Vector;
    fn neg(self) -> Vector {
        self.map(|value| -value)
    }
}

impl Mul for Vector {
    type Output = Vector;
    fn mul(self, other: Vector) -> Vector {
        self.zip(other, |left, right| left * right)
    }
}

impl MulAssign for Vector {
    fn mul_assign(&mut self, other: Vector) {
        *self = *self * other;
    }
}

impl Mul<f32> for Vector {
    type Output = Vector;
    fn mul(self, factor: f32) -> Vector {
        self.map(|value| value * factor)
    }
}

impl MulAssign<f32> for Vector {
    fn mul_assign(&mut self, factor: f32) {
        *self = *self * factor;
    }
}

impl Mul<Vector> for f32 {
    type Output = Vector;
    fn mul(self, vector: Vector) -> Vector {
        vector * self
    }
}

impl Div<f32> for Vector {
    type Output = Vector;
    fn div(self, divisor: f32) -> Vector {
        self * (1.0 / divisor)
    }
}

/// A right-handed orthonormal frame about a unit `normal`: what a BSDF is written in, its
/// normal +z.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub tangent: Vector,
    pub bitangent: Vector,
    pub normal: Vector,
}

impl Frame {
    /// A frame about `normal` with a tangent of its own choosing (Duff, Burgess, Christensen,
    /// Hery, Kensler, Liani and Villemin, "Building an Orthonormal Basis, Revisited", 2017).
    pub fn about(normal: Vector) -> Frame {
        let sign = 1.0f32.copysign(normal.z);
        let first = -1.0 / (sign + normal.z);
        let second = normal.x * normal.y * first;
        Frame {
            tangent: Vector::new(
                1.0 + sign * normal.x * normal.x * first,
                sign * second,
                -sign * normal.x,
            ),
            bitangent: Vector::new(second, sign + normal.y * normal.y * first, -normal.y),
            normal,
        }
    }

    /// A frame about `normal` whose tangent is `toward` made square to it (or any, when `toward`
    /// runs along the normal).
    pub fn about_toward(normal: Vector, toward: Vector) -> Frame {
        let square = toward - normal * normal.dot(toward);
        if square.length_squared() < 1e-12 {
            return Frame::about(normal);
        }
        let tangent = square.normalized();
        Frame {
            tangent,
            bitangent: normal.cross(tangent),
            normal,
        }
    }

    pub fn to_local(self, world: Vector) -> Vector {
        Vector::new(
            world.dot(self.tangent),
            world.dot(self.bitangent),
            world.dot(self.normal),
        )
    }

    pub fn to_world(self, local: Vector) -> Vector {
        self.tangent * local.x + self.bitangent * local.y + self.normal * local.z
    }
}

/// The inverse of a column-major 4×4 matrix (Gauss–Jordan with partial pivoting, in double
/// precision), or none for a singular one.
pub fn inverse(matrix: &[f32; 16]) -> Option<[f64; 16]> {
    // rows of [matrix | identity], the matrix read column-major
    let mut rows = [[0.0f64; 8]; 4];
    for (row, values) in rows.iter_mut().enumerate() {
        for column in 0..4 {
            values[column] = f64::from(matrix[column * 4 + row]);
        }
        values[4 + row] = 1.0;
    }
    for column in 0..4 {
        let pivot = (column..4).max_by(|left, right| {
            rows[*left][column]
                .abs()
                .total_cmp(&rows[*right][column].abs())
        })?;
        if rows[pivot][column].abs() < 1e-300 {
            return None;
        }
        rows.swap(column, pivot);
        let divisor = rows[column][column];
        for value in rows[column].iter_mut() {
            *value /= divisor;
        }
        for row in 0..4 {
            if row != column {
                let factor = rows[row][column];
                if factor != 0.0 {
                    for entry in 0..8 {
                        rows[row][entry] -= factor * rows[column][entry];
                    }
                }
            }
        }
    }
    let mut out = [0.0f64; 16];
    for (row, values) in rows.iter().enumerate() {
        for column in 0..4 {
            out[column * 4 + row] = values[4 + column];
        }
    }
    Some(out)
}

/// A column-major double matrix times the point `(x, y, z, 1)`, divided through by its w.
pub fn project(matrix: &[f64; 16], point: [f64; 3]) -> Option<Vector> {
    let row = |index: usize| {
        matrix[index] * point[0]
            + matrix[4 + index] * point[1]
            + matrix[8 + index] * point[2]
            + matrix[12 + index]
    };
    let homogeneous = row(3);
    if homogeneous.abs() < 1e-300 {
        return None;
    }
    Some(Vector::new(
        (row(0) / homogeneous) as f32,
        (row(1) / homogeneous) as f32,
        (row(2) / homogeneous) as f32,
    ))
}
