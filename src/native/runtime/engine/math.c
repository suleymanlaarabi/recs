// Vectors and rotations. Also used by meshes and spatial sound.
typedef struct { float x, y, z; } eng_vec;
typedef struct { float x, y, z, w; } eng_quat;
typedef struct { eng_vec position; eng_quat rotation; eng_vec scale; } eng_pose;

// Expose constant half-angles to GCC across the inline engine binding.
static inline __attribute__((always_inline)) eng_quat eng_rotation_euler(float pitch, float yaw, float roll)
{
    const float sx = sinf(pitch * 0.5f), cx = cosf(pitch * 0.5f);
    const float sy = sinf(yaw * 0.5f), cy = cosf(yaw * 0.5f);
    const float sz = sinf(roll * 0.5f), cz = cosf(roll * 0.5f);
    return (eng_quat){
        cy * sx * cz + sy * cx * sz,
        sy * cx * cz - cy * sx * sz,
        cy * cx * sz - sy * sx * cz,
        cy * cx * cz + sy * sx * sz
    };
}

static eng_vec eng_cross(eng_vec a, eng_vec b)
{
    return (eng_vec){a.y * b.z - a.z * b.y, a.z * b.x - a.x * b.z, a.x * b.y - a.y * b.x};
}

static bool eng_normalize(eng_vec *v)
{
    const float length = hypotf(hypotf(v->x, v->y), v->z);
    if (!(length > 0) || !isfinite(length))
        return false;
    *v = (eng_vec){v->x / length, v->y / length, v->z / length};
    return true;
}

static eng_quat eng_look_at(eng_vec eye, eng_vec target, eng_vec up)
{
    eng_vec z = {eye.x - target.x, eye.y - target.y, eye.z - target.z};
    eng_vec x = eng_cross(up, z);
    if (!eng_normalize(&z) || !eng_normalize(&x))
        return (eng_quat){0, 0, 0, 1};
    const eng_vec y = eng_cross(z, x);
    const float trace = x.x + y.y + z.z;
    if (trace > 0) {
        const float s = sqrtf(trace + 1) * 2;
        return (eng_quat){(y.z - z.y) / s, (z.x - x.z) / s, (x.y - y.x) / s, s * 0.25f};
    }
    if (x.x > y.y && x.x > z.z) {
        const float s = sqrtf(1 + x.x - y.y - z.z) * 2;
        return (eng_quat){s * 0.25f, (y.x + x.y) / s, (z.x + x.z) / s, (y.z - z.y) / s};
    }
    if (y.y > z.z) {
        const float s = sqrtf(1 + y.y - x.x - z.z) * 2;
        return (eng_quat){(y.x + x.y) / s, s * 0.25f, (z.y + y.z) / s, (z.x - x.z) / s};
    }
    const float s = sqrtf(1 + z.z - x.x - y.y) * 2;
    return (eng_quat){(z.x + x.z) / s, (z.y + y.z) / s, s * 0.25f, (x.y - y.x) / s};
}
