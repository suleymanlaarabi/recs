#version 450
layout(location=0) flat in uint row;
#if BOX
flat
#endif
layout(location=1) in vec3 normal;
#if !BOX
layout(location=2) in vec4 paint;
#endif
// The image keeps the last value only in programs with painted parts.
layout(location=0) out uvec4 surface;

void main() {
    // Octahedral normal plus a stable material reference. Row zero is sky.
    vec3 n = normal / (abs(normal.x) + abs(normal.y) + abs(normal.z));
    if (n.z < 0) n.xy = (1-abs(n.yx)) * mix(vec2(-1),vec2(1),greaterThanEqual(n.xy,vec2(0)));
    uint color = 0;
#if !BOX
    if (paint.a > 0)
        color = packUnorm4x8(vec4(mix(paint.rgb*12.92, 1.055*pow(paint.rgb, vec3(1.0/2.4))-0.055, greaterThan(paint.rgb, vec3(0.0031308))), 1));
#endif
    surface = uvec4(row+1, packSnorm2x16(n.xy), color, 0);
}
