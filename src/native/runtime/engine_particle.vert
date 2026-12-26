#version 450
#extension GL_GOOGLE_include_directive : require
#include "engine_fog.glsl"
layout(binding=3,std140) uniform View { mat4 projection_view; };
struct Source { vec4 origin, travel, tint, shape; };
layout(binding=4,std140) uniform Batch { Source sources[32]; };
layout(location=0) out vec2 uv;
layout(location=1) out vec4 color;

void main() {
    Source s = sources[gl_InstanceIndex];
    int i = gl_VertexIndex / 6, corner = gl_VertexIndex % 6;
    uv = vec2(corner==1 || corner==4 || corner==5, corner==2 || corner==3 || corner==5)*2-1;
    if (s.shape.z < 0) {
        if (float(i) >= -s.shape.z) {
            gl_Position = vec4(2,2,2,1);
            return;
        }
        float age = s.origin.w;
        vec3 r = fract((float(i)+s.shape.w*97)*vec3(0.1031,0.1030,0.0973));
        r += dot(r,r.yzx+33.33);
        vec3 scatter = 2*fract((r.xxy+r.yzz)*r.zyx)-1;
        vec3 p = s.origin.xyz + s.travel.xyz + scatter*s.travel.w;
        mat4 rows = transpose(projection_view);
        gl_Position = projection_view * vec4(p,1);
        gl_Position.xy += uv*mix(s.shape.x,s.shape.y,age)*0.5*vec2(length(rows[0].xyz),length(rows[1].xyz));
        color = vec4(fogged(s.tint.rgb,p),s.tint.a*(1-age));
        return;
    }
    // A new random sample is chosen only at birth, where alpha is zero.
    float slot = fract(float(i)*0.5625 + 0.044*sin(s.shape.w+float(i)*12.7));
    float clock = s.origin.w+slot;
    float age = fract(clock);
    float epoch = floor(s.shape.z*0.5);
    float duty = s.shape.z-2*epoch;
    float cycle = mod(epoch+floor(clock),4096);
    float key = float(i)+cycle*16+s.shape.w*97;
    vec3 rnd = fract(key*vec3(0.1031,0.1030,0.0973));
    rnd += dot(rnd,rnd.yzx+33.33);
    rnd = fract((rnd.xxy+rnd.yzz)*rnd.zyx);
    // Evaluate the draft at birth. A pause leaves older puffs in flight.
    float birth = cycle-slot;
    float draft = sin(birth*2.7+s.shape.w*5)+0.48*sin(birth*5.13+s.shape.w);
    float emission = smoothstep(-0.15,0.15,draft+3.4*duty-1.7);
    float gust = sin(birth*4.4+s.shape.w*7);
    float seed = s.shape.w + rnd.x*6.2831853;
    vec2 wobble = vec2(sin(seed+age*3),cos(seed-age*2));
    vec3 p = s.origin.xyz;
    p.y += s.travel.y*age*(0.78+0.22*rnd.y);
    p.xz += s.travel.xz*age*(0.26+0.62*age+0.12*gust);
    p.xz += wobble*s.travel.w*age;
    float size = mix(s.shape.x,s.shape.y,age)*(0.55+0.45*rnd.z);
    mat4 rows = transpose(projection_view);
    gl_Position = projection_view * vec4(p,1);
    gl_Position.xy += uv*size*0.5*vec2(length(rows[0].xyz),length(rows[1].xyz));
    color = vec4(fogged(s.tint.rgb,p), s.tint.a*emission*(0.76+0.24*gust)*smoothstep(0,0.12,age)*(1-smoothstep(0.28,1,age)));
}
