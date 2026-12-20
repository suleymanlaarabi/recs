// Surface passes sample the opaque depth attachment directly. No depth copy,
// normal map, or persistent GPU geometry is needed.
static SDL_GPUSampler *eng_surface_sampler;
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

ENG_API void eng_add_water(uint64_t id, eng_pose pose, uint64_t layers, eng_color shallow,
    eng_color deep, eng_color foam, float height, float length, float speed, float width)
{
    if (!eng_finite_vec(pose.position) || !eng_finite_vec(pose.scale) ||
        !(height >= 0 && length > 0 && width >= 0) || !isfinite(height) ||
        !isfinite(length) || !isfinite(speed) || !isfinite(width))
        eng_error("invalid Water transform or wave parameters");
    float x = fabsf(pose.scale.x), z = fabsf(pose.scale.z);
    if (!layers || !x || !z) return;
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

ENG_API void eng_add_trail(uint64_t id, eng_pose pose, uint64_t layers, eng_color color,
    float lifetime, float spacing, float width, float end_width, bool foam)
{
    if (!eng_finite_vec(pose.position) || !(lifetime > 0 && spacing > 0 && width >= 0 && end_width >= 0)
        || !isfinite(lifetime) || !isfinite(spacing) || !isfinite(width) || !isfinite(end_width))
        eng_error("invalid Trail position or sampling parameters");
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

ENG_API void eng_add_particles(uint64_t id, eng_pose pose, uint64_t layers, eng_color color,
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
    if (!layers || !scale || !duty || !opacity || (!size && !end_size)) return;
    eng_emitters = eng_reserve(eng_emitters,&eng_emitter_capacity,eng_emitter_count+1,sizeof(*eng_emitters));
    float seed = (uint32_t)(id*2654435761u)*0x1p-32f;
    eng_emitters[eng_emitter_count++] = (eng_emitter){
        {{pose.position,0},{travel,spread*scale},{eng_tint(color),opacity},size*scale,end_size*scale,lifetime,seed},
        layers,radius,duty
    };
}

static void eng_draw_particles(SDL_GPUCommandBuffer *commands, SDL_GPURenderPass *pass,
    const eng_view *view, const eng_frustum *frustum, SDL_GPUTextureSamplerBinding binding,
    bool encode, SDL_GPUTextureFormat format)
{
    if (!eng_emitter_count) return;
    SDL_BindGPUGraphicsPipeline(pass,eng_get_pipeline(format,false,ENG_PARTICLES));
    SDL_BindGPUFragmentSamplers(pass,0,&binding,1);
    SDL_PushGPUFragmentUniformData(commands,0,(float[4]){encode},16);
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
            SDL_PushGPUVertexUniformData(commands,1,batch[level],sizeof(batch[level]));
            SDL_DrawGPUPrimitives(pass,96u>>level,32,0,0);
            counts[level] = 0;
        }
    }
    for (unsigned level = 0; level < 3; ++level) {
        if (!counts[level]) continue;
        SDL_PushGPUVertexUniformData(commands,1,batch[level],counts[level]*sizeof(eng_particle_uniform));
        SDL_DrawGPUPrimitives(pass,96u>>level,counts[level],0,0);
    }
}

ENG_API void eng_reset_surfaces(void)
{
    if (ENG_EFFECTS & 32) {
    eng_emitter_count = 0;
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
    if (eng_emitter_count) return true;
    }
    if (ENG_EFFECTS & 8) {
    if (eng_water_count) return true;
    }
    if (ENG_EFFECTS & 16) {
    if (eng_trail_count) return true;
    }
    return false;
}

ENG_API void eng_sample_surfaces(uint64_t simulation)
{
    eng_surface_time = simulation * 1e-9;
    if (ENG_EFFECTS & 16) {
    eng_surface_ms = (uint32_t)(simulation / 1000000);
    for (size_t i = 0; i < eng_trail_count; ++i)
        eng_sample_trail(&eng_trails[i]);
    }
}

