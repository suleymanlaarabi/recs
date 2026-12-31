// Surface passes test against the opaque depth and sample it as well. No depth
// copy, normal map, or persistent GPU geometry is needed.
static double eng_surface_time;
typedef struct { eng_vec rgb; float w; } eng_surface_color;
static eng_vec eng_tint(eng_color c)
{
    return (eng_vec){eng_linear(c.r), eng_linear(c.g), eng_linear(c.b)};
}

typedef struct {
    eng_surface_color center, axis_x, axis_z, eye;
    float waves[4];
    eng_surface_color shallow, deep, foam;
    float phase[4];
    uint32_t cols, rows, layers_lo, layers_hi;
} eng_water_uniform;
_Static_assert(sizeof(eng_water_uniform) == 160, "Water uniform layout");
typedef struct {
    eng_water_uniform data;
    uint64_t layers;
    float radius, speed;
} eng_water;
static eng_water *eng_waters;
static size_t eng_water_count, eng_water_capacity;

static void eng_place_water(uint64_t id, eng_pose pose, uint64_t layers, eng_color shallow,
    eng_color deep, eng_color foam, float height, float length, float speed, float width)
{
    if (!eng_finite_vec(pose.position) || !eng_finite_vec(pose.scale) ||
        !(height >= 0 && length > 0 && width >= 0) || !isfinite(height) ||
        !isfinite(length) || !isfinite(speed) || !isfinite(width))
        eng_error("invalid Water transform or wave parameters");
    float x = fabsf(pose.scale.x), z = fabsf(pose.scale.z);
    if (!layers || !x || !z || eng_hidden(id)) return;
    float m[16];
    eng_rotation_matrix(pose.rotation, m);
    eng_waters = eng_reserve(eng_waters, &eng_water_capacity, eng_water_count+1, sizeof(*eng_waters));
    // Draw the lowest sheet first so raised pools and channels cover the sea.
    size_t i = eng_water_count++;
    while (i && eng_waters[i-1].data.center.rgb.y > pose.position.y) {
        eng_waters[i] = eng_waters[i-1];
        --i;
    }
    eng_waters[i] = (eng_water){
        .layers = layers, .radius = 0.5f * (x+z) + height, .speed = speed,
        .data = {
            .center = {pose.position}, .axis_x = {{m[0]*x,m[1]*x,m[2]*x}},
            .axis_z = {{m[8]*z,m[9]*z,m[10]*z}},
            .waves = {height,length}, .shallow = {eng_tint(shallow)},
            .deep = {eng_tint(deep)}, .foam = {eng_tint(foam),width},
            .cols = (uint32_t)fminf(108,ceilf(x*6/length)+1),
            .rows = (uint32_t)fminf(108,ceilf(z*6/length)+1),
            .layers_lo = (uint32_t)layers, .layers_hi = (uint32_t)(layers>>32)
        }
    };
}

typedef struct { eng_vec p; uint32_t ms; } eng_sample;
typedef struct {
    uint64_t id, layers;
    eng_vec center, tint;
    float lifetime, spacing, width, end_width;
    bool foam;
    unsigned head, count;
    eng_sample ring[32];
} eng_trail;
_Static_assert(sizeof(eng_sample) == 16, "Trail sample layout");
static eng_trail *eng_trails;
static size_t eng_trail_count, eng_old_trails, eng_trail_capacity;
static uint32_t eng_surface_ms;

