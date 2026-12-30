#version 450
#if LOCAL && !BOX
#ifdef WEB
#define gl_DrawIDARB draw_index
#else
#extension GL_ARB_shader_draw_parameters : require
#endif
#endif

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
// Three signed fractions of 19 bits and the exponent they share.
layout(location = 0) in uvec2 position;
layout(location = 1) in vec2 surface_normal; // Octahedral.
layout(location = 2) in vec4 part_color;     // Alpha tells whether the part has one.
#endif
layout(binding = 0, std430) readonly buffer Leaves { Item leaves[]; };
layout(binding = 1, std430) readonly buffer Cells { Item cells[]; };
layout(binding = 2, std430) readonly buffer Visible { uint visible[]; };
layout(binding = 3, std140) uniform View {
    mat4 projection_view;
    vec4 light_direction;
    vec4 light_color;
    vec4 eye_or_clear; // Depth passes: the eye, or a direction when w is zero.
    vec4 ambient_sky, ambient_ground;
};
layout(push_constant) uniform Draw {
    // When `boxes` is zero, `leaf_count` names the first draw in `draws`,
    // which holds the number of boxes and the layers.
    uint first_leaf, leaf_count, first_visible, boxes;
    uvec2 layers;
    // 1 keeps the plain instances, 2 the mirrored ones, 0 both. A dynamic mesh
    // sends 4 when its points have uvs, 8 for its outline: `leaf_count` is then
    // the width and `boxes` the color.
    uint side;
    // The least width of an outline, for one unit of depth.
    float least;
#ifdef WEB
    uint draw_index; // WebGPU does not number the draws of a call.
#endif
};

#if SURFACE && !BOX
layout(binding = 18, std430) readonly buffer Uvs { vec2 uvs[]; };
#endif
#if BOX || LOCAL
layout(binding = 17, std430) readonly buffer Draws { uint draws[]; };
#endif
#if BOX
// An instance is 64 boxes, so that small boxes still fill vertex batches. The
// seven corners seen from outside carry three faces: the first corner of both
// triangles of a face is its own and holds the normal.
const vec3 corners[7] = vec3[](vec3(1,1,-1), vec3(-1,1,1), vec3(1,-1,1), vec3(1,1,1),
                               vec3(1,-1,-1), vec3(-1,1,-1), vec3(-1,-1,1));
#endif

// WebGPU wants the interpolation that the fragment shader reads.
#if defined(WEB) && BOX
#define FACE flat
#else
#define FACE
#endif
#if CACHE
layout(location=0) flat out uint row;
layout(location=1) FACE out vec3 face_normal;
#if !BOX
layout(location=2) out vec4 paint;
#endif
#elif !DEPTH
layout(location = 0) FACE out vec3 lit_color;
#if LOCAL || SHADOW || SURFACE
layout(location = 1) out vec3 world_position;
layout(location = 2) FACE out vec3 world_normal;
#endif
#if SURFACE
layout(location = 5) flat out uint material; // Row of the table of materials, or zero.
layout(location = 6) out vec3 local_position;
layout(location = 7) out vec2 surface_uv;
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

#if !DEPTH && !BOX
vec3 linear(vec3 color) {
    return mix(color / 12.92, pow((color + 0.055) / 1.055, vec3(2.4)), greaterThan(color, vec3(0.04045)));
}
#endif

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
#if LOCAL || SHADOW || SURFACE
        world_normal = vec3(0);
        world_position = vec3(0);
#endif
#if SURFACE
        material = 0;
        local_position = vec3(0);
        surface_uv = vec2(0);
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
    if (instance >= (boxes != 0 ? boxes : draws[leaf_count * 8 + 5])) {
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
#if !BOX
    // A mirrored scale swaps the front and the back of every triangle.
    if ((side & 3) != 0 && (scale.x < 0 ^^ scale.y < 0 ^^ scale.z < 0) != (side == 2)) {
        gl_Position = vec4(2, 2, 0, 1);
        return;
    }
#endif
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
    ivec3 whole = ivec3(bitfieldExtract(int(position.x), 0, 19),
                        int(position.y << 26 | position.x >> 6 & 0x3ffe000u) >> 13,
                        bitfieldExtract(int(position.y), 6, 19));
    vec3 world = center + rotate(rotation, scale * (vec3(whole) * uintBitsToFloat((position.y >> 25) + 45 << 23)));
#if !DEPTH
    vec3 normal = vec3(surface_normal, 1 - abs(surface_normal.x) - abs(surface_normal.y));
    normal.xy -= clamp(-normal.z, 0, 1) * mix(vec2(-1), vec2(1), greaterThanEqual(surface_normal, vec2(0)));
    normal = normalize(rotate(rotation, normal / scale));
    if (side == 8)
        world += normal * max(uintBitsToFloat(leaf_count), least * (projection_view * vec4(world, 1)).w);
#endif
#endif
    gl_Position = projection_view * vec4(world, 1);
#if BOX
    if (inside) gl_Position = vec4(2, 2, 0, 1);
#endif
#if CACHE
    row = visible[first_visible + instance];
    face_normal = normal;
#if !BOX
    paint = vec4(linear(part_color.rgb), part_color.a);
#endif
#elif !DEPTH
    vec3 color = vec3(unpackHalf2x16(item.color_rg), unpackHalf2x16(item.color_ba).x);
#if SURFACE
    // Bit 7 tells whether the part has a color, the others name its material.
    material = item.color_ba >> 16;
#if BOX
    local_position = side * corners[corner] * extent;
#else
    local_position = scale * (vec3(whole) * uintBitsToFloat((position.y >> 25) + 45 << 23));
    uint part = uint(part_color.a * 255 + 0.5);
    if ((part & 128) != 0) color = linear(part_color.rgb);
    if ((part & 127) != 0 && (part & 127) != 127) material = part & 127;
    surface_uv = (side & 4) != 0 ? uvs[gl_VertexIndex] : vec2(0);
#endif
#elif !BOX
    if (part_color.a > 0)
        color = linear(part_color.rgb);
#endif
#if !BOX
    // Without a normal nothing lights the outline.
    const bool outline = side == 8;
    if (outline) {
        color = linear(unpackUnorm4x8(boxes).rgb);
#if SURFACE
        material = 0;
#endif
    }
#else
    const bool outline = false;
#endif
#if LOCAL || SHADOW || SURFACE
    world_position = world;
    world_normal = outline ? vec3(0) : normal;
    lit_color = color;
#else
    float diffuse = max(dot(normal, light_direction.xyz), 0);
    lit_color = color * (ambient_ground.rgb + (ambient_sky.rgb - ambient_ground.rgb) * (0.5 + 0.5 * normal.y) + light_color.rgb * diffuse);
    if (outline) lit_color = color;
#endif
#if LOCAL
    mesh_layers = layers;
#if !BOX
    if (boxes == 0) {
        uint draw = (leaf_count + gl_DrawIDARB) * 8;
        mesh_layers = uvec2(draws[draw + 6], draws[draw + 7]);
    }
#endif
#endif
#if GLOW
    uvec2 packed_glow = item.bloom.xy;
    vec2 bloom_bi = unpackHalf2x16(packed_glow.y);
    emission = vec4(vec3(unpackHalf2x16(packed_glow.x), bloom_bi.x) * bloom_bi.y, bloom_bi.y);
    if (outline) emission = vec4(0);
#if !LOCAL && !SHADOW && !SURFACE
    lit_color = max(lit_color, color * min(bloom_bi.y, 1.0));
#endif
#endif
#endif
}
