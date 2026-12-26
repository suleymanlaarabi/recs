#version 450
layout(location=0) flat in uint row;
#if BOX
flat
#endif
layout(location=1) in vec3 normal;
#if !BOX
layout(location=2) flat in uint paint;
#else
const uint paint = 0;
#endif
// The image keeps the last value only in programs with painted parts.
layout(location=0) out uvec4 surface;

void main() {
    // Octahedral normal plus a stable material reference. Row zero is sky.
    vec3 n = normal / (abs(normal.x) + abs(normal.y) + abs(normal.z));
    if (n.z < 0) n.xy = (1-abs(n.yx)) * mix(vec2(-1),vec2(1),greaterThanEqual(n.xy,vec2(0)));
    surface = uvec4(row+1, packSnorm2x16(n.xy), paint, 0);
}