static void eng_place_trail(uint64_t id, eng_pose pose, uint64_t layers, eng_color color,
    float lifetime, float spacing, float width, float end_width, bool foam)
{
    if (!eng_finite_vec(pose.position) || !(lifetime > 0 && spacing > 0 && width >= 0 && end_width >= 0)
        || !isfinite(lifetime) || !isfinite(spacing) || !isfinite(width) || !isfinite(end_width))
        eng_error("invalid Trail position or sampling parameters");
    if (eng_hidden(id)) return;
    // Match in query order. Only structural changes require finding a moved row.
    size_t i = eng_trail_count++, j = i;
    while (j < eng_old_trails && eng_trails[j].id != id) ++j;
    if (j == eng_old_trails) {
        eng_trails = eng_reserve(eng_trails, &eng_trail_capacity, ++eng_old_trails, sizeof(*eng_trails));
        eng_trails[j] = (eng_trail){.id = id};
    }
    if (i != j) {
        eng_trail swap = eng_trails[i];
        eng_trails[i] = eng_trails[j];
        eng_trails[j] = swap;
    }
    eng_trail *t = &eng_trails[i];
    t->center = pose.position;
    t->layers = layers;
    t->tint = eng_tint(color);
    t->lifetime = lifetime;
    t->spacing = spacing;
    t->width = width;
    t->end_width = end_width;
    t->foam = foam;
}

static float eng_distance2(eng_vec a, eng_vec b)
{
    float x = a.x-b.x, y = a.y-b.y, z = a.z-b.z;
    return x*x + y*y + z*z;
}

static void eng_sample_trail(eng_trail *t)
{
    while (t->count && eng_surface_ms - t->ring[(t->head+1-t->count)&31].ms >= t->lifetime*1000)
        --t->count;
    eng_sample prev = t->ring[t->head];
    float d2 = eng_distance2(prev.p, t->center);
    if (!t->count || d2 >= 1024*t->spacing*t->spacing) {
        t->count = 1;
        t->ring[t->head] = (eng_sample){t->center,eng_surface_ms};
        return;
    }
    if (d2 == 0 || d2 < t->spacing*t->spacing) return;
    float step = t->spacing/sqrtf(d2);
    for (unsigned i = 1; i <= 32 && i*step <= 1; ++i) {
        float a = i*step;
        eng_vec p = {prev.p.x + (t->center.x-prev.p.x)*a, prev.p.y + (t->center.y-prev.p.y)*a,
                     prev.p.z + (t->center.z-prev.p.z)*a};
        t->head = (t->head+1)&31;
        t->ring[t->head] = (eng_sample){p, prev.ms + (uint32_t)((eng_surface_ms-prev.ms)*a)};
        if (t->count < 32) ++t->count;
    }
}

typedef struct {
    eng_surface_color origin, travel, tint;
    float size, end_size, lifetime, seed;
} eng_particle_uniform;
_Static_assert(sizeof(eng_particle_uniform) == 64, "Particle uniform layout");
typedef struct {
    eng_particle_uniform data;
    uint64_t layers;
    float radius, duty;
} eng_emitter;
static eng_emitter *eng_emitters;
static size_t eng_emitter_count, eng_emitter_capacity;

static void eng_place_particles(uint64_t id, eng_pose pose, uint64_t layers, eng_color color,
    float lifetime, float rise, float dx, float dz, float spread, float size, float end_size, float opacity, float duty)
{
    if (!eng_finite_vec(pose.position) || !eng_finite_vec(pose.scale) ||
        !(lifetime > 0 && spread >= 0 && size >= 0 && end_size >= 0 && opacity >= 0 && opacity <= 1 && duty >= 0 && duty <= 1))
        eng_error("invalid ParticleEmitter parameters");
    float scale = fabsf(pose.scale.y);
    eng_vec travel = {dx*lifetime*scale,rise*lifetime*scale,dz*lifetime*scale};
    float radius = fabsf(travel.x)+fabsf(travel.y)+fabsf(travel.z)
                 + scale*(2*spread+fmaxf(size,end_size));
    if (!isfinite(radius) || !isfinite(lifetime))
        eng_error("invalid ParticleEmitter extent");
    if (eng_hidden(id) || !layers || !scale || !duty || !opacity || (!size && !end_size)) return;
    eng_emitters = eng_reserve(eng_emitters,&eng_emitter_capacity,eng_emitter_count+1,sizeof(*eng_emitters));
    float seed = (uint32_t)(id*2654435761u)*0x1p-32f;
    eng_emitters[eng_emitter_count++] = (eng_emitter){
        {{pose.position,0},{travel,spread*scale},{eng_tint(color),opacity},size*scale,end_size*scale,lifetime,seed},
        layers,radius,duty
    };
}

