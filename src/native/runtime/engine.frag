#version 450
#if WATER || SURFACE
#extension GL_GOOGLE_include_directive : require
#endif
#if SURFACE
#extension GL_EXT_nonuniform_qualifier : require
#endif
#if WATER
#include "engine_waves.glsl"
#include "engine_fog.glsl"
#endif
#ifndef RELIGHT
#define RELIGHT 0
#endif
#ifndef WATER
#define WATER 0
#endif
#if DEPTH
void main() {}
#else
layout(location = 0) out vec4 pixel;
#if GLOW
layout(location = 1) out vec3 glow_pixel;
#endif
#if AVATAR
layout(constant_id = 0) const bool CUT = false;
layout(binding = 12) uniform sampler2D atlas;
layout(location = 0) in vec2 uv;
layout(location = 1) in vec3 world_position;
layout(location = 2) in vec3 world_normal;
layout(location = 5) flat in vec4 shade; // Shadow tint and terminator shift.
layout(location = 6) flat in vec4 rim;   // Rim color and shading sharpness.
layout(location = 7) in vec3 to_eye;
layout(location = 4) in vec2 strand;
layout(location = 8) flat in uint flags;  // Region | contour << 2 | lock << 3.
layout(location = 9) flat in vec4 hair;   // Color of the hair and shading style.
layout(location = 10) flat in vec4 tips;
layout(location = 11) flat in vec4 ink;   // Color and width.
vec3 lit_color;
const vec4 emission = vec4(0);
#elif RELIGHT
layout(binding=12) uniform usampler2D surfaces;
layout(binding=13) uniform sampler2D depths;
layout(binding=16,std430) readonly buffer Materials { uvec4 data[]; };
layout(binding=7,std140) uniform Camera {
    vec4 right, up, back, origin;
    uvec4 mask;
};
vec3 world_position;
#else
#if BOX
#define FACE flat
#else
#define FACE
#endif
#if SURFACE
layout(location = 0) FACE in vec3 vertex_color;
vec3 lit_color;
#else
layout(location = 0) FACE in vec3 lit_color;
#endif

#if LOCAL || SHADOW || WATER || SURFACE
layout(location = 1) in vec3 world_position;
layout(location = 2) FACE in vec3 world_normal;
#endif
#if GLOW
layout(location = 4) flat in vec4 emission;

#endif

