#version 450
layout(set=2,binding=0) uniform sampler2D scene_depth;
layout(set=3,binding=0,std140) uniform Output { vec4 options; };
layout(location=0) in vec3 uv;
layout(location=1) in vec4 color;
layout(location=0) out vec4 pixel;

float hash(vec2 p) {
    vec3 q = fract(p.xyx*vec3(0.1031,0.1030,0.0973));
    q += dot(q,q.yzx+33.33);
    return fract((q.x+q.y)*q.z);
}
float noise(vec2 p) {
    vec2 cell = floor(p), f = fract(p);
    return mix(mix(hash(cell),hash(cell+vec2(1,0)),f.x),
               mix(hash(cell+vec2(0,1)),hash(cell+1),f.x),f.y);
}
void main() {
    if (gl_FragCoord.z > texelFetch(scene_depth, ivec2(gl_FragCoord.xy),0).r) discard;
    float x = abs(uv.x), age = uv.y;
    float a = 1-smoothstep(0.17,1,age);
    vec3 tint = color.rgb;
    if (uv.z > 0) {
        vec2 st = vec2(uv.x*(1+age),age*4-options.y*0.65);
        float n = noise(st*4.3);
        float bubbles = noise(st*vec2(17,12)+n*3);
        float edge = abs(x - (0.79+(n-0.5)*0.21));
        float ridge = 1-smoothstep(0.015,0.155,edge);
        float wash = (1-smoothstep(0.04,0.6,x))*(1-age)*uv.z;
        float foam = smoothstep(0.57,0.69,0.62*ridge + 0.51*wash + 0.54*bubbles + 0.34*n - 0.23*age);
        float haze = (ridge*0.48+wash*0.56+0.13*n);
        tint *= mix(vec3(0.17,0.89,0.94),vec3(1),foam);
        a *= mix(haze,1,foam)*(1-smoothstep(0.87,1,x));
    } else {
        a *= 1-smoothstep(0.7,1,x);
    }
    pixel = vec4(options.x > 0 ? pow(tint,vec3(1.0/2.2)) : tint, a*color.a);
}
