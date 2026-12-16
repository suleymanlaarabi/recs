#version 450
#if DEPTH
void main() {}
#else
layout(location = 0) in vec3 lit_color;
layout(location = 0) out vec4 pixel;
#if LOCAL || SHADOW
layout(location = 1) in vec3 world_position;
layout(location = 2) in vec3 world_normal;
#endif
#if LOCAL
layout(location = 3) flat in uvec2 mesh_layers;
#endif
#if GLOW
layout(location = 4) flat in vec4 emission;
layout(location = 1) out vec3 glow_pixel;
#endif

#if SHADOW
layout(set = 2, binding = 0) uniform sampler2DShadow near_shadow;
layout(set = 2, binding = 1) uniform sampler2DShadow far_shadow;
layout(set = 2, binding = 2) uniform sampler2DShadow spot_shadow_0;
layout(set = 2, binding = 3) uniform sampler2DShadow spot_shadow_1;
layout(set = 3, binding = 1, std140) uniform Shadows {
    mat4 shadow_matrix[4];
    vec4 camera_position;
    vec4 shadow_limits; // Near split and far limit, as camera distances.
    vec4 shadow_enabled;
    vec4 world_texels;
};
#endif
#if LOCAL
struct Light {
    vec4 position_range;
    vec4 color_slot;
    vec4 direction_outer;
    uint layers_lo, layers_hi;
    float blend_scale;
    uint unused;
};
layout(set = 2, binding = 4 * SHADOW, std430) readonly buffer Tiles { uint tiles[]; };
layout(set = 2, binding = 4 * SHADOW + 1, std430) readonly buffer Lights { Light lights[]; };
#endif

layout(set = 3, binding = 0, std140) uniform Output {
    vec4 output_options; // Encode, tile columns, pixel origin x/y.
#if LOCAL || SHADOW
    vec4 light_direction;
    vec4 light_color;
#endif
};

#if SHADOW
float filtered_shadow(sampler2DShadow map, vec3 coordinate, float step_size) {
    vec2 texel = coordinate.xy / step_size - 0.5;
    vec2 f = fract(texel);
    vec2 lower = texel - f;
    vec2 low_weight = 3 - 2 * f;
    vec2 high_weight = 1 + 2 * f;
    // Pair adjacent taps using the comparison sampler's linear filtering.
    vec2 low = (lower - 0.5 + (2 - f) / low_weight) * step_size;
    vec2 high = (lower + 1.5 + f / high_weight) * step_size;
    vec2 top = vec2(texture(map, vec3(low, coordinate.z)), texture(map, vec3(high.x, low.y, coordinate.z)));
    vec2 bottom = vec2(texture(map, vec3(low.x, high.y, coordinate.z)), texture(map, vec3(high, coordinate.z)));
    vec2 weights_x = vec2(low_weight.x, high_weight.x);
    return (dot(top, weights_x) * low_weight.y + dot(bottom, weights_x) * high_weight.y) * (1.0 / 16);
}

float shadow_at(int slot, vec3 normal, float diffuse) {
    // Depth-pass bias resolves coincident surfaces. A small normal offset
    // reduces acne at grazing incidence.
    vec4 clip = shadow_matrix[slot] * vec4(world_position, 1);
    if (clip.w <= 0)
        return 1;
    float offset = world_texels[slot] * (slot < 2 ? 1 : clip.w) * (1 - diffuse) * 0.8;
    clip += shadow_matrix[slot] * vec4(normal * offset, 0);
    vec3 ndc = clip.xyz / clip.w;
    if (any(greaterThan(abs(ndc.xy), vec2(1))) || ndc.z <= 0 || ndc.z >= 1)
        return 1;
    vec3 coordinate = vec3(ndc.xy * vec2(0.5, -0.5) + 0.5, ndc.z);
    switch (slot) {
        case 0: return filtered_shadow(near_shadow, coordinate, 1.0 / 1024);
        case 1: return filtered_shadow(far_shadow, coordinate, 1.0 / 2048);
        case 2: return filtered_shadow(spot_shadow_0, coordinate, 1.0 / 512);
        default: return filtered_shadow(spot_shadow_1, coordinate, 1.0 / 512);
    }
}

float sun_visibility(vec3 normal, float diffuse) {
    // Distance keeps the selected cascade independent of camera rotation.
    float range = distance(world_position, camera_position.xyz);
    float split = shadow_limits.x, limit = shadow_limits.y;
    if (diffuse <= 0 || range >= limit)
        return 1;
    float visibility = 1;
    if (shadow_enabled.x > 0 && range <= split) {
        visibility = shadow_at(0, normal, diffuse);
        float blend = smoothstep(split * 0.9, split, range);
        if (shadow_enabled.y > 0 && blend > 0)
            visibility = mix(visibility, shadow_at(1, normal, diffuse), blend);
    } else if (shadow_enabled.y > 0) {
        visibility = shadow_at(1, normal, diffuse);
    }
    return mix(visibility, 1, smoothstep(limit * 0.9, limit, range));
}
#endif

void main() {
    vec3 color = lit_color;
#if LOCAL || SHADOW
    // The full-screen clear triangle carries a zero normal.
    if (dot(world_normal, world_normal) > 0) {
        vec3 normal = normalize(world_normal);
        float diffuse = max(dot(normal, light_direction.xyz), 0);
#if SHADOW
        if (shadow_enabled.x + shadow_enabled.y > 0)
            diffuse *= sun_visibility(normal, diffuse);
#endif
        vec3 lighting = vec3(light_direction.w) + light_color.rgb * diffuse;
#if LOCAL
        uvec2 tile = uvec2(gl_FragCoord.xy - output_options.zw) / 32u;
        uint entry = (tile.y * uint(output_options.y) + tile.x) * 3u;
        uint count = tiles[entry];
        for (uint i = 0; i < count; ++i) {
            uint packed_indices = tiles[entry + 1 + i / 4u];
            Light light = lights[(packed_indices >> ((i % 4u) * 8u)) & 255u];
            if (all(equal(mesh_layers & uvec2(light.layers_lo, light.layers_hi), uvec2(0))))
                continue;
            vec3 direction = light.position_range.xyz - world_position;
            float distance_squared = dot(direction, direction);
            float falloff = max(1 - distance_squared * light.position_range.w, 0);
            direction *= inversesqrt(max(distance_squared, 1e-12));
            float lambert = max(dot(direction, normal), 0);
            if (lambert * falloff <= 0)
                continue;
            float cone = light.blend_scale == 0 ? 1 :
                clamp((dot(-direction, light.direction_outer.xyz) - light.direction_outer.w) * light.blend_scale, 0, 1);
#if SHADOW
            int slot = int(light.color_slot.w);
            if (slot >= 0 && cone > 0 && shadow_enabled[slot] > 0)
                lambert *= shadow_at(slot, normal, lambert);
#endif
            lighting += light.color_slot.rgb * (lambert * falloff * falloff * cone);
        }
#endif
        color *= lighting;
#if GLOW
        color = max(color, lit_color * min(emission.w, 1));
#endif
    }
#endif
#if GLOW
    glow_pixel = emission.rgb;
#else
    if (output_options.x > 0) {
        color = clamp(color, vec3(0), vec3(1));
        color = mix(1.055 * pow(color, vec3(1.0 / 2.4)) - 0.055,
                    color * 12.92, lessThanEqual(color, vec3(0.0031308)));
    }
#endif
    pixel = vec4(clamp(color, vec3(0), vec3(1)), 1);
}
#endif
