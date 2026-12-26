#version 450

struct Item {
    vec3 position;
    uint color_rg;
    vec4 rotation;
    vec3 scale;
    uint color_ba;
#if ITEM_BLOOM
    uvec4 bloom;
#endif
};
#if !BOX
layout(location = 0) in vec4 position;
layout(location = 1) in vec4 surface_normal;
#endif
layout(binding = 0, std430) readonly buffer Leaves { Item leaves[]; };
layout(binding = 1, std430) readonly buffer Cells { Item cells[]; };
layout(binding = 2, std430) readonly buffer Visible { uint visible[]; };
layout(binding = 3, std140) uniform View {
    mat4 projection_view;
    vec4 light_direction;
    vec4 light_color;
    vec4 eye_or_clear; // Depth passes: the eye, or a direction when w is zero.
};
layout(push_constant) uniform Draw {
    // Without a number of boxes, `leaf_count` names the draw that counts them.
    uint first_leaf, leaf_count, first_visible, boxes;
    uvec2 layers;
};

#if BOX
layout(binding = 17, std430) readonly buffer Draws { uint draws[]; };
// An instance is 64 boxes, so that small boxes still fill vertex batches. The
// seven corners seen from outside carry three faces: the first corner of both
// triangles of a face is its own and holds the normal.
const vec3 corners[7] = vec3[](vec3(1,1,-1), vec3(-1,1,1), vec3(1,-1,1), vec3(1,1,1),
                               vec3(1,-1,-1), vec3(-1,1,-1), vec3(-1,-1,1));
#endif

#if CACHE
layout(location=0) flat out uint row;
layout(location=1) out vec3 face_normal;
#elif !DEPTH
layout(location = 0) out vec3 lit_color;
#if LOCAL || SHADOW
layout(location = 1) out vec3 world_position;
layout(location = 2) out vec3 world_normal;
#endif
#if LOCAL
layout(location = 3) flat out uvec2 mesh_layers;
#endif
#if GLOW
layout(location = 4) flat out vec4 emission;
#endif
#endif

// The opaque pass starts from the depth of large boxes: both must agree exactly.
invariant gl_Position;

vec3 rotate(vec4 q, vec3 v) {
    vec3 t = 2 * cross(q.xyz, v);
    return v + q.w * t + cross(q.xyz, t);
}

void main() {
#if !DEPTH && !CACHE && !BOX
    if (eye_or_clear.w > 0) {
        vec2 point = vec2((gl_VertexIndex << 1) & 2, gl_VertexIndex & 2);
        gl_Position = vec4(point * 2 - 1, 0, 1);
        lit_color = eye_or_clear.rgb;
#if LOCAL || SHADOW
        world_normal = vec3(0);
        world_position = vec3(0);
#endif
#if LOCAL
        mesh_layers = uvec2(0);
#endif
#if GLOW
        emission = vec4(0);
#endif
        return;
    }
#endif

    uint instance = uint(gl_InstanceIndex);
#if BOX
    instance = instance * 64 + uint(gl_VertexIndex) / 8;
    if (instance >= (boxes != 0 ? boxes : draws[leaf_count * 6 + 5])) {
        gl_Position = vec4(2, 2, 0, 1);
        return;
    }
#endif
    // Leaf zero is the identity for ordinary ECS meshes. This branch is
    // uniform across the draw and skips both integer divisions and composition.
    Item item;
    vec4 rotation;
    vec3 scale, center;
    // The GPU selects leaves one by one: each visible entry is a cell and a leaf.
    const bool pairs = first_leaf == ~0u;
    if (first_leaf == 0) {
        item = cells[visible[first_visible + instance]];
        rotation = item.rotation;
        scale = item.scale;
        center = item.position;
    } else {
        item = leaves[pairs ? visible[first_visible + 2 * instance + 1] : first_leaf + instance % leaf_count];
        Item cell = cells[visible[first_visible + (pairs ? 2 * instance : instance / leaf_count)]];
        vec4 p = cell.rotation, q = item.rotation;
        rotation = vec4(p.w * q.xyz + q.w * p.xyz + cross(p.xyz, q.xyz), p.w * q.w - dot(p.xyz, q.xyz));
        scale = cell.scale * item.scale;
        center = cell.position + rotate(p, cell.scale * item.position);
    }
#if BOX
#if DEPTH
    vec3 toward = eye_or_clear.xyz - center * eye_or_clear.w;
#else
    vec3 toward = eye_or_clear.xyz - center;
#endif
    // The sides nearest to the eye, in the axes of the box.
    vec3 eye = rotate(vec4(-rotation.xyz, rotation.w), toward), extent = abs(scale) * 0.5;
    vec3 side = mix(vec3(-1), vec3(1), greaterThanEqual(eye, vec3(0)));
    int corner = gl_VertexIndex & 7;
    vec3 world = center + rotate(rotation, side * corners[corner] * extent);
#if DEPTH
    bool inside = eye_or_clear.w != 0 && all(lessThan(abs(eye), extent));
#else
    bool inside = all(lessThan(abs(eye), extent));
    vec3 normal = rotate(rotation, side * vec3(corner == 0, corner == 1, corner == 2));
#endif
#else
    vec3 world = center + rotate(rotation, scale * (position.xyz * 0.5));
#if !DEPTH
    vec3 normal = normalize(rotate(rotation, surface_normal.xyz / scale));
#endif
#endif
    gl_Position = projection_view * vec4(world, 1);
#if BOX
    if (inside) gl_Position = vec4(2, 2, 0, 1);
#endif
#if CACHE
    row = visible[first_visible + instance];
    face_normal = normal;
#elif !DEPTH
    vec3 color = vec3(unpackHalf2x16(item.color_rg), unpackHalf2x16(item.color_ba).x);
#if LOCAL || SHADOW
    world_position = world;
    world_normal = normal;
    lit_color = color;
#else
    float diffuse = max(dot(normal, light_direction.xyz), 0);
    lit_color = color * (vec3(light_direction.w) + light_color.rgb * diffuse);
#endif
#if LOCAL
    mesh_layers = layers;
#endif
#if GLOW
    uvec2 packed_glow = item.bloom.xy;
    vec2 bloom_bi = unpackHalf2x16(packed_glow.y);
    emission = vec4(vec3(unpackHalf2x16(packed_glow.x), bloom_bi.x) * bloom_bi.y, bloom_bi.y);
#if !LOCAL && !SHADOW
    lit_color = max(lit_color, color * min(bloom_bi.y, 1.0));
#endif
#endif
#endif
}