typedef struct {
    eng_particle_uniform data;
    uint64_t birth, layers;
    eng_vec acceleration;
    uint32_t count;
    float radius;
} eng_burst_group;

static eng_burst_group *eng_bursts;
static size_t eng_burst_count, eng_burst_capacity;
static uint32_t eng_live_particles, eng_burst_serial;
static uint64_t eng_rejected_bursts, eng_particle_clock;

static double eng_age(const eng_burst_group *b, uint64_t now)
{
    return now >= b->birth ? (now - b->birth) * 1e-9 : 0;
}

static void eng_expire_bursts(uint64_t now)
{
    size_t kept = 0;
    for (size_t i = 0; i < eng_burst_count; i++) {
        eng_burst_group *b = eng_bursts + i;
        if (eng_age(b, now) >= b->data.lifetime) {
            eng_live_particles -= b->count;
            continue;
        }
        if (kept != i) eng_bursts[kept] = *b;
        kept++;
    }
    eng_burst_count = kept;
}

static void eng_place_burst(uint64_t now, eng_vec p, uint32_t count, eng_vec v, float spread,
                       eng_vec a, float life, eng_color color, float size, float end, float opacity, uint64_t layers)
{
    float radius = fmaxf(size,end) + life * (2*spread + fabsf(v.x)+fabsf(v.y)+fabsf(v.z)
                   + 0.5f*life*(fabsf(a.x)+fabsf(a.y)+fabsf(a.z)));
    if (!eng_finite_vec(p) || !isfinite(radius) || !(spread >= 0 && life > 0 && size >= 0 &&
        end >= 0 && opacity >= 0 && opacity <= 1))
        eng_error("invalid ParticleBurst parameters");
    if (!count || !layers || !opacity || (!size && !end)) return;
    if (count > 65536 - eng_live_particles) eng_expire_bursts(now);
    if (count > 65536 - eng_live_particles) {
        eng_rejected_bursts++;
        return;
    }
    eng_live_particles += count;
    eng_bursts = eng_reserve(eng_bursts, &eng_burst_capacity, eng_burst_count+1, sizeof(*eng_bursts));
    float seed = (++eng_burst_serial * 2654435761u) * 0x1p-32f;
    eng_bursts[eng_burst_count++] = (eng_burst_group){
        {{p,0},{v,spread},{eng_tint(color),opacity},size,end,life,seed}, now,layers,a,count,radius
    };
}

// A volume of particles that the vertex shader computes from the clock. The
// drift is a fraction of the box, summed here so that a new velocity never
// makes a particle jump.
enum { ENG_SHELTERS = 16, ENG_SWARM_LIMIT = 1 << 20 };
typedef struct {
    uint64_t id, layers;
    eng_pose pose;
    eng_vec velocity, tint;
    double drift[3];
    float turbulence, size, stretch, opacity, glow;
    uint32_t count;
    bool follow;
} eng_swarm;
typedef struct { uint64_t layers; eng_vec center; float radius, rows[3][4]; } eng_shelter;
static eng_swarm *eng_swarms;
static size_t eng_swarm_count, eng_old_swarms, eng_swarm_capacity;
static eng_shelter *eng_shelters;
static size_t eng_shelter_count, eng_shelter_capacity;
static uint64_t eng_swarm_clock;

