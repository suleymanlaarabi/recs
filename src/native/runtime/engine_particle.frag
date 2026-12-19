#version 450
layout(set=2,binding=0) uniform sampler2D scene_depth;
layout(set=3,binding=0,std140) uniform Output { vec4 options; };
layout(location=0) in vec2 uv;
layout(location=1) in vec4 color;
layout(location=0) out vec4 pixel;

void main() {
    if (gl_FragCoord.z < texelFetch(scene_depth,ivec2(gl_FragCoord.xy),0).r) discard;
    float r = dot(uv,uv);
    vec3 tint = color.rgb*(0.94+0.06*uv.y);
    pixel = vec4(options.x > 0 ? pow(tint,vec3(1.0/2.2)) : tint, color.a*(1-smoothstep(0.12,1,r)));
}
