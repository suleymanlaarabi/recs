// The compiler replaces the bodies of `recs_shade` by the surfaces of the
// program. It finds these variables and functions by name.
layout(binding = 16, std430) readonly buffer Paints { uint paints[]; };
vec3 recs_position, recs_local, recs_normal, recs_color, recs_shade_color = vec3(0), recs_rim = vec3(0);
vec2 recs_uv;
float recs_pixel, recs_distance, recs_time;
uint recs_material;
float recs_bump = 0, recs_roughness = 1, recs_metallic = 0, recs_sparkle = 0, recs_glow = 0, recs_toon = 0;
float recs_limit = 0, recs_alpha = 1;
bool recs_shiny = false;

// The pictures of the program. Their level of detail follows the uvs of the
// mesh, so that a surface can read them anywhere, in a branch too.
layout(set = 1, binding = 0) uniform sampler2D images[];
vec2 recs_across, recs_along;
vec4 recs_image(uint picture, float u, float v, float repeat) {
    return textureGrad(images[nonuniformEXT(picture)], vec2(u, v) * repeat, recs_across * repeat, recs_along * repeat);
}

uint recs_word(uint at) { return paints[at]; }
uint recs_hash(uint x) {
    x = (x ^ x >> 16) * 0x7feb352du;
    x = (x ^ x >> 15) * 0x846ca68bu;
    return x ^ x >> 16;
}
float recs_linear(float v) { return v <= 0.04045 ? v / 12.92 : pow((v + 0.055) / 1.055, 2.4); }
float recs_coded(float v) { return v <= 0.0031308 ? v * 12.92 : 1.055 * pow(v, 1 / 2.4) - 0.055; }
void recs_shade() {
    recs_color = recs_image(recs_material, recs_time, recs_time, recs_time).rgb;
    recs_bump = recs_coded(recs_linear(float(recs_hash(recs_word(recs_material)))));
}

// Runs the surface of this pixel, then returns the normal bent by its relief.
vec3 shade_material(vec3 normal) {
    vec3 px = dFdxFine(world_position), py = dFdyFine(world_position);
    recs_position = world_position;
    recs_local = local_position;
    recs_normal = normal;
    recs_uv = surface_uv;
    recs_across = dFdx(surface_uv);
    recs_along = dFdy(surface_uv);
    recs_color = lit_color;
    recs_pixel = max(length(px), length(py));
    recs_distance = distance(eye_time.xyz, world_position);
    recs_time = eye_time.w;
    recs_material = material;
    recs_shade();
    lit_color = max(recs_color, vec3(0));
    recs_roughness = clamp(recs_roughness, 0, 1);
    recs_metallic = clamp(recs_metallic, 0, 1);
    recs_toon = clamp(recs_toon, 0, 1);
    recs_shade_color = max(recs_shade_color, vec3(0));
    recs_rim = max(recs_rim, vec3(0));
    recs_alpha = clamp(recs_alpha, 0, 1);
    recs_shiny = recs_roughness < 1 || recs_metallic > 0 || recs_sparkle > 0;
    // The slope of the height along the surface.
    vec3 across = cross(py, normal), along = cross(normal, px);
    float area = dot(px, across);
    vec3 slope = sign(area) * (dFdxFine(recs_bump) * across + dFdyFine(recs_bump) * along);
    vec3 bent = abs(area) * normal - slope;
    float size = dot(bent, bent);
    return size > 0 ? bent * inversesqrt(size) : normal;
}

// Tiny mirrors scattered in the shape, each about one pixel wide at any
// distance. One flashes when it faces halfway between the light and the eye.
float sparkles(vec3 normal, vec3 halfway) {
    float size = exp2(ceil(log2(max(recs_pixel * 3, 0.004))));
    vec3 at = local_position / size;
    ivec3 cell = ivec3(floor(at));
    uint h = recs_hash(uint(cell.x) ^ recs_hash(uint(cell.y) ^ recs_hash(uint(cell.z))));
    if (float(h & 1023u) >= recs_sparkle * 1023) return 0;
    vec3 tilt = vec3(h >> 10 & 127u, h >> 17 & 127u, h >> 24 & 127u) / 63.5 - 1;
    // Flat across the surface, so that the mirror meets the pixels of its cell.
    vec3 away = at - floor(at) - 0.5;
    away -= normal * dot(away, normal);
    float near = 1 - smoothstep(0.3, 0.9, length(away) * size / max(recs_pixel, 0.0013));
    return near * smoothstep(0.985, 0.999, dot(normalize(normal + 0.55 * tilt), halfway));
}

// Light that a source sends to the eye by reflection, for one unit received.
vec3 highlight(vec3 normal, vec3 view, vec3 light) {
    vec3 halfway = normalize(view + light + vec3(1e-5));
    float nh = max(dot(normal, halfway), 0), nv = max(dot(normal, view), 0.05), vh = max(dot(view, halfway), 0);
    float a = max(recs_roughness * recs_roughness, 0.03), a2 = a * a;
    float d = nh * nh * (a2 - 1) + 1;
    float nl = max(dot(normal, light), 0.05);
    // No highlight at all when fully rough.
    float lobe = a2 / (d * d) / (4 * mix(nl * nv, 1, a) + 0.01) * min((1 - recs_roughness) * 4, 1);
    vec3 facing = mix(vec3(0.04), lit_color, recs_metallic);
    float grazing = pow(1 - vh, 5);
    return (facing + (1 - facing) * grazing) * lobe
        + (recs_sparkle > 0 ? 6 * sparkles(normal, halfway) : 0);
}
