#version 450
#extension GL_GOOGLE_include_directive : require
#include "engine_waves.glsl"
#include "engine_fog.glsl"
layout(binding=3,std140) uniform View { mat4 projection_view; };
layout(binding=4,std140) uniform Ribbon {
    vec4 tint, style, eye, waves, phase, samples[33];
};
layout(location=0) out vec3 uv;
layout(location=1) out vec4 color;

void main() {
    // Foam uses a corrugated cross section. Plain trails need one quad per span.
    int spans = style.w > 0 ? 10 : 1;
    int cell = gl_VertexIndex/6, corner = gl_VertexIndex%6;
    int i = cell/spans + int(corner >= 2 && corner != 3);
    int column = cell%spans + int(corner == 1 || corner == 3 || corner == 4);
    vec4 p = samples[i];
    vec3 tangent = samples[max(i-1,0)].xyz - samples[min(i+1,int(style.z))].xyz;
    vec3 up = style.w > 0 ? vec3(0,1,0) : eye.xyz - p.xyz;
    vec3 right = cross(tangent, up);
    right *= inversesqrt(max(dot(right,right),1e-14));
    float x = float(column)*2/spans-1;
    float age = min(p.w,1);
    float width = mix(style.x,style.y,age);
    vec3 world = p.xyz + right*(x*width*0.5);
    if (style.w > 0) {
        float crest = float(abs(column-5)==4);
        float lift = (0.042*crest+0.009)*(1-age)*style.x;
        if (waves.x > 0) lift += displacement(world.xz,eye.xz,waves.xyz,phase);
        world.y += lift;
    }
    gl_Position = projection_view * vec4(world,1);
    uv = vec3(x, age, style.w);
    color = vec4(fogged(tint.rgb,world),tint.a);
    color.a *= smoothstep(0, min(3.0,style.z), style.z-float(i));
}
