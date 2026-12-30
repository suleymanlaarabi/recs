#version 450
layout(location = 0) in vec4 position; // The fourth value holds the flags.
layout(location = 3) in uvec4 joints;
layout(location = 4) in vec4 weights;
layout(location = 5) in uint span;
layout(binding = 0, std430) readonly buffer Models { uvec4 words[]; };
layout(binding = 1, std430) readonly buffer Bones { vec4 bones[]; };
layout(binding = 2, std430) readonly buffer Visible { uint visible[]; };
layout(binding = 3, std140) uniform View {
    mat4 projection_view;
    vec4 light_direction;
    vec4 light_color;
    vec4 eye;
};
layout(push_constant) uniform Draw {
    uint model, first_visible;
    uvec2 layers;
};
#if !DEPTH
layout(location = 1) in vec2 normal;
layout(location = 2) in vec2 texel;
layout(location = 0) out vec2 uv;
layout(location = 1) out vec3 world_position;
layout(location = 2) out vec3 world_normal;
layout(location = 3) flat out uvec2 mesh_layers;
layout(location = 5) flat out vec4 shade;
layout(location = 6) flat out vec4 rim;
layout(location = 7) out vec3 to_eye;
layout(location = 4) out vec2 strand;       // What is drawn along a lock of hair.
layout(location = 8) flat out uint flags;   // Region | contour << 2 | lock << 3.
layout(location = 9) flat out vec4 hair;    // Color of the hair and shading style.
layout(location = 10) flat out vec4 tips;
layout(location = 11) flat out vec4 ink;    // Color and width.
#endif

vec4 modelRow(uint i) { return uintBitsToFloat(words[model + i]); }

void main() {
    uint skeleton = visible[first_visible + uint(gl_InstanceIndex)] * 190;
    vec4 x = vec4(0), y = vec4(0), z = vec4(0);
    for (int i = 0; i < 4; ++i) {
        // Weights are sorted: most vertices follow one or two bones.
        if (weights[i] == 0) break;
        uint at = skeleton + joints[i] * 3;
        x += weights[i] * bones[at];
        y += weights[i] * bones[at + 1];
        z += weights[i] * bones[at + 2];
    }
    vec4 local = vec4(modelRow(2).xyz + modelRow(3).xyz * position.xyz, 1);
    vec3 dn = vec3(0);
    uint start = words[model + 1].w + (span >> 4);
    for (uint j = 0; j < (span & 15u); ++j) {
        uvec4 delta = words[start + j];
        float weight = bones[skeleton + 168 + (delta.x >> 2)][delta.x & 3u];
        vec2 pair = unpackSnorm2x16(delta.z);
        local.xyz += (weight * 0.032) * vec3(unpackSnorm2x16(delta.y), pair.x);
#if !DEPTH
        dn += weight * vec3(pair.y, unpackSnorm2x16(delta.w));
#endif
    }
    vec3 world = vec3(dot(x, local), dot(y, local), dot(z, local));
    gl_Position = projection_view * vec4(world, 1);
#if !DEPTH
    vec3 n = vec3(normal, 1 - abs(normal.x) - abs(normal.y));
    n.xy -= clamp(-n.z, 0, 1) * mix(vec2(-1), vec2(1), greaterThanEqual(normal, vec2(0)));
    n = normalize(n) + dn;
    world_normal = vec3(dot(x.xyz, n), dot(y.xyz, n), dot(z.xyz, n));
    world_position = world;
    to_eye = eye.xyz - world;
    uv = texel;
    mesh_layers = layers;
    flags = uint(position.w * 65535 + 0.5);
    uint region = 60 + 3 * (flags & 3u);
    shade = modelRow(region);
    rim = modelRow(region + 1);
    ink = modelRow(region + 2);
    hair = vec4(modelRow(92).rgb, modelRow(72).z);
    tips = modelRow(93);
    strand = texel * vec2(4, 1);
#if INK
    // Back faces inflated along the normals. Ink fades where locks meet at
    // the parting, and cords are barely wider than the ink of the body.
    float pen = (flags & 8u) != 0 ? 0.15 + 0.85 * smoothstep(0.02, 0.22, strand.y)
        : (flags & 3u) == 2 ? 0.55 : 1;
    float width = min(0.0011 * gl_Position.w, 0.0022) * ink.w * pen;
    gl_Position = projection_view * vec4(world + normalize(world_normal) * width, 1);
#endif
#endif
}