static void eng_place_swarm(const eng_volume_op *op, eng_pose pose)
{
    if (!eng_finite_vec(pose.position) || !eng_finite_vec(pose.scale) || !eng_finite_vec(op->velocity)
        || !(op->turbulence >= 0 && op->size >= 0 && op->stretch >= 0 && op->opacity >= 0 && op->opacity <= 1
             && op->glow >= 0 && op->glow <= 1)
        || !isfinite(op->turbulence) || !isfinite(op->size) || !isfinite(op->stretch))
        eng_error("invalid ParticleVolume parameters");
    if (op->count > ENG_SWARM_LIMIT) eng_error("a ParticleVolume holds at most 1,048,576 particles");
    pose.scale = (eng_vec){fabsf(pose.scale.x), fabsf(pose.scale.y), fabsf(pose.scale.z)};
    // Keep the drift of a volume that is only hidden for now.
    const bool shown = !eng_hidden(op->id) && pose.scale.x && pose.scale.y && pose.scale.z && op->size && op->opacity;
    size_t i = eng_swarm_count++, j = i;
    while (j < eng_old_swarms && eng_swarms[j].id != op->id) ++j;
    if (j == eng_old_swarms) {
        eng_swarms = eng_reserve(eng_swarms, &eng_swarm_capacity, ++eng_old_swarms, sizeof(*eng_swarms));
        eng_swarms[j] = (eng_swarm){.id = op->id};
    }
    eng_swarm s = eng_swarms[j];
    eng_swarms[j] = eng_swarms[i];
    s.layers = op->layers;
    s.pose = pose;
    s.velocity = op->velocity;
    s.tint = eng_tint(op->color);
    s.turbulence = op->turbulence;
    s.size = op->size;
    s.stretch = op->stretch;
    s.opacity = op->opacity;
    s.glow = op->glow;
    s.count = shown ? op->count : 0;
    s.follow = op->follow;
    eng_swarms[i] = s;
}

static void eng_place_shelter(uint64_t id, eng_pose pose, uint64_t layers)
{
    if (!eng_finite_vec(pose.position) || !eng_finite_vec(pose.scale)) eng_error("invalid ParticleShelter transform");
    const float size[3] = {fabsf(pose.scale.x), fabsf(pose.scale.y), fabsf(pose.scale.z)};
    if (eng_hidden(id) || !size[0] || !size[1] || !size[2]) return;
    float m[16];
    eng_rotation_matrix(pose.rotation, m);
    const eng_vec p = pose.position;
    eng_shelter s = {.layers = layers, .center = p,
                     .radius = 0.5f * sqrtf(size[0]*size[0] + size[1]*size[1] + size[2]*size[2])};
    for (unsigned i = 0; i < 3; ++i) {
        for (unsigned j = 0; j < 3; ++j) s.rows[i][j] = m[4*i + j] / size[i];
        s.rows[i][3] = -(s.rows[i][0]*p.x + s.rows[i][1]*p.y + s.rows[i][2]*p.z);
    }
    eng_shelters = eng_reserve(eng_shelters, &eng_shelter_capacity, eng_shelter_count + 1, sizeof(*eng_shelters));
    eng_shelters[eng_shelter_count++] = s;
}

static void eng_advance_swarms(uint64_t simulation)
{
    const double step = simulation > eng_swarm_clock ? (simulation - eng_swarm_clock) * 1e-9 : 0;
    eng_swarm_clock = simulation;
    for (size_t i = 0; i < eng_swarm_count; ++i) {
        eng_swarm *s = &eng_swarms[i];
        const float v[3] = {s->velocity.x, s->velocity.y, s->velocity.z};
        const float size[3] = {s->pose.scale.x, s->pose.scale.y, s->pose.scale.z};
        for (unsigned j = 0; j < 3; ++j)
            if (size[j]) s->drift[j] = fmod(s->drift[j] + v[j] * step / size[j], 1);
    }
}

