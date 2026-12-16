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
layout(location = 0) in vec4 position;
layout(location = 1) in vec4 surface_normal;
layout(set = 0, binding = 0, std430) readonly buffer Leaves { Item leaves[]; };
layout(set = 0, binding = 1, std430) readonly buffer Cells { Item cells[]; };
layout(set = 0, binding = 2, std430) readonly buffer Visible { uint visible[]; };
layout(set = 1, binding = 0, std140) uniform View {
    mat4 projection_view;
    vec4 light_direction;
    vec4 light_color;
    vec4 background;
};
layout(set = 1, binding = 1, std140) uniform Draw {
    uint first_leaf, leaf_count, first_visible;
#if LOCAL
    uvec2 layers;
#endif
};

#if !DEPTH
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

vec3 rotate(vec4 q, vec3 v) {
    vec3 t = 2 * cross(q.xyz, v);
    return v + q.w * t + cross(q.xyz, t);
}

void main() {
#if !DEPTH
    if (background.w > 0) {
        vec2 point = vec2((gl_VertexIndex << 1) & 2, gl_VertexIndex & 2);
        gl_Position = vec4(point * 2 - 1, 1, 1);
        lit_color = background.rgb;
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
    Item leaf = leaves[first_leaf + instance % leaf_count];
    Item cell = cells[visible[first_visible + instance / leaf_count]];
    vec4 p = cell.rotation, q = leaf.rotation;
    vec4 rotation = vec4(p.w * q.xyz + q.w * p.xyz + cross(p.xyz, q.xyz), p.w * q.w - dot(p.xyz, q.xyz));
    vec3 scale = cell.scale * leaf.scale;
    vec3 world = cell.position + rotate(p, cell.scale * leaf.position)
        + rotate(rotation, scale * (position.xyz * 0.5));
    gl_Position = projection_view * vec4(world, 1);
#if !DEPTH
    vec2 ba = unpackHalf2x16(leaf.color_ba);
    vec3 color = ba.y > 0 ? vec3(unpackHalf2x16(leaf.color_rg), ba.x)
        : vec3(unpackHalf2x16(cell.color_rg), unpackHalf2x16(cell.color_ba).x);
#if LOCAL || SHADOW
    world_position = world;
    world_normal = normalize(rotate(rotation, surface_normal.xyz / scale));
    lit_color = color;
#else
    vec3 normal = normalize(rotate(rotation, surface_normal.xyz / scale));
    float diffuse = max(dot(normal, light_direction.xyz), 0);
    lit_color = color * (vec3(light_direction.w) + light_color.rgb * diffuse);
#endif
#if LOCAL
    mesh_layers = layers;
#endif
#if GLOW
    uvec2 packed_glow = ba.y > 0 ? leaf.bloom.xy : cell.bloom.xy;
    vec2 bloom_bi = unpackHalf2x16(packed_glow.y);
    emission = vec4(vec3(unpackHalf2x16(packed_glow.x), bloom_bi.x) * bloom_bi.y, bloom_bi.y);
#if !LOCAL && !SHADOW
    lit_color = max(lit_color, color * min(bloom_bi.y, 1.0));
#endif
#endif
#endif
}
