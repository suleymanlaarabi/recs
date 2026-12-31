// Visibility of a sphere, shared by the cluster, row and placement passes.
layout(local_size_x=64) in;
layout(push_constant,std430) uniform Camera {
    mat4 projection;
    // Perspective: width, height, focal x and y in pixels.
    // Orthographic: width, height, one over the half width, pixels per unit.
    vec4 extent;
    // Perspective: near, far, reversed depth scale and bias.
    // Orthographic: one over the depth range.
    vec4 lens;
    uint count, orthographic, occlusion, first;
    float fineness; // see eng_fineness
};
layout(binding=2,std430) readonly buffer Pyramid { float levels[]; };

// Whether nearer depth covers these pixels. `low` and `high` are inclusive.
bool hidden(vec2 low, vec2 high, float nearest) {
    uvec2 grid = (uvec2(extent.xy)+31)/32*8;
    uint shift = 2, base = 0;
    // The finest level where the bounds span at most four cells.
    for (float reach = max(high.x-low.x,high.y-low.y); shift<5 && reach > float(3u<<shift); ++shift) {
        base += grid.x*grid.y;
        grid /= 2;
    }
    uvec2 lo = uvec2(clamp(low,vec2(0),extent.xy-1)) >> shift;
    uvec2 hi = uvec2(clamp(high,vec2(0),extent.xy-1)) >> shift;
    if (any(greaterThan(hi-lo,uvec2(7)))) return false;
    float test = lens.z/nearest-lens.w;
    for (uint y=lo.y; y<=hi.y; ++y)
        for (uint x=lo.x; x<=hi.x; ++x)
            if (levels[base+y*grid.x+x] <= test + 1e-6) return false;
    return true;
}

// Pixels per unit at the nearest point of the sphere, or zero outside.
float visible_scale(vec3 position, float r) {
    vec4 center = projection*vec4(position,1);
    if (orthographic != 0) {
        bool outside = any(greaterThan(abs(center.xy),vec2(1+r*extent.z))) || center.z-r*lens.x > 1;
        return outside ? 0 : extent.w;
    }
    float z = center.w;
    if (z+r<lens.x || z-r>lens.y) return 0;
    // Distance to the planes of the four sides, also right for a sphere around
    // the plane of the eye, which has no outline to compare with the screen.
    vec2 side = 2*extent.zw/extent.xy;
    if (any(greaterThan(abs(center.xy)-z,r*sqrt(1+side*side)))) return 0;
    float nearest = max(z-r,lens.x);
    if (occlusion != 0 && z>r) {
        vec2 delta = center.xy*vec2(0.5,-0.5)*extent.xy/z;
        // Conservative bounds account for variation of the perspective divisor.
        vec2 radius = (extent.zw+abs(delta))*r/nearest + 1;
        vec2 pixel = delta+extent.xy*0.5;
        if (hidden(pixel-radius,pixel+radius,nearest)) return 0;
    }
    return extent.w/nearest;
}

vec3 rotate(vec4 q, vec3 v) {
    vec3 t = 2*cross(q.xyz,v);
    return v+q.w*t+cross(q.xyz,t);
}

// A second test for boxes, whose sphere is often much larger. The outline must
// contain the center of a pixel and show in front of the known depth.
bool box_visible(vec3 center, vec4 q, vec3 scale) {
    vec4 c = projection*vec4(center,1);
    vec4 x = projection*vec4(rotate(q,vec3(scale.x*0.5,0,0)),0);
    vec4 y = projection*vec4(rotate(q,vec3(0,scale.y*0.5,0)),0);
    vec4 z = projection*vec4(rotate(q,vec3(0,0,scale.z*0.5)),0);
    float nearest = c.w-abs(x.w)-abs(y.w)-abs(z.w);
    if (orthographic == 0 && nearest <= lens.x) return true;
    vec2 low = vec2(1e30), high = vec2(-1e30);
    for (int i=0; i<8; ++i) {
        vec4 p = c + ((i&1)!=0 ? x : -x) + ((i&2)!=0 ? y : -y) + ((i&4)!=0 ? z : -z);
        vec2 at = p.xy/p.w;
        low = min(low,at);
        high = max(high,at);
    }
    // To pixels, with a margin for the snapping of the rasterizer.
    vec2 first = (vec2(low.x,-high.y)*0.5+0.5)*extent.xy - 0.02;
    vec2 last = (vec2(high.x,-low.y)*0.5+0.5)*extent.xy + 0.02;
    if (any(greaterThan(ceil(first-0.5),floor(last-0.5)))) return false;
    if (any(lessThan(last,vec2(0))) || any(greaterThan(first,extent.xy))) return false;
    return occlusion == 0 || !hidden(first,last,nearest);
}

// The bounding sphere of each mesh, zero for shapes that fill the unit box.
layout(binding=7,std430) readonly buffer Shapes { vec4 shapes[]; };

// Match eng_pose_bounds, including the vertex quantization margin. Move
// `center` to the middle of the mesh and return its radius.
float mesh_bounds(uint mesh, inout vec3 center, vec4 q, vec3 scale) {
    vec3 size = abs(scale);
    if (mesh > 5 && shapes[mesh].w > 0) {
        center += rotate(q,scale*shapes[mesh].xyz);
        return shapes[mesh].w*max(size.x,max(size.y,size.z));
    }
    float radial = max(size.x,size.z);
    return mesh == 2 ? 0.50003 * max(radial,size.y)
         : (mesh == 1 || mesh == 4) ? 0.50003 * length(vec2(radial,scale.y))
         : length(scale)*0.5;
}

// Every draw takes eight words: an indexed indirect command, its boxes and
// its layers.
const uint DRAW_WORDS = 8;

// Match eng_level: the draw of this size among those of its batch.
uint mesh_level(uint levels, float pixels) {
    pixels *= fineness;
    uint level = uint(pixels<=104)+uint(pixels<=26)+uint(pixels<=6.56)+uint(pixels<=3.73);
    return levels>>(1+3*level)&7;
}