static void eng_draw_swarms(const eng_view *view, const eng_frustum *frustum, const eng_effect_view *effects,
    unsigned features, uint32_t x, uint32_t y, bool encode, bool offscreen)
{
    features &= ENG_LOCAL_LIGHTS;
    bool bound = false;
    for (size_t i = 0; i < eng_swarm_count; ++i) {
        const eng_swarm *s = &eng_swarms[i];
        if (!(s->layers & view->rect.layers) || !s->count) continue;
        const float size[3] = {s->pose.scale.x, s->pose.scale.y, s->pose.scale.z};
        const float radius = 0.5f * sqrtf(size[0]*size[0] + size[1]*size[1] + size[2]*size[2]) + s->turbulence + s->size;
        eng_vec center = s->pose.position;
        float m[16] = {1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1};
        double drift[3] = {s->drift[0], s->drift[1], s->drift[2]};
        if (s->follow) {
            // Particles keep their place in the world while the box moves.
            const eng_vec eye = view->transform.position;
            center = (eng_vec){center.x + eye.x, center.y + eye.y, center.z + eye.z};
            drift[0] -= (double)center.x / size[0];
            drift[1] -= (double)center.y / size[1];
            drift[2] -= (double)center.z / size[2];
        } else {
            if (eng_visible_depth(frustum, center.x, center.y, center.z, radius) < 0) continue;
            eng_rotation_matrix(s->pose.rotation, m);
        }
        struct {
            float center[4], drift[4], axes[3][4], motion[4], tint[4], shape[4], screen[4];
            float shelters[ENG_SHELTERS][3][4];
        } u = {
            .center = {center.x, center.y, center.z},
            .tint = {s->tint.x, s->tint.y, s->tint.z, s->opacity},
            // Sways repeat with the clock: their rates are tenths of a radian.
            .shape = {s->size, s->turbulence, s->glow, (float)fmod(eng_surface_time, 62.83185307179586)},
            .screen = {(float)view->width, (float)view->height, view->focal_y * view->height * 0.5f, view->lens.near}
        };
        const float v[3] = {s->velocity.x, s->velocity.y, s->velocity.z};
        for (unsigned j = 0; j < 3; ++j) {
            u.drift[j] = (float)(drift[j] - floor(drift[j]));
            for (unsigned k = 0; k < 3; ++k) {
                u.axes[j][k] = m[4*j + k] * size[j];
                u.motion[k] += m[4*j + k] * v[j] * s->stretch;
            }
        }
        // The shelters that touch the volume, nearest to the camera first.
        float nearest[ENG_SHELTERS];
        unsigned kept = 0;
        for (size_t j = 0; j < eng_shelter_count; ++j) {
            const eng_shelter *shelter = &eng_shelters[j];
            const float reach = radius + shelter->radius;
            if (!(shelter->layers & s->layers) || eng_distance2(shelter->center, center) > reach * reach) continue;
            const float d = sqrtf(eng_distance2(shelter->center, view->transform.position)) - shelter->radius;
            unsigned k = kept < ENG_SHELTERS ? kept++ : ENG_SHELTERS;
            if (k == ENG_SHELTERS && !(d < nearest[--k])) continue;
            for (; k && nearest[k-1] > d; --k) {
                nearest[k] = nearest[k-1];
                memcpy(u.shelters[k], u.shelters[k-1], sizeof(*u.shelters));
            }
            nearest[k] = d;
            memcpy(u.shelters[k], shelter->rows, sizeof(*u.shelters));
        }
        u.center[3] = (float)kept;
        if (!bound) {
            eng_bind_pipeline(ENG_SWARM + (features != 0), offscreen, false);
            eng_bind_effects(view, effects, features, x, y, encode);
            bound = true;
        }
        gpu_uniform(GPU_BATCH, &u, sizeof(u));
        gpu_draw(6 * s->count, 1);
    }
}

