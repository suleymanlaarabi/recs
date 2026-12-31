//! Checks the engine components of the initial scene.
use crate::ir::{Constant, Hir, Known, StaticKey};
use crate::source::{Diagnostic, Diagnostics};

pub(super) fn validate_initial_scene(hir: &Hir, diagnostics: &mut Diagnostics) {
    let Some(engine) = &hir.engine else { return };
    let mut reported = std::collections::HashSet::new();
    for entry in &hir.initial_entries {
        let resource = match entry.key {
            StaticKey::Component(id) | StaticKey::Pair(id, _) => Some(id),
        };
        let Some(value) = entry.value else { continue };
        let Constant::Record { fields, .. } = &hir.constants[value.index()] else {
            continue;
        };
        let field =
            |offset| &hir.constants[hir.constant_fields[(fields.start + offset) as usize].index()];
        let float = |offset| match field(offset) {
            Constant::F32(number) => *number,
            _ => f32::NAN,
        };
        let message = if resource == engine.id(Known::Window) {
            let dimension = |offset| matches!(field(offset), Constant::Int(value) if (1..=i32::MAX as i128).contains(value));
            if !dimension(1) || !dimension(2) {
                Some("Window dimensions must be positive and fit in a signed 32-bit integer")
            } else if matches!(field(0), Constant::String(title) if title.contains('\0')) {
                Some("Window title contains a null byte")
            } else {
                None
            }
        } else if resource == engine.id(Known::Camera3d) {
            let (fov, near, far) = (float(0), float(1), float(2));
            (!(fov > 0.0 && fov < 180.0 && near > 0.0 && far > near && far.is_finite())).then_some(
                "Camera3d needs finite parameters, 0 < fov_y_degrees < 180 and 0 < near < far",
            )
        } else if resource == engine.id(Known::View) {
            let (x, y, width, height) = (float(0), float(1), float(2), float(3));
            (!(x >= 0.0
                && y >= 0.0
                && width > 0.0
                && height > 0.0
                && x + width <= 1.0
                && y + height <= 1.0))
                .then_some("View rectangle must be nonempty and inside the normalized Window")
        } else if resource == engine.id(Known::Water) {
            (!(float(3) >= 0.0 && float(4) > 0.0 && float(6) >= 0.0
                && (3..=6).all(|i| float(i).is_finite())))
                .then_some("Water needs finite parameters, positive wave_length and nonnegative wave_height and foam_width")
        } else if resource == engine.id(Known::ParticleEmitter) {
            (!(float(1) > 0.0 && (1..=8).all(|i| float(i).is_finite())
                && (5..=7).all(|i| float(i) >= 0.0) && (0.0..=1.0).contains(&float(8))
                && (0.0..=1.0).contains(&float(9))))
                .then_some("ParticleEmitter needs finite fields, positive lifetime, nonnegative spread and sizes and opacity and duty between zero and one")
        } else if resource == engine.id(Known::ParticleVolume) {
            (!((2..=7).all(|i| i == 5 || (float(i) >= 0.0 && float(i).is_finite()))
                && float(6) <= 1.0 && float(7) <= 1.0))
                .then_some("ParticleVolume needs finite nonnegative turbulence, size and stretch, and opacity and glow between zero and one")
        } else if resource == engine.id(Known::Fog) {
            (!(1..=2).all(|i| float(i) >= 0.0 && float(i).is_finite()))
                .then_some("Fog needs a finite nonnegative density and height")
        } else if resource == engine.id(Known::ContactShadow) {
            (!(float(0) > 0.0 && float(1) >= 0.0 && float(0).is_finite() && float(1).is_finite()))
                .then_some("ContactShadow needs a finite positive radius and a finite nonnegative strength")
        } else if resource == engine.id(Known::Trail) {
            (!(float(1) > 0.0 && float(2) > 0.0 && float(3) >= 0.0 && float(4) >= 0.0
                && (1..=4).all(|i| float(i).is_finite())))
                .then_some("Trail needs finite parameters, positive lifetime and spacing and nonnegative widths")
        } else if resource == engine.id(Known::SpotLight) {
            (!(0.0..=1.0).contains(&float(6)))
                .then_some("SpotLight volumetric must be between zero and one")
        } else if resource == engine.id(Known::DirectionalLight) {
            let (intensity, shadow_distance) = (float(1), float(5));
            if !intensity.is_finite() || intensity < 0.0 {
                Some("DirectionalLight intensity must be finite and nonnegative")
            } else if !shadow_distance.is_finite() || shadow_distance <= 0.0 {
                Some("DirectionalLight shadow_distance must be finite and positive")
            } else {
                None
            }
        } else {
            None
        };
        if let Some(message) = message
            && reported.insert((entry.span.start, entry.span.end))
        {
            diagnostics.push(Diagnostic::new("E339", entry.span, message));
        }
    }
}

pub(crate) fn rotation_euler(pitch: f32, yaw: f32, roll: f32) -> [f32; 4] {
    let (sx, cx) = ((pitch * 0.5).sin(), (pitch * 0.5).cos());
    let (sy, cy) = ((yaw * 0.5).sin(), (yaw * 0.5).cos());
    let (sz, cz) = ((roll * 0.5).sin(), (roll * 0.5).cos());
    [
        cy * sx * cz + sy * cx * sz,
        sy * cx * cz - cy * sx * sz,
        cy * cx * sz - sy * sx * cz,
        cy * cx * cz + sy * sx * sz,
    ]
}

pub(crate) fn look_at(eye: [f32; 3], target: [f32; 3], up: [f32; 3]) -> [f32; 4] {
    fn cross([ax, ay, az]: [f32; 3], [bx, by, bz]: [f32; 3]) -> [f32; 3] {
        [ay * bz - az * by, az * bx - ax * bz, ax * by - ay * bx]
    }
    fn normalize([x, y, z]: [f32; 3]) -> Option<[f32; 3]> {
        let length = x.hypot(y).hypot(z);
        (length > 0.0 && length.is_finite()).then(|| [x / length, y / length, z / length])
    }
    let z = [eye[0] - target[0], eye[1] - target[1], eye[2] - target[2]];
    let (Some(z), Some(x)) = (normalize(z), normalize(cross(up, z))) else {
        return [0.0, 0.0, 0.0, 1.0];
    };
    let [xx, xy, xz] = x;
    let [yx, yy, yz] = cross(z, x);
    let [zx, zy, zz] = z;
    let trace = xx + yy + zz;
    if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [(yz - zy) / s, (zx - xz) / s, (xy - yx) / s, s * 0.25]
    } else if xx > yy && xx > zz {
        let s = (1.0 + xx - yy - zz).sqrt() * 2.0;
        [s * 0.25, (yx + xy) / s, (zx + xz) / s, (yz - zy) / s]
    } else if yy > zz {
        let s = (1.0 + yy - xx - zz).sqrt() * 2.0;
        [(yx + xy) / s, s * 0.25, (zy + yz) / s, (zx - xz) / s]
    } else {
        let s = (1.0 + zz - xx - yy).sqrt() * 2.0;
        [(zx + xz) / s, (zy + yz) / s, s * 0.25, (xy - yx) / s]
    }
}
