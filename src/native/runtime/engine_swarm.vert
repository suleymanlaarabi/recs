#version 450
#extension GL_GOOGLE_include_directive : require
#include "engine_fog.glsl"
layout(binding=3,std140) uniform View {
    mat4 projection_view;
    vec4 light_direction, light_color, eye, ambient_sky, ambient_ground;
};
layout(binding=4,std140) uniform Swarm {
    vec4 center;   // Middle of the box and number of shelters.
    vec4 drift;    // Fraction of the box.
    vec4 axes[3];
    vec4 motion;   // What the stretch adds to a particle.
    vec4 tint;
    vec4 shape;    // Size, turbulence, glow, clock.
    vec4 screen;   // Width, height, pixels of one unit at depth one, near plane.
    vec4 shelters[48];
};
#if LOCAL
layout(binding=5,std140) uniform Output { vec4 options; };
struct Light {
    vec4 position_range, color_slot, direction_outer;
    uint layers_lo, layers_hi;
    float blend_scale;
    uint unused;
};
layout(binding=14,std430) readonly buffer Tiles { uint tiles[]; };
layout(binding=15,std430) readonly buffer Lights { Light lights[]; };
#endif
layout(location=0) out vec2 uv;
layout(location=1) out vec4 color;

uvec3 scramble(uvec3 v) {
    v = v*1664525u + 1013904223u;
    v.x += v.y*v.z; v.y += v.z*v.x; v.z += v.x*v.y;
    v ^= v >> 16u;
    v.x += v.y*v.z; v.y += v.z*v.x; v.z += v.x*v.y;
    return v;
}

void main() {
    uint i = uint(gl_VertexIndex)/6u;
    int corner = gl_VertexIndex%6;
    uv = vec2(corner==1 || corner==4 || corner==5, corner==2 || corner==3 || corner==5)*2-1;
    color = vec4(0);
    gl_Position = vec4(2,2,2,1);

    uvec3 bits = scramble(uvec3(i,i^0x9e3779b9u,i*3u+1u));
    vec3 home = vec3(bits >> 8u)*(1.0/16777216.0);
    vec3 more = vec3(bits & 255u)*(1.0/255.0);
    vec3 at = fract(home+drift.xyz)-0.5;
    vec3 p = center.xyz + axes[0].xyz*at.x + axes[1].xyz*at.y + axes[2].xyz*at.z;
    vec3 phase = more*6.2831853;
    float t = shape.w;
    p += shape.y*vec3(sin(t*0.8+phase.x)+0.4*sin(t*1.9+phase.y),
                      0.5*sin(t*1.1+phase.z),
                      cos(t*0.7+phase.y)+0.4*sin(t*1.7+phase.x))*0.7;

    vec4 clip = projection_view*vec4(p,1);
    if (clip.w <= screen.w) return;
    for (int s = 0; s < int(center.w); ++s) {
        vec3 q = vec3(dot(shelters[3*s],vec4(p,1)),dot(shelters[3*s+1],vec4(p,1)),dot(shelters[3*s+2],vec4(p,1)));
        if (all(lessThan(abs(q),vec3(0.5)))) return;
    }

    // A particle under a pixel wide keeps the pixel and loses opacity.
    float radius = 0.5*shape.x*(0.6+0.8*more.x*more.y)*screen.z/clip.w;
    float shown = max(radius,0.75);
    float alpha = tint.a*(radius/shown)*(radius/shown);
    // It appears at the sides of the box, and vanishes in front of the lens.
    vec3 side = smoothstep(vec3(0),vec3(0.08),0.5-abs(at));
    alpha *= side.x*side.y*side.z*smoothstep(0.15,0.8,clip.w);

    vec2 up = vec2(0,1);
    vec4 end = clip;
    if (dot(motion.xyz,motion.xyz) > 0) {
        vec4 tail = projection_view*vec4(p-motion.xyz,1);
        if (tail.w <= screen.w) return;
        vec2 span = (clip.xy/clip.w-tail.xy/tail.w)*screen.xy;
        float reach = length(span);
        if (reach > 1e-3) up = span/reach;
        if (uv.y < 0) end = tail;
    }
    vec2 offset = (vec2(up.y,-up.x)*uv.x + up*uv.y)*shown;
    gl_Position = end + vec4(offset*2/screen.xy*end.w,0,0);

    // Small particles scatter light from every side.
    vec3 light = 0.5*(ambient_sky.rgb+ambient_ground.rgb) + 0.5*light_color.rgb;
#if LOCAL
    vec2 ndc = clip.xy/clip.w;
    if (all(lessThan(abs(ndc),vec2(1)))) {
        uvec2 tile = uvec2((ndc*vec2(0.5,-0.5)+0.5)*screen.xy)/32u;
        float bin = (clip.w-uintBitsToFloat(tiles[2]))*uintBitsToFloat(tiles[1]);
        uint words = tiles[0], entry = 259u+(tile.y*uint(options.y)+tile.x)*words;
        uint span = bin >= 0 && bin < 256 ? tiles[3u+uint(bin)] : 1u;
        uint last = span >> 16;
        for (uint n = span & 65535u; n <= last; ++n) {
            uint rest = tiles[entry+n/32u] >> (n%32u);
            if (rest == 0) { n |= 31u; continue; }
            n += uint(findLSB(rest));
            if (n > last) break;
            Light l = lights[n];
            vec3 d = l.position_range.xyz-p;
            float far2 = dot(d,d), falloff = max(1-far2*l.position_range.w,0);
            float cone = l.blend_scale == 0 ? 1 : clamp((dot(-d*inversesqrt(max(far2,1e-12)),l.direction_outer.xyz)
                -l.direction_outer.w)*l.blend_scale,0,1);
            light += 0.5*l.color_slot.rgb*falloff*falloff*cone;
        }
    }
#endif
    vec3 rgb = min(tint.rgb*mix(light,vec3(1),shape.z),vec3(1));
    color = vec4(fogged(rgb,p),alpha);
}