static void eng_draw_bursts(const eng_view *view, const eng_frustum *frustum)
{
    // One instance per burst, grouped by the next power of two. Unused vertices
    // are clipped by the shader. Negative lifetime encodes the exact count.
    eng_particle_uniform batch[17][32];
    unsigned used[17] = {0};
    for (size_t i = 0; i < eng_burst_count; i++) {
        const eng_burst_group *b = eng_bursts+i;
        eng_vec p = b->data.origin.rgb;
        if (!(b->layers & view->rect.layers) || eng_visible_depth(frustum,p.x,p.y,p.z,b->radius) < 0) continue;
        unsigned level = b->count == 1 ? 0 : 32 - __builtin_clz(b->count-1);
        eng_particle_uniform *u = &batch[level][used[level]++];
        *u = b->data;
        float age = eng_age(b,eng_particle_clock);
        u->origin.w = age/u->lifetime;
        u->lifetime = -(float)b->count;
        u->travel.rgb = (eng_vec){age*(u->travel.rgb.x+0.5f*age*b->acceleration.x),
                                 age*(u->travel.rgb.y+0.5f*age*b->acceleration.y),
                                 age*(u->travel.rgb.z+0.5f*age*b->acceleration.z)};
        u->travel.w *= age;
        if (used[level] == 32) {
            gpu_uniform(GPU_BATCH, batch[level], sizeof(batch[level]));
            gpu_draw(6u << level, 32);
            used[level] = 0;
        }
    }
    for (unsigned level = 0; level < 17; level++) {
        if (!used[level]) continue;
        gpu_uniform(GPU_BATCH, batch[level], sizeof(batch[level]));
        gpu_draw(6u << level, used[level]);
    }
}

static void eng_draw_particles(const eng_view *view, const eng_frustum *frustum, bool encode, bool offscreen)
{
    if (!eng_emitter_count && !eng_burst_count) return;
    eng_bind_pipeline(ENG_PARTICLES, offscreen, false);
    gpu_uniform(GPU_OUTPUT, (float[4]){encode}, 16);
    if (eng_burst_count) eng_draw_bursts(view, frustum);
    eng_particle_uniform batch[3][32];
    unsigned counts[3] = {0};
    float focal = view->focal_y * view->height * 0.5f;
    for (size_t i = 0; i < eng_emitter_count; ++i) {
        const eng_emitter *e = &eng_emitters[i];
        if (!(e->layers & view->rect.layers)) continue;
        eng_vec p = e->data.origin.rgb;
        float depth = eng_visible_depth(frustum,p.x,p.y,p.z,e->radius);
        if (depth < 0) continue;
        float pixels = focal*fmaxf(e->data.size,e->data.end_size)/fmaxf(depth,view->lens.near);
        if (pixels < 1) continue;
        unsigned level = pixels < 5 ? 2 : pixels < 14 ? 1 : 0;
        eng_particle_uniform *u = &batch[level][counts[level]++];
        *u = e->data;
        double cycles = eng_surface_time/u->lifetime + u->seed;
        // Split the cycle index from the phase to preserve sub-frame precision.
        u->origin.w = (float)(cycles-floor(cycles));
        // Even integers encode the epoch. The low interval holds duty in [0,1].
        u->lifetime = 2*(float)fmod(floor(cycles),4096.0)+e->duty;
        u->seed *= 6.2831853f;
        if (counts[level] == 32) {
            gpu_uniform(GPU_BATCH, batch[level], sizeof(batch[level]));
            gpu_draw(96u>>level, 32);
            counts[level] = 0;
        }
    }
    for (unsigned level = 0; level < 3; ++level) {
        if (!counts[level]) continue;
        gpu_uniform(GPU_BATCH, batch[level], sizeof(batch[level]));
        gpu_draw(96u>>level, counts[level]);
    }
}

static void eng_reset_surfaces(void)
{
    for (size_t i = 0; i < eng_target_count; i++) eng_targets[i].scene_dirty = true;
    eng_avatar_count = 0;
    if (ENG_EFFECTS & 32) {
    eng_emitter_count = eng_shelter_count = 0;
    eng_old_swarms = eng_swarm_count;
    eng_swarm_count = 0;
    }
    if (ENG_EFFECTS & 8) {
    eng_water_count = 0;
    }
    if (ENG_EFFECTS & 16) {
    eng_old_trails = eng_trail_count;
    eng_trail_count = 0;
    }
}

