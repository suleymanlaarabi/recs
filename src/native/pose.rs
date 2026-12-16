//! Compile-time transforms. They follow the composition rules of `eng_compose`.
use crate::ir::{Constant, ConstantId};

#[derive(Clone, Copy)]
pub struct Pose {
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

impl Default for Pose {
    fn default() -> Self {
        Self {
            position: [0.; 3],
            rotation: [0., 0., 0., 1.],
            scale: [1.; 3],
        }
    }
}

impl Pose {
    pub fn read(constants: &[Constant], constant_fields: &[ConstantId], value: ConstantId) -> Self {
        let field = |id: ConstantId, offset: usize| {
            let Constant::Record { fields, .. } = &constants[id.index()] else {
                unreachable!()
            };
            constant_fields[fields.start as usize + offset]
        };
        let number = |vector, axis| {
            let Constant::F32(value) = constants[field(field(value, vector), axis).index()] else {
                unreachable!()
            };
            value
        };
        Self {
            position: std::array::from_fn(|i| number(0, i)),
            rotation: std::array::from_fn(|i| number(1, i)),
            scale: std::array::from_fn(|i| number(2, i)),
        }
    }

    // Match eng_compose. Rotate the scaled offset with the unit quaternion.
    pub fn compose(self, local: Self) -> Option<Self> {
        let norm = self.rotation.iter().map(|x| x * x).sum::<f32>().sqrt();
        if !norm.is_normal() {
            return None;
        }
        let [x, y, z, w] = self.rotation.map(|v| v / norm);
        let [a, b, c, d] = local.rotation;
        let [u, v, t] = std::array::from_fn(|i| self.scale[i] * local.position[i]);
        let offset = [
            (1. - 2. * (y * y + z * z)) * u + 2. * (x * y - z * w) * v + 2. * (x * z + y * w) * t,
            2. * (x * y + z * w) * u + (1. - 2. * (x * x + z * z)) * v + 2. * (y * z - x * w) * t,
            2. * (x * z - y * w) * u + 2. * (y * z + x * w) * v + (1. - 2. * (x * x + y * y)) * t,
        ];
        Some(Self {
            position: std::array::from_fn(|i| self.position[i] + offset[i]),
            rotation: [
                w * a + x * d + y * c - z * b,
                w * b - x * c + y * d + z * a,
                w * c + x * b - y * a + z * d,
                w * d - x * a - y * b - z * c,
            ],
            scale: std::array::from_fn(|i| self.scale[i] * local.scale[i]),
        })
    }

    /// Use a unit quaternion. Return `None` when the rotation has no axis.
    pub fn normalized(self) -> Option<Self> {
        let norm = self.rotation.iter().map(|x| x * x).sum::<f32>().sqrt();
        norm.is_normal().then(|| Self {
            rotation: self.rotation.map(|x| x / norm),
            ..self
        })
    }
}