static void eng_free_surfaces(void)
{
    if (ENG_EFFECTS & 32) {
    free(eng_emitters);
    }
    if (eng_surface_sampler) SDL_ReleaseGPUSampler(eng_device, eng_surface_sampler);
    if (ENG_EFFECTS & 8) {
    free(eng_waters);
    }
    if (ENG_EFFECTS & 16) {
    free(eng_trails);
    }
}

static void eng_surfaces(SDL_GPUCommandBuffer *commands, SDL_GPUColorTargetInfo target,
    SDL_GPUTexture *depth, const eng_view *view, const eng_effect_view *effects, unsigned features,
    uint32_t x, uint32_t y, bool encode, SDL_GPUTextureFormat format)
{
    if (!eng_has_surfaces()) return;
    if (!eng_surface_sampler)
        eng_surface_sampler = eng_effect_sampler(SDL_GPU_FILTER_NEAREST, false);
    target.load_op = SDL_GPU_LOADOP_LOAD;
    target.cycle = false;
    SDL_GPURenderPass *pass = SDL_BeginGPURenderPass(commands, &target, 1, NULL);
    SDL_SetGPUViewport(pass, &(SDL_GPUViewport){x,y,view->width,view->height,0,1});
    SDL_SetGPUScissor(pass, &(SDL_Rect){x,y,view->width,view->height});
    SDL_PushGPUVertexUniformData(commands, 0, &view->uniforms, sizeof(view->uniforms));
    eng_frustum frustum = eng_view_frustum(view);
    SDL_GPUTextureSamplerBinding binding = {depth,eng_surface_sampler};
    if (ENG_EFFECTS & 8) {
    features &= ENG_LOCAL_LIGHTS | ENG_SHADOWS;
    SDL_BindGPUGraphicsPipeline(pass, eng_get_pipeline(format,false,ENG_WATER+features));
    eng_bind_effects(commands,pass,view,effects,features,x,y,encode);
    SDL_BindGPUFragmentSamplers(pass,features & ENG_SHADOWS ? 4 : 0,&binding,1);
    for (size_t i = 0; i < eng_water_count; ++i) {
        eng_water *water = &eng_waters[i];
        eng_water_uniform *u = &water->data;
        eng_vec p = u->center.rgb;
        if (!(water->layers & view->rect.layers) || eng_visible_depth(&frustum,p.x,p.y,p.z,water->radius) < 0)
            continue;
        u->eye = (eng_surface_color){view->transform.position,view->lens.near};
        u->shallow.w = view->lens.far;
        double t = eng_surface_time*water->speed;
        u->phase[0] = (float)sin(t);
        u->phase[1] = (float)cos(t);
        u->phase[2] = (float)sin(-1.73*t);
        u->phase[3] = (float)cos(-1.73*t);
        SDL_PushGPUVertexUniformData(commands,1,u,sizeof(*u));
        SDL_DrawGPUPrimitives(pass,2*(u->cols+1),u->rows,0,0);
    }
    }
    if (ENG_EFFECTS & 16) {
    SDL_BindGPUGraphicsPipeline(pass,eng_get_pipeline(format,false,ENG_RIBBON));
    SDL_BindGPUFragmentSamplers(pass,0,&binding,1);
    SDL_PushGPUFragmentUniformData(commands,0,(float[4]){encode,(float)fmod(eng_surface_time,125.66370614)},16);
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
        SDL_PushGPUVertexUniformData(commands,1,&u,80+n*16);
        SDL_DrawGPUPrimitives(pass,(n-1)*(t->foam ? 60 : 6),1,0,0);
    }
    }
    if (ENG_EFFECTS & 32) {
    eng_draw_particles(commands,pass,view,&frustum,binding,encode,format);
    }
    SDL_EndGPURenderPass(pass);
}
