#version 450
// The light that near solids hide from every point, from the depth of the view.
// The first pass measures it on every second pixel. APPLY smooths the result and
// multiplies the scene by it.
layout(binding=7,std140) uniform Contact {
    vec4 shape;    // Radius, strength, near and far.
    vec4 lens;     // Width and height of the view at a depth of one, pixels per unit, encode.
    vec4 viewport; // Origin and inverse size.
};
layout(binding=12) uniform sampler2D scene_depth;
layout(location=0) out vec4 pixel;

float view_depth(float depth) {
    return depth > 0 ? shape.z*shape.w/mix(shape.z,shape.w,depth) : 1e6;
}
#if APPLY
layout(binding=13) uniform sampler2D contact;
void main() {
    float z = view_depth(texelFetch(scene_depth, ivec2(gl_FragCoord.xy), 0).r);
    float slope = max(abs(dFdxFine(z)), abs(dFdyFine(z)));
    // The sixteen nearest samples hold every direction of the pattern once.
    vec2 texel = 1/vec2(textureSize(contact,0)), at = (gl_FragCoord.xy-viewport.xy)*0.5*texel;
    float total = 0, weight = 0, limit = 0.02*z + 4*slope;
    for (int i = 0; i < 4; ++i) {
        vec2 corner = at + vec2(2*(i&1)-1, (i&2)-1)*texel;
        vec4 near = step(abs(textureGather(contact, corner, 1) - z), vec4(limit));
        total += dot(near, textureGather(contact, corner, 0));
        weight += dot(near, vec4(1));
    }
    float light = weight > 0 ? total/weight : 1;
    pixel = vec4(vec3(lens.w > 0 ? pow(light, 1/2.2) : light), 1);
}
#else
vec3 point_at(ivec2 p, float z) {
    vec2 uv = (vec2(p)+0.5-viewport.xy)*viewport.zw;
    return vec3((2*uv.x-1)*lens.x, (1-2*uv.y)*lens.y, 1)*z;
}
vec3 point_at(ivec2 p) { return point_at(p, view_depth(texelFetch(scene_depth, p, 0).r)); }
void main() {
    ivec2 low = ivec2(viewport.xy), high = low + ivec2(1/viewport.zw+0.5) - 1;
    ivec2 cell = ivec2(gl_FragCoord.xy), p = min(low + 2*cell, high);
    vec3 here = point_at(p);
    pixel = vec4(1, min(here.z, 60000), 0, 1);
    float reach = shape.x*lens.z/here.z;
    // Too far to show, or the background.
    if (reach < 1.5) return;
    float shown = min(reach-1.5, 1);
    reach = min(reach, 96);
    // The side that stays on the same surface gives the slope.
    vec3 l = here-point_at(max(p-ivec2(1,0),low)), r = point_at(min(p+ivec2(1,0),high))-here;
    vec3 u = here-point_at(max(p-ivec2(0,1),low)), d = point_at(min(p+ivec2(0,1),high))-here;
    vec3 dx = p.x > low.x && (abs(l.z) < abs(r.z) || p.x == high.x) ? l : r;
    vec3 dy = p.y > low.y && (abs(u.z) < abs(d.z) || p.y == high.y) ? u : d;
    vec3 normal = normalize(cross(dx, dy));
    if (dot(normal, here) > 0) normal = -normal;
    float turn = float(((cell.x&3)*4 + (cell.y&3)*7 + ((cell.x^cell.y)&1)*2)&15)*(6.2831853/16);
    float range = shape.x*shape.x, hidden = 0;
    const int COUNT = 10;
    for (int i = 0; i < COUNT; ++i) {
        float t = (i+0.5)/COUNT, angle = turn + i*2.3999632;
        ivec2 q = p + ivec2(round(max(t*reach,1)*vec2(cos(angle),sin(angle))));
        if (any(lessThan(q,low)) || any(greaterThan(q,high))) continue;
        vec3 v = point_at(q)-here;
        float far = dot(v,v), fall = max(1-far/range, 0);
        // The slack hides the steps of depth and of flat facets.
        hidden += fall*max(dot(v,normal)-0.004*here.z-0.02*shape.x,0)*inversesqrt(far+1e-8);
    }
    pixel.r = 1-clamp(3.2*shape.y*shown*hidden/COUNT, 0, min(shape.y,1));
}
#endif