#endif
#if SURFACE
layout(location = 5) flat in uint material;
layout(location = 6) in vec3 local_position;
layout(location = 7) in vec2 surface_uv;
#endif
#if LOCAL && !RELIGHT
layout(location = 3) flat in uvec2 mesh_layers;
#endif
#if SHADOW
layout(binding = 8) uniform sampler2DShadow near_shadow;
layout(binding = 9) uniform sampler2DShadow far_shadow;
layout(binding = 10) uniform sampler2DShadow spot_shadow_0;
layout(binding = 11) uniform sampler2DShadow spot_shadow_1;
layout(binding = 6, std140) uniform Shadows {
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
layout(binding = 14, std430) readonly buffer Tiles { uint tiles[]; };
layout(binding = 15, std430) readonly buffer Lights { Light lights[]; };
#endif

layout(binding = 5, std140) uniform Output {
    vec4 output_options; // Encode, tile columns, pixel origin x/y.
#if LOCAL || SHADOW || RELIGHT || AVATAR || SURFACE
    vec4 light_direction;
    vec4 light_color;
    vec4 ambient_sky, ambient_ground;
#endif
#if SURFACE
    vec4 eye_time;
#endif
};
#if SURFACE
// 0 hides everything behind, 1 cuts holes, 2 lets it show through.
layout(constant_id = 0) const uint SHEER = 0;
#include "engine_material.glsl"
#else
#define shape normal
#endif
#if LOCAL || SHADOW || RELIGHT || AVATAR || SURFACE
// The uniform light, from the color above to the color below.
vec3 ambient(vec3 normal) {
    return ambient_ground.rgb + (ambient_sky.rgb - ambient_ground.rgb) * (0.5 + 0.5 * normal.y);
}
#endif

#if SHADOW
float filtered_shadow(sampler2DShadow map, vec3 coordinate, float step_size) {
#if WATER
    return texture(map,coordinate);
#else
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
#endif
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
        case 0: return filtered_shadow(near_shadow, coordinate, 1.0 / float(textureSize(near_shadow, 0).x));
        case 1: return filtered_shadow(far_shadow, coordinate, 1.0 / float(textureSize(far_shadow, 0).x));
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

#if WATER
layout(binding=12) uniform sampler2D scene_depth;
layout(location=4) flat in vec4 shallow_color;
layout(location=5) flat in vec4 foam_color;
layout(location=6) flat in vec4 camera;
layout(location=8) flat in vec4 sun;
layout(location=9) flat in vec3 sunlight;
layout(location=10) flat in vec3 sea;
layout(location=11) flat in vec3 sky;
layout(location=7) flat in vec4 wave_phase;

#endif

void main() {
#if AVATAR
    vec4 texel = texture(atlas, uv);
    if (CUT && texel.a < 0.5) discard;
    lit_color = texel.rgb;
#endif
#if RELIGHT
    ivec2 coord = ivec2(gl_FragCoord.xy);
    uvec4 hit = texelFetch(surfaces, coord, 0);
    if (hit.x == 0) discard;
    float depth = texelFetch(depths, coord, 0).r;
    gl_FragDepth = depth;
    vec2 ndc = gl_FragCoord.xy * vec2(right.w, up.w) + vec2(-1,1);
    float view_depth = origin.w/(depth+back.w);
    world_position = origin.xyz + (right.xyz*ndc.x + up.xyz*ndc.y - back.xyz) * view_depth;
    vec2 xy = unpackSnorm2x16(hit.y);
    vec3 world_normal = vec3(xy, 1-abs(xy.x)-abs(xy.y));
    world_normal.xy -= clamp(-world_normal.z,0,1)*mix(vec2(-1),vec2(1),greaterThanEqual(xy,vec2(0)));
    uint base = (hit.x-1)*4;
    vec3 lit_color = vec3(unpackHalf2x16(data[base].w),unpackHalf2x16(data[base+2].w).x);
    if (hit.z != 0) {
        vec3 paint = unpackUnorm4x8(hit.z).rgb;
        lit_color = mix(paint/12.92, pow((paint+0.055)/1.055, vec3(2.4)), greaterThan(paint, vec3(0.04045)));
    }
    uvec4 glow = data[base+3];
    vec2 bi = unpackHalf2x16(glow.y);
    vec4 emission = vec4(vec3(unpackHalf2x16(glow.x),bi.x)*bi.y,bi.y);
    uvec2 mesh_layers = glow.zw & mask.xy;
#endif
#if LOCAL && !RELIGHT
    float view_depth = 1 / gl_FragCoord.w;
#endif
#if SURFACE
    lit_color = vertex_color;
#endif
    vec3 color = lit_color;
#if WATER
    // The depth test has already rejected hidden water.
    float footprint = length(fwidth(world_position.xz))/sea.y;
    float near = 1-smoothstep(0.02,0.24,footprint);
    vec3 v = normalize(camera.xyz-world_position);
    vec3 wave = waveField(world_position.xz,sea,wave_phase,footprint);
    vec3 surface = normalize(vec3(-wave.y,mix(13.0,4.2,near),-wave.z));
    // Height of the water above whatever lies behind it.
    float depth = texelFetch(scene_depth, ivec2(gl_FragCoord.xy), 0).r;
    float behind = camera.w * shallow_color.w / mix(camera.w, shallow_color.w, depth);
    float gap = max(0,(camera.y-world_position.y)*(behind*gl_FragCoord.w-1));
    // Clear water over shoals, then two soft tones that follow the swell.
    color = mix(color,shallow_color.rgb,exp(-2.4*gap));
    // Broad calm and rough areas keep the open sea from looking tiled.
    vec2 drift = sin(world_position.xz*(vec2(0.31,0.23)/sea.y)
        + 1.3*sin(world_position.zx*(vec2(0.19,0.27)/sea.y)));
    float rough = 0.5+0.25*(drift.x+drift.y);
    float tone = smoothstep(-0.10,0.34,wave.x)*mix(0.12+0.40*rough,1,near) + 0.35*(1-near)*(1-rough);
    color = mix(color*0.88,mix(color,shallow_color.rgb,0.17)*1.06,tone);
    // Thin bright threads run along the crests close to the viewer.
    float thread = abs(wave.x-0.31+0.09*wave.y);
    float width = 0.022+0.9*footprint;
    color += (0.08+0.17*rough)*near*shallow_color.rgb*(1-smoothstep(width*0.4,width*1.6,thread));
    if (foam_color.w > 0) {
        // A solid lip against every solid, then one broken line farther out.
        float edge = gap/foam_color.w + 0.55*wave.x;
        float foam = 1-smoothstep(0.75,1.05,edge);
        foam += 0.6*(1-smoothstep(0.10,0.30,abs(edge-1.9)))*smoothstep(-0.05,0.25,wave.y);
        color = mix(color,foam_color.rgb,clamp(foam,0,1));
    }
#if !LOCAL && !SHADOW
    color *= sky+sunlight*max(0,sun.y);
#endif
#endif
#if LOCAL || SHADOW || AVATAR || SURFACE
    // The full-screen clear triangle carries a zero normal.
    if (dot(world_normal, world_normal) > 0) {
        vec3 normal = normalize(world_normal);
#if AVATAR
        // Mirror mtoon.wesl of mz2, under the lights of the scene.
        // A shadow map darkens like the unlit side.
        uint region = flags & 3u;
        bool lock = (flags & 8u) != 0, sculpted = lock && strand.x >= 1.5;
        bool skin = region == 0 && hair.w == 1;
        if (lock) lit_color = mix(hair.rgb, tips.rgb, sculpted ? clamp(strand.y * 2 - 1, 0, 1) * tips.w : 0);
        if (hair.w == 3) lit_color = vec3(dot(lit_color, vec3(0.30, 0.59, 0.11)));
        if (skin) lit_color = min(lit_color * 1.15, vec3(1));
        // Seen from inside, a lock is in its own shadow.
        if (!gl_FrontFacing && !lock) normal = -normal;
        vec3 view = normalize(to_eye);
        float facing = dot(normal, light_direction.xyz), toward = dot(normal, view);
        float feather = max(0.005, (1 - rim.w) * 0.5);
        float tone = smoothstep(-feather, feather, facing + shade.w);
        if (hair.w == 2) {
            float w = max(0.022, 1 - rim.w), x = facing + shade.w;
            tone = 0.42 * smoothstep(-0.24 - w, -0.24 + w, x) + 0.58 * smoothstep(0.13 - w, 0.13 + w, x);
        }
        if (lock) tone *= smoothstep(-0.30, -0.22, toward);
        if (sculpted) tone *= smoothstep(2.23, 2.27, strand.x);
#if SHADOW
        if (tone > 0 && shadow_enabled.x + shadow_enabled.y > 0)
            tone *= sun_visibility(normal, max(facing, 0.05));
#endif
        vec3 base = lit_color;
        if (skin) {
            // A soft highlight on curved skin.
            vec3 halfway = normalize(view + light_direction.xyz + vec3(1e-5));
            lit_color += min(base, 1 - base) * (0.12 * smoothstep(0.985, 1.0, dot(normal, halfway)) * tone);
        } else if (lock && hair.w != 0) {
            // One band of light around the head, notched on every lock.
            float notch = abs(fract(strand.x * 2) - 0.5) * 0.10, height = normal.y - 0.30 * view.y;
            float mark = sculpted ? smoothstep(2.73, 2.77, strand.x)
                : smoothstep(0.50 + notch, 0.515 + notch, height) * smoothstep(0.62, 0.66, toward)
                    * (1 - smoothstep(0.635 - notch * 0.5, 0.65 - notch * 0.5, height));
            vec3 shine = hair.w == 3 ? vec3(1) : min(base * 1.9 + 0.10, vec3(1));
            lit_color = mix(lit_color, shine, mark * tone * (hair.w == 3 ? 0.90 : 0.75));
        }
        // Ink on the edges of surfaces without a contour of their own.
        if (ink.w > 0.01 && region != 3 && (flags & 4u) == 0) {
            float limit = clamp((skin ? 0.105 : 0.14) * ink.w, 0, 0.35);
            float amount = 1 - smoothstep(limit * 0.55, limit, clamp(toward, 0, 1));
            lit_color = mix(lit_color, hair.w == 3 ? ink.rgb : base * ink.rgb * 0.35,
                            amount * clamp(ink.w * 0.72, 0, 0.92));
        }
        float edge = 1 - clamp(toward, 0, 1);
        // Strong lights keep the ratio of both tones instead of burning whites.
        vec3 full = light_direction.w + light_color.rgb;
        vec3 lighting = (ambient(normal)
            + light_color.rgb * (mix(shade.rgb * 0.7, vec3(1), tone) + rim.rgb * (edge * edge * edge * edge)))
            / max(1, max(full.r, max(full.g, full.b)));
#else
#if SURFACE
        // The shape casts the shadows, the relief only bends the light.
        const vec3 shape = normal;
        vec3 view = vec3(0), shine = vec3(0);
        if (material != 0) {
            view = normalize(eye_time.xyz - world_position);
            // The inside of a cloth is lit as its outside.
            if (SHEER == 2 && dot(normal, view) < 0) normal = -normal;
            normal = shade_material(normal);
            if (SHEER == 1 && recs_alpha < 0.5 || SHEER == 2 && recs_alpha <= 0) discard;
        }
#endif
        float diffuse = max(dot(normal, light_direction.xyz), 0);
#if SHADOW
        if (shadow_enabled.x + shadow_enabled.y > 0) {
#if SURFACE
            float toward = dot(shape, light_direction.xyz);
            diffuse *= clamp(toward * 8, 0, 1);
            if (diffuse > 0) diffuse *= sun_visibility(shape, toward);
#else
            diffuse *= sun_visibility(normal, diffuse);
#endif
        }
#endif
        vec3 lighting = ambient(normal) + light_color.rgb * diffuse;
#if SURFACE
        // Two tones: the shadow maps darken like the side away from the light.
        if (recs_toon > 0) {
            float soft = max((1 - recs_toon) * 0.5, 0.01);
            float tone = smoothstep(-soft, soft, dot(normal, light_direction.xyz) - 0.05 + recs_limit);
#if SHADOW
            if (tone > 0 && shadow_enabled.x + shadow_enabled.y > 0)
                tone *= sun_visibility(shape, max(dot(shape, light_direction.xyz), 0.05));
#endif
            float edge = 1 - clamp(dot(normal, view), 0, 1);
            edge *= edge;
            lighting = ambient(vec3(0, 0, 1))
                + light_color.rgb * (mix(recs_shade_color, vec3(1), tone) + recs_rim * (edge * edge * tone));
        }
        if (recs_shiny) {
            shine = light_color.rgb * diffuse * highlight(normal, view, light_direction.xyz)
                + ambient(reflect(-view, normal)) * lit_color * recs_metallic;
        }
#endif
#endif
#if LOCAL
        uvec2 tile = uvec2(gl_FragCoord.xy - output_options.zw) / 32u;
        float bin = (view_depth - uintBitsToFloat(tiles[2])) * uintBitsToFloat(tiles[1]);
        uint words = tiles[0];
        uint entry = 259u + (tile.y * uint(output_options.y) + tile.x) * words;
        uint span = bin >= 0 && bin < 256 ? tiles[3u + uint(bin)] : 1u;
        uint first = span & 65535u, last = span >> 16;
        for (uint i = first; i <= last; ++i) {
            // Skip to the next light of this tile.
            uint rest = tiles[entry + i / 32u] >> (i % 32u);
            if (rest == 0) {
                i |= 31u;
                continue;
            }
            i += uint(findLSB(rest));
            if (i > last)
                break;
            Light light = lights[i];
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
                lambert *= shadow_at(slot, shape, lambert);
#endif
            lighting += light.color_slot.rgb * (lambert * falloff * falloff * cone);
#if SURFACE
            if (recs_shiny)
                shine += light.color_slot.rgb * (lambert * falloff * falloff * cone) * highlight(normal, view, direction);
#endif
        }
#endif
#if AVATAR
        color = lit_color;
#endif
#if SURFACE
        color = lit_color * (lighting * (1 - recs_metallic) + recs_glow) + shine;
#else
        color *= lighting;
#endif
#if GLOW
        color = max(color, lit_color * min(emission.w, 1));
#endif
    }
#endif
#if WATER
    // The sky takes over toward the horizon and dims with the scene lights.
    float facing = 1-clamp(dot(v,surface),0,1);
    float rim = facing*facing*facing*facing;
    vec3 day = sky + max(sunlight.x,max(sunlight.y,sunlight.z))*0.72;
    vec3 horizon = fog_color.w > 0 ? fog_color.rgb : vec3(0.36,0.71,0.86)*min(day,vec3(1));
    color = mix(color,horizon,0.80*rim);
    // Crisp glints close by. They widen into a soft path far away.
    float glint = dot(reflect(-v,surface),sun.xyz);
    color += sunlight*(0.55*near*smoothstep(0.986,0.992,glint)
        + 0.22*(1-near)*smoothstep(0.90,1.0,glint));
    color = fogged(color, world_position);
#endif
#if RELIGHT && !LOCAL && !SHADOW
    vec3 normal = normalize(world_normal);
    float diffuse = max(dot(normal,light_direction.xyz),0);
    color = max(lit_color*(ambient(normal)+light_color.rgb*diffuse),lit_color*min(emission.w,1));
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
#if SURFACE
    pixel = vec4(clamp(color, vec3(0), vec3(1)), SHEER == 2 ? recs_alpha : 1);
#else
    pixel = vec4(clamp(color, vec3(0), vec3(1)), 1);
#endif
}
#endif
