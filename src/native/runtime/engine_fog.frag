#version 450
#extension GL_GOOGLE_include_directive : require
#include "engine_fog.glsl"
layout(binding=12) uniform sampler2D scene_depth;
layout(location=0) out vec4 pixel;
layout(location=1) out vec4 glow_pixel;
void main() {
    vec2 uv = (gl_FragCoord.xy-fog_viewport.xy)*fog_viewport.zw;
    vec3 ray = fog_forward.xyz + fog_right.xyz*(2*uv.x-1) + fog_up.xyz*(1-2*uv.y);
    float depth = texelFetch(scene_depth, ivec2(gl_FragCoord.xy), 0).r;
    float near = fog_right.w, far = fog_up.w;
    // Nothing covers the background: its ray goes on.
    ray *= depth > 0 ? near*far/mix(near,far,depth) : 1e6;
    float amount = 1-fog_clarity(ray);
    vec3 color = fog_color.rgb;
    if (fog_shape.z > 0)
        color = mix(1.055*pow(color,vec3(1.0/2.4))-0.055, color*12.92, lessThanEqual(color,vec3(0.0031308)));
    pixel = vec4(color, amount);
    glow_pixel = vec4(0,0,0,amount);
}
