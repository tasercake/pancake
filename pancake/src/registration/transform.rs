//! Source maps in the untrimmed reference canvas.

use super::{Affine, Bounds};

/// A checked reference-to-source homography with an implicit unit constant.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    /// Image-space x, y, and homogeneous denominator.
    rows: [[f32; 3]; 3],
}

impl From<Affine> for Transform {
    fn from(value: Affine) -> Self {
        Self::affine(value)
    }
}

impl Transform {
    /// Identity in full-resolution pixel-center coordinates.
    pub const IDENTITY: Self = Self::affine(Affine::IDENTITY);

    /// Keep the exact coordinates and arithmetic of an affine source map.
    #[must_use]
    pub const fn affine(map: Affine) -> Self {
        let [x, y] = map.matrix();
        Self {
            rows: [x, y, [0.0, 0.0, 1.0]],
        }
    }

    /// Normalize a perspective map and reject singular or nonfinite geometry.
    /// # Errors
    /// Returns an invalid homogeneous matrix.
    #[expect(
        clippy::many_single_char_names,
        reason = "the equations use conventional homogeneous matrix and coordinate notation"
    )]
    pub fn projective([x, y, [p, q, w]]: [[f32; 3]; 3]) -> Result<Self, String> {
        if !w.is_finite() || w.abs() < f32::MIN_POSITIVE {
            return Err("The perspective denominator at the canvas origin is invalid.".into());
        }
        let rows = [x, y, [p, q, w]].map(|row| row.map(|value| value / w));
        let [[a, b, tx], [c, d, ty], [p, q, _]] = rows.map(|row| row.map(f64::from));
        let det = a.mul_add(
            f64::mul_add(ty, -q, d),
            (-b).mul_add(f64::mul_add(ty, -p, c), tx * c.mul_add(q, -d * p)),
        );
        if !det.is_finite() || det.abs() <= 1e-10_f64 {
            return Err("The perspective transform is singular.".into());
        }
        Ok(Self { rows })
    }

    /// Use a saved perspective matrix when present, or restore its affine predecessor.
    /// # Errors
    /// Returns invalid geometry.
    pub fn restore(
        affine: [[f32; 3]; 2],
        projective: Option<[[f32; 3]; 3]>,
    ) -> Result<Self, String> {
        projective.map_or_else(
            || Affine::from_matrix(affine).map(Self::affine),
            Self::projective,
        )
    }

    /// Full homogeneous coefficients in source x, source y, and denominator order.
    #[must_use]
    pub const fn rows(self) -> [[f32; 3]; 3] {
        self.rows
    }

    /// First two rows, for compatibility with readers of affine metadata.
    #[must_use]
    pub const fn linear_rows(self) -> [[f32; 3]; 2] {
        let [x, y, _] = self.rows;
        [x, y]
    }

    /// Serialize the third row only when it changes the coordinates.
    #[must_use]
    pub fn perspective_rows(self) -> Option<[[f32; 3]; 3]> {
        let [_, _, [p, q, _]] = self.rows;
        (p != 0.0 || q != 0.0).then_some(self.rows)
    }

    /// View a map as affine when that representation is exact.
    #[must_use]
    pub fn as_affine(self) -> Option<Affine> {
        if self.perspective_rows().is_none() {
            Affine::from_matrix(self.linear_rows()).ok()
        } else {
            None
        }
    }

    /// Apply a map to one pixel center on the positive-denominator side.
    #[must_use]
    pub fn point(self, x: f32, y: f32) -> Option<[f32; 2]> {
        let [horizontal, vertical, divisor] =
            self.rows.map(|[a, b, c]| a.mul_add(x, b.mul_add(y, c)));
        if divisor <= 0.0 {
            return None;
        }
        let point = [horizontal / divisor, vertical / divisor];
        point.into_iter().all(f32::is_finite).then_some(point)
    }

    /// Verify that the whole canvas stays clear of a perspective pole.
    /// # Errors
    /// Returns a denominator outside the supported range.
    pub fn validate_canvas(self, canvas: Bounds) -> Result<Self, String> {
        let [_, _, [p, q, w]] = self.rows;
        let [left, top, right, bottom] = canvas.corners();
        for (x, y) in [(left, top), (right, top), (left, bottom), (right, bottom)] {
            let denominator = p.mul_add(x, q.mul_add(y, w));
            if !(0.25..=4.0).contains(&denominator) {
                return Err("Perspective would cross a vanishing line on the stack canvas.".into());
            }
        }
        Ok(self)
    }

    /// Apply `after` to the reference coordinate, then apply this map.
    /// # Errors
    /// Returns nonfinite or singular composition.
    #[expect(
        clippy::many_single_char_names,
        reason = "the equations use conventional homogeneous matrix and coordinate notation"
    )]
    pub fn compose(self, after: Self) -> Result<Self, String> {
        if let (Some(a), Some(b)) = (self.as_affine(), after.as_affine()) {
            return a.compose(b).map(Self::affine);
        }
        let [[a, b, c], [d, e, f], [g, h, i]] = after.rows;
        Self::projective(self.rows.map(|[x, y, z]| {
            [
                x.mul_add(a, y.mul_add(d, z * g)),
                x.mul_add(b, y.mul_add(e, z * h)),
                x.mul_add(c, y.mul_add(f, z * i)),
            ]
        }))
    }

    /// Map upright source coordinates back to the reference canvas.
    /// # Errors
    /// Returns a singular or nonfinite inverse.
    #[expect(
        clippy::many_single_char_names,
        reason = "the equations use conventional homogeneous matrix and coordinate notation"
    )]
    pub fn inverse(self) -> Result<Self, String> {
        if let Some(affine) = self.as_affine() {
            return affine.inverse().map(Self::affine);
        }
        let [[a, b, c], [d, e, f], [g, h, i]] = self.rows;
        Self::projective([
            [
                e.mul_add(i, -f * h),
                c.mul_add(h, -b * i),
                b.mul_add(f, -c * e),
            ],
            [
                f.mul_add(g, -d * i),
                a.mul_add(i, -c * g),
                c.mul_add(d, -a * f),
            ],
            [
                d.mul_add(h, -e * g),
                b.mul_add(g, -a * h),
                a.mul_add(e, -b * d),
            ],
        ])
    }
}