static bool eng_has_surfaces(void)
{
    if (ENG_EFFECTS & 32) {
    if (eng_emitter_count || eng_burst_count || eng_swarm_count) return true;
    }
    if (ENG_EFFECTS & 8) {
    if (eng_water_count) return true;
    }
    if (ENG_EFFECTS & 16) {
    if (eng_trail_count) return true;
    }
    return false;
}

static void eng_advance_surfaces(uint64_t simulation)
{
    eng_particle_clock = simulation;
    if (ENG_EFFECTS & 32) {
    eng_advance_swarms(simulation);
    }
    if (eng_burst_count) {
        eng_expire_bursts(simulation);
        if (!eng_burst_count)
            for (size_t i = 0; i < eng_target_count; i++) eng_targets[i].scene_dirty = true;
    }
    eng_surface_time = eng_avatar_clock = simulation * 1e-9;
    if (ENG_EFFECTS & 16) {
    eng_surface_ms = (uint32_t)(simulation / 1000000);
    for (size_t i = 0; i < eng_trail_count; ++i)
        eng_sample_trail(&eng_trails[i]);
    }
}

static void eng_free_surfaces(void)
{
    if (ENG_EFFECTS & 32) {
    free(eng_bursts);
    if (eng_rejected_bursts) fprintf(stderr, "RECS: %llu particle bursts rejected\n", (unsigned long long)eng_rejected_bursts);
    free(eng_emitters);
    free(eng_swarms);
    free(eng_shelters);
    }
    if (ENG_EFFECTS & 8) {
    free(eng_waters);
    }
    if (ENG_EFFECTS & 16) {
    free(eng_trails);
    }
}

