#version 450
// The light that near solids hide from every point, from the depth of the view.
// It changes slowly, so it is measured on a grid of a few pixels per cell:
// STAGE 0 copies the depth of every cell, 1 measures the light, 2 smooths it
// and 3 multiplies the scene by it, up to the edges of the full depth.
layout(binding=7,std140) uniform Contact {
    vec4 shape;    // Radius, strength, near and far.
    vec4 lens;     // Width and height of the view at a depth of one, pixels per unit, encode.
    vec4 viewport; // Origin and inverse size.
    vec4 grid;     // Pixels per cell.
};
layout(binding=12) uniform sampler2D scene_depth;
layout(location=0) out vec4 pixel;

float view_depth(float depth) {
    return depth > 0 ? shape.z*shape.w/mix(shape.z,shape.w,depth) : 1e6;
}
ivec2 low() { return ivec2(viewport.xy); }
ivec2 high() { return low() + ivec2(1/viewport.zw+0.5) - 1; }
ivec2 cell_pixel(ivec2 cell) { return min(low() + int(grid.x)*cell + int(grid.x)/2, high()); }

#if STAGE == 0
void main() {
    pixel = vec4(min(view_depth(texelFetch(scene_depth, cell_pixel(ivec2(gl_FragCoord.xy)), 0).r), 60000));
}
#elif STAGE == 1
layout(binding=13) uniform sampler2D cell_depth;
vec3 point_at(ivec2 p, float z) {
    vec2 uv = (vec2(p)+0.5-viewport.xy)*viewport.zw;
    return vec3((2*uv.x-1)*lens.x, (1-2*uv.y)*lens.y, 1)*z;
}
vec3 point_at(ivec2 p) { return point_at(p, view_depth(texelFetch(scene_depth, p, 0).r)); }
void main() {
    ivec2 low = low(), high = high(), cell = ivec2(gl_FragCoord.xy), p = cell_pixel(cell);
    ivec2 cells = textureSize(cell_depth, 0);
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
        ivec2 c = cell + ivec2(round(max(t*reach/grid.x,1)*vec2(cos(angle),sin(angle))));
        if (any(lessThan(c,ivec2(0))) || any(greaterThanEqual(c,cells))) continue;
        vec3 v = point_at(cell_pixel(c), texelFetch(cell_depth, c, 0).r)-here;
        float far = dot(v,v), fall = max(1-far/range, 0);
        // The slack hides the steps of depth and of flat facets.
        hidden += fall*max(dot(v,normal)-0.004*here.z-0.02*shape.x,0)*inversesqrt(far+1e-8);
    }
    pixel.r = 1-clamp(3.2*shape.y*shown*hidden/COUNT, 0, min(shape.y,1));
}
#elif STAGE == 2
layout(binding=13) uniform sampler2D contact;
void main() {
    // Half weights at both ends count every direction of the pattern once.
    ivec2 cell = ivec2(gl_FragCoord.xy), last = textureSize(contact, 0) - 1;
    float z = texelFetch(contact, cell, 0).g;
    float slope = max(abs(dFdxFine(z)), abs(dFdyFine(z))), limit = 0.02*z + 2*slope;
    float total = 0, weight = 0;
    for (int y = -2; y <= 2; ++y)
        for (int x = -2; x <= 2; ++x) {
            vec2 near = texelFetch(contact, clamp(cell + ivec2(x,y), ivec2(0), last), 0).rg;
            float w = (abs(x) == 2 ? 0.5 : 1)*(abs(y) == 2 ? 0.5 : 1)*step(abs(near.g - z), limit);
            total += w*near.r;
            weight += w;
        }
    pixel = vec4(total/weight, z, 0, 1);
}
#else
layout(binding=13) uniform sampler2D contact;
void main() {
    float z = view_depth(texelFetch(scene_depth, ivec2(gl_FragCoord.xy), 0).r);
    float slope = max(abs(dFdxFine(z)), abs(dFdyFine(z)));
    vec2 at = (floor(gl_FragCoord.xy) - viewport.xy - floor(grid.x/2))/grid.x;
    vec2 corner = (floor(at)+1)/vec2(textureSize(contact, 0)), f = fract(at);
    vec4 lights = textureGather(contact, corner, 0);
    if (min(min(lights.x,lights.y),min(lights.z,lights.w)) == 1) discard;
    vec4 near = vec4((1-f.x)*f.y, f.x*f.y, f.x*(1-f.y), (1-f.x)*(1-f.y)) + 1e-3;
    near *= step(abs(textureGather(contact, corner, 1) - z), vec4(0.02*z + grid.x*slope));
    float weight = dot(near, vec4(1)), light = weight > 0 ? dot(near, lights)/weight : 1;
    pixel = vec4(vec3(lens.w > 0 ? pow(light, 1/2.2) : light), 1);
}
#endif
