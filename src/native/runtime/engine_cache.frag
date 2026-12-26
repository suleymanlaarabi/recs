#version 450
layout(location=0) flat in uint row;
#if BOX
flat
#endif
layout(location=1) in vec3 normal;
layout(location=0) out uvec2 surface;

void main() {
    // Octahedral normal plus a stable material reference. Row zero is sky.
    vec3 n = normal / (abs(normal.x) + abs(normal.y) + abs(normal.z));
    if (n.z < 0) n.xy = (1-abs(n.yx)) * mix(vec2(-1),vec2(1),greaterThanEqual(n.xy,vec2(0)));
    surface = uvec2(row+1, packSnorm2x16(n.xy));
}