static void eng_surfaces(gpu_target target, gpu_image *depth, const eng_view *view,
    const eng_effect_view *effects, unsigned features, uint32_t x, uint32_t y, bool encode, bool offscreen)
{
    if (!eng_has_surfaces()) return;
    const unsigned lights = features & ENG_LOCAL_LIGHTS;
    if ((ENG_EFFECTS & 8) && eng_water_count) eng_prepare_ripples();
    target.load = GPU_LOAD;
    gpu_begin_pass(&target, 1, &(gpu_target){.image = depth, .load = GPU_LOAD, .tested = true});
    gpu_viewport(x, y, view->width, view->height);
    gpu_scissor(x, y, view->width, view->height);
    gpu_uniform(GPU_VIEW, &view->uniforms, sizeof(view->uniforms));
    gpu_bind_image(GPU_TEXTURE, depth);
    eng_frustum frustum = eng_view_frustum(view);
    if (ENG_EFFECTS & 8) {
    features &= ENG_LOCAL_LIGHTS | ENG_SHADOWS;
    eng_bind_pipeline(ENG_WATER + features, offscreen, false);
    eng_bind_effects(view, effects, features, x, y, encode);
    if (eng_ripples) gpu_bind_image(GPU_TEXTURE_2, eng_ripples);
    for (size_t i = 0; i < eng_water_count; ++i) {
        eng_water *water = &eng_waters[i];
        eng_water_uniform *u = &water->data;
        eng_vec p = u->center.rgb;
        if (!(water->layers & view->rect.layers) || eng_visible_depth(&frustum,p.x,p.y,p.z,water->radius) < 0)
            continue;
        u->eye = (eng_surface_color){view->transform.position,view->lens.near};
        u->shallow.w = view->lens.far;
        double t = eng_surface_time*water->speed;
        // One rate per wave. The last one runs against the others.
        static const double rates[] = {0.71, 0.83, 1.19, -1.37};
        for (unsigned k = 0; k < 4; ++k)
            u->phase[k] = (float)fmod(t*rates[k], 6.283185307179586);
        gpu_uniform(GPU_BATCH, u, sizeof(*u));
        gpu_draw(2*(u->cols+1), u->rows);
    }
    }
    if (ENG_EFFECTS & 16) {
    eng_bind_pipeline(ENG_RIBBON, offscreen, false);
    gpu_uniform(GPU_OUTPUT, (float[4]){encode, (float)fmod(eng_surface_time, 125.66370614)}, 16);
    for (size_t i = 0; i < eng_trail_count; ++i) {
        eng_trail *t = &eng_trails[i];
        eng_vec p = t->center;
        if (!(t->layers & view->rect.layers) || !t->count ||
            eng_visible_depth(&frustum,p.x,p.y,p.z,32*t->spacing+t->width+t->end_width) < 0)
            continue;
        struct {
            eng_surface_color color;
            float style[4];
            eng_surface_color eye;
            float waves[4], phase[4];
            eng_surface_color samples[33];
        } u;
        u.eye = (eng_surface_color){view->transform.position};
        u.style[0] = t->width;
        u.style[1] = t->end_width;
        u.style[3] = 0;
        memset(u.waves,0,sizeof(u.waves));
        memset(u.phase,0,sizeof(u.phase));
        if (t->foam) {
            // Derive prop wash from recent speed. Keep slow sailing wakes narrow.
            unsigned back = t->count > 5 ? 5 : t->count-1;
            eng_sample prev = t->ring[(t->head-back)&31];
            float elapsed = (eng_surface_ms-prev.ms)*0.001f;
            float speed = sqrtf(eng_distance2(p,prev.p))/fmaxf(elapsed,0.001f);
            u.style[3] = fminf(1,0.13f+0.24f*speed*speed);
            if (ENG_EFFECTS & 8) {
            // Upper sheets take precedence at pool and canal elevations.
            for (size_t j = eng_water_count; j; --j) {
                eng_water *water = &eng_waters[j-1];
                const eng_water_uniform *sheet = &water->data;
                if (!(t->layers & view->rect.layers & water->layers)) continue;
                eng_vec c = sheet->center.rgb, a = sheet->axis_x.rgb, b = sheet->axis_z.rgb;
                float dx = p.x-c.x, dy = p.y-c.y, dz = p.z-c.z;
                float s = (dx*a.x+dy*a.y+dz*a.z)/(a.x*a.x+a.y*a.y+a.z*a.z);
                float r = (dx*b.x+dy*b.y+dz*b.z)/(b.x*b.x+b.y*b.y+b.z*b.z);
                if (fabsf(s) <= 0.5f && fabsf(r) <= 0.5f && fabsf(dy-s*a.y-r*b.y) < 0.2f) {
                    memcpy(u.waves,sheet->waves,sizeof(u.waves));
                    memcpy(u.phase,sheet->phase,sizeof(u.phase));
                    break;
                }
            }
            }
        }
        unsigned n = 0;
        if (eng_distance2(t->ring[t->head].p,p) > 1e-10f &&
            eng_surface_ms - t->ring[t->head].ms < 200)
            u.samples[n++] = (eng_surface_color){p};
        for (unsigned j = 0; j < t->count; ++j) {
            eng_sample s = t->ring[(t->head-j)&31];
            u.samples[n++] = (eng_surface_color){s.p, (eng_surface_ms-s.ms)*0.001f/t->lifetime};
        }
        if (n < 2) continue;
        u.style[2] = n-1;
        float light = t->foam ? fminf(1,0.12f+view->uniforms.light_direction[3]+view->uniforms.light_color[1]) : 1;
        u.color = (eng_surface_color){{light*t->tint.x,light*t->tint.y,light*t->tint.z},1};
        gpu_uniform(GPU_BATCH, &u, sizeof(u));
        gpu_draw((n-1)*(t->foam ? 60 : 6), 1);
    }
    }
    if (ENG_EFFECTS & 32) {
    eng_draw_particles(view, &frustum, encode, offscreen);
    eng_draw_swarms(view, &frustum, effects, lights, x, y, encode, offscreen);
    }
    gpu_end_pass();
}
