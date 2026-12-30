// Composition of poses. The unit that includes it defines `eng_error`.
static bool eng_finite_vec(eng_vec v)
{
    return isfinite(v.x) && isfinite(v.y) && isfinite(v.z);
}

// Composed unit quaternions drift by a few ulps. Renormalizing them on every
// use cost a division and a square root per mesh and frame, so the tolerance
// stays far below any visible rotation error.
static inline __attribute__((always_inline)) eng_quat eng_unit_quat(eng_quat q)
{
    const float squared = q.x*q.x + q.y*q.y + q.z*q.z + q.w*q.w;
    if (!(fabsf(squared - 1) <= 0x1p-20f)) {
        if (isnormal(squared)) {
            const float scale = 1 / sqrtf(squared);
            q = (eng_quat){q.x * scale, q.y * scale, q.z * scale, q.w * scale};
        } else {
            const double x = q.x, y = q.y, z = q.z, w = q.w;
            const double length = sqrt(x*x + y*y + z*z + w*w);
            if (!(length > 0) || !isfinite(length))
                eng_error("Transform3d rotation must be a finite nonzero quaternion");
            q = (eng_quat){(float)(x / length), (float)(y / length), (float)(z / length), (float)(w / length)};
        }
    }
    return q;
}

static void eng_unit_rotation_matrix(eng_quat q, float *matrix);

static void eng_rotation_matrix(eng_quat rotation, float *matrix)
{
    eng_unit_rotation_matrix(eng_unit_quat(rotation), matrix);
}

static void eng_unit_rotation_matrix(eng_quat q, float *matrix)
{
    const float x = q.x, y = q.y, z = q.z, w = q.w;
    const float values[16] = {
        1 - 2 * (y*y + z*z), 2 * (x*y + z*w), 2 * (x*z - y*w), 0,
        2 * (x*y - z*w), 1 - 2 * (x*x + z*z), 2 * (y*z + x*w), 0,
        2 * (x*z + y*w), 2 * (y*z - x*w), 1 - 2 * (x*x + y*y), 0,
        0, 0, 0, 1
    };
    memcpy(matrix, values, sizeof(values));
}

typedef struct { eng_quat rotation; float matrix[16]; uint32_t parent; } eng_basis;

static inline __attribute__((always_inline)) eng_pose eng_compose_cached(eng_pose parent, eng_pose local, eng_basis *basis, uint32_t index)
{
#if ENG_COMPACT
    // Exact positive-zero quaternion components and unit scales. Retain
    // the zero products to preserve signed zero in the reference sums.
    const eng_pose identity = {{0,0,0}, {0,0,0,1}, {1,1,1}};
    if (!memcmp(&parent.rotation, &identity.rotation, 28)
        && !memcmp(&local.rotation, &identity.rotation, 28) && eng_finite_vec(local.position)) {
        const eng_vec p = parent.position, v = local.position;
        return (eng_pose){{p.x + v.x + 0*v.y + 0*v.z,
                           p.y + 0*v.x + v.y + 0*v.z,
                           p.z + 0*v.x + 0*v.y + v.z}, {0,0,0,1}, {1,1,1}};
    }
#endif
    // Each lane keeps the scalar order of operations, including the
    // initial addition of the parent's position before the next product.
    typedef float xyz __attribute__((ext_vector_type(3)));
    typedef float xyzw __attribute__((ext_vector_type(4)));
    if (basis->parent != index) {
        basis->parent = index;
        basis->rotation = eng_unit_quat(parent.rotation);
        eng_unit_rotation_matrix(basis->rotation, basis->matrix);
    }
    const eng_quat p = basis->rotation, q = local.rotation;
    const float *m = basis->matrix;
    const xyz scale = {parent.scale.x, parent.scale.y, parent.scale.z};
    const xyz v = scale * (xyz){local.position.x,local.position.y,local.position.z};
    const xyz s = scale * (xyz){local.scale.x,local.scale.y,local.scale.z};
    const xyz pos = (xyz){parent.position.x,parent.position.y,parent.position.z}
        + (xyz){m[0],m[1],m[2]} * v.x
        + (xyz){m[4],m[5],m[6]} * v.y
        + (xyz){m[8],m[9],m[10]} * v.z;
    const xyzw r = p.w * (xyzw){q.x,q.y,q.z,q.w}
        + (xyzw){p.x,-p.x,p.x,-p.x} * (xyzw){q.w,q.z,q.y,q.x}
        + (xyzw){p.y,p.y,-p.y,-p.y} * (xyzw){q.z,q.w,q.x,q.y}
        + (xyzw){-p.z,p.z,p.z,-p.z} * (xyzw){q.y,q.x,q.w,q.z};
    return (eng_pose){{pos.x,pos.y,pos.z},{r.x,r.y,r.z,r.w},{s.x,s.y,s.z}};
}

static eng_pose eng_compose(eng_pose parent, eng_pose local)
{
    eng_basis basis = {.parent = 0};
    return eng_compose_cached(parent, local, &basis, 1);
}

