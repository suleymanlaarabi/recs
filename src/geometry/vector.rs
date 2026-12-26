//! Small double-precision vectors. Everything is rounded once, at the end.
pub(crate) type V2 = [f64; 2];
pub(crate) type V3 = [f64; 3];

pub(super) fn sub(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] - b[i])
}
pub(super) fn add(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] + b[i])
}
pub(super) fn mul(a: V3, s: f64) -> V3 {
    a.map(|v| v * s)
}
pub(super) fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub(super) fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
pub(super) fn length(a: V3) -> f64 {
    dot(a, a).sqrt()
}
/// The unit vector, or zero for a zero vector.
pub(super) fn unit(a: V3) -> V3 {
    let l = length(a);
    if l > 0. { mul(a, 1. / l) } else { [0.; 3] }
}
pub(super) fn sub2(a: V2, b: V2) -> V2 {
    [a[0] - b[0], a[1] - b[1]]
}
pub(super) fn cross2(a: V2, b: V2) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}
pub(super) fn unit2(a: V2) -> V2 {
    let l = a[0].hypot(a[1]);
    if l > 0. {
        [a[0] / l, a[1] / l]
    } else {
        [0.; 2]
    }
}

/// An affine transform: three rows of a linear part and a translation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Matrix(pub [[f64; 4]; 3]);

impl Matrix {
    pub const IDENTITY: Self = Self([[1., 0., 0., 0.], [0., 1., 0., 0.], [0., 0., 1., 0.]]);

    pub fn pose(position: V3, [x, y, z, w]: [f64; 4], scale: V3) -> Self {
        let r = [
            [
                1. - 2. * (y * y + z * z),
                2. * (x * y - z * w),
                2. * (x * z + y * w),
            ],
            [
                2. * (x * y + z * w),
                1. - 2. * (x * x + z * z),
                2. * (y * z - x * w),
            ],
            [
                2. * (x * z - y * w),
                2. * (y * z + x * w),
                1. - 2. * (x * x + y * y),
            ],
        ];
        Self(std::array::from_fn(|i| {
            [
                r[i][0] * scale[0],
                r[i][1] * scale[1],
                r[i][2] * scale[2],
                position[i],
            ]
        }))
    }

    pub fn then(&self, inner: &Self) -> Self {
        Self(std::array::from_fn(|i| {
            std::array::from_fn(|j| {
                (0..3).map(|k| self.0[i][k] * inner.0[k][j]).sum::<f64>()
                    + if j == 3 { self.0[i][3] } else { 0. }
            })
        }))
    }

    pub fn point(&self, p: V3) -> V3 {
        std::array::from_fn(|i| {
            self.0[i][0] * p[0] + self.0[i][1] * p[1] + self.0[i][2] * p[2] + self.0[i][3]
        })
    }

    fn column(&self, j: usize) -> V3 {
        std::array::from_fn(|i| self.0[i][j])
    }

    pub fn determinant(&self) -> f64 {
        dot(self.column(0), cross(self.column(1), self.column(2)))
    }

    /// The largest stretch along an axis.
    pub fn stretch(&self) -> f64 {
        (0..3).map(|j| length(self.column(j))).fold(0., f64::max)
    }

    /// Normals follow the cofactors, which also handles uneven scales.
    /// Mirrored transforms keep normals outside.
    pub fn normal(&self, n: V3) -> V3 {
        let (a, b, c) = (self.column(0), self.column(1), self.column(2));
        let sign = self.determinant().signum();
        let rows = [cross(b, c), cross(c, a), cross(a, b)];
        unit(std::array::from_fn(|i| {
            sign * (rows[0][i] * n[0] + rows[1][i] * n[1] + rows[2][i] * n[2])
        }))
    }
}
