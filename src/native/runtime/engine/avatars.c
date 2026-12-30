/* Avatars. */

// Characters and motions keep the file layout of mz2. A model is a header of
// ENG_AVATAR_HEADER vec4, vertices, 32-bit indices, pose deltas and BC7 blocks. A clip is
// a header and frames of one packed rotation per bone and the hips height.
//
// The CPU culls whole characters and picks their level of detail. The GPU
// evaluates each skeleton at most once per frame, before the first pass that
// draws it, and every pass skins from the same bones.
enum {
    ENG_AVATAR_BONES = 52,
    ENG_AVATAR_MODEL_BONES = 56,
    ENG_AVATAR_HEADER = 99,
    ENG_AVATAR_VERTEX = 28,
    ENG_AVATAR_LODS = 4,
    ENG_POSE_ROWS = 190,
};
enum { ENG_AVATAR_FRAME = (ENG_AVATAR_BONES + 1) * 8 };

typedef struct {
    char magic[4];
    uint32_t version, side, levels, vertices, indices, texture, corrections;
    float low[4], size[4], joints[ENG_AVATAR_MODEL_BONES][4], regions[4][12], options[4];
    float contacts[19][4], hair[2][4];
    struct { uint32_t vertex, index, opaque, cut; } lods[ENG_AVATAR_LODS];
    uint32_t inked[ENG_AVATAR_LODS]; // first opaque indices, drawn again as a contour
} eng_model_header;
_Static_assert(sizeof(eng_model_header) == 16 * ENG_AVATAR_HEADER, "avatar model layout");

typedef struct {
    const eng_model_header *file;
    gpu_slice geometry;
    gpu_image *atlas;
} eng_model;
static eng_model *eng_models;

typedef struct { uint32_t first, frames; float duration, tail; } eng_clip;
static eng_clip *eng_clips;
static gpu_slice eng_model_headers, eng_clip_frames, eng_bones;
static uint32_t eng_model_uploads;

// One playing motion. `phase` is its time in seconds at `since`.
typedef struct { uint32_t clip; float speed; bool loop; double phase, since; } eng_motion_track;
typedef struct {
    uint64_t id;
    eng_motion_track now, before;
    double switched;
    float offset, fade;
    bool playing, fading;
    uint32_t slot, model;
    uint64_t posed;
    double sampled;
} eng_avatar_state;

typedef struct {
    uint64_t id, layers;
    eng_pose pose;
    eng_vec center;
    float radius, height, pose_pixels;
    uint32_t model;
    bool casts, animated;
    uint64_t posed; // last frame whose bones are ready
} eng_avatar;

static eng_avatar *eng_avatars;
static size_t eng_avatar_count, eng_avatar_capacity;
// By entity slot, so a motion survives every rebuild of the scene list.
static eng_avatar_state *eng_avatar_states;
static size_t eng_avatar_state_capacity;
static double eng_avatar_clock;

typedef struct {
    eng_vec position; uint32_t slot;
    eng_quat rotation;
    eng_vec scale; float blend;
    uint32_t frames[4];
    float phases[2];
    uint32_t model; float dt;
    float pixels, padding[3];
} eng_pose_request;
_Static_assert(sizeof(eng_pose_request) == 96, "pose request layout");

static uint64_t eng_bones_created;

static size_t eng_geometry_bytes(const eng_model_header *file)
{
    return (size_t)file->vertices * ENG_AVATAR_VERTEX + file->indices * (size_t)4;
}

// Same loop closure as LoadedMotionClip in MZ2. Measure the endpoint
// gap once on the packed rotations, independent of quaternion hemisphere.
static float eng_clip_return(const char *first, const eng_clip *clip)
{
    const char *last = first + (size_t)(clip->frames - 1) * ENG_AVATAR_FRAME;
    float dot = 1;
    for (unsigned i = 0; i < ENG_AVATAR_BONES; ++i) {
        int16_t a[4], b[4];
        memcpy(a, first + i*8, 8);
        memcpy(b, last + i*8, 8);
        float ab = 0, aa = 0, bb = 0;
        for (unsigned k = 0; k < 4; ++k) {
            ab += (float)a[k]*b[k];
            aa += (float)a[k]*a[k];
            bb += (float)b[k]*b[k];
        }
        dot = fminf(dot, fabsf(ab) / sqrtf(fmaxf(aa*bb, 1)));
    }
    float start, end;
    memcpy(&start, first + ENG_AVATAR_BONES*8, 4);
    memcpy(&end, last + ENG_AVATAR_BONES*8, 4);
    float lift = fabsf(end-start);
    if (dot > 0.99999f && lift < 0.001f) return 0;
    float seconds = fmaxf(0.25f*acosf(dot), lift/1.5f);
    return fminf(0.25f, fminf(0.35f, fmaxf(0.032f, seconds)) / clip->duration);
}

static void eng_open_avatars(void)
{
    if (eng_models) return;
    eng_models = calloc(eng_scene.model_count, sizeof(*eng_models));
    eng_clips = calloc(eng_scene.animation_count + 1, sizeof(*eng_clips));
    if (!eng_models || !eng_clips) eng_error("cannot allocate avatar storage");
    const char *at = eng_scene.models;
    for (uint32_t i = 0; i < eng_scene.model_count; ++i) {
        const eng_model_header *file = (const void *)at;
        eng_models[i].file = file;
        at += sizeof(*file) + eng_geometry_bytes(file) + (size_t)file->corrections * 16 + file->texture;
    }
    // Frame zero is the rest pose.
    at = eng_scene.animations;
    for (uint32_t i = 0, first = 1; i < eng_scene.animation_count; ++i) {
        eng_clip *clip = &eng_clips[i];
        clip->first = first;
        memcpy(&clip->frames, at + 8, 4);
        memcpy(&clip->duration, at + 12, 4);
        clip->tail = eng_clip_return(at + 16, clip);
        first += clip->frames;
        at += 16 + (size_t)clip->frames * ENG_AVATAR_FRAME;
    }
}

static void eng_place_avatar(uint64_t id, eng_pose pose, uint64_t layers, uint32_t model, bool casts)
{
    const eng_vec s = pose.scale;
    if (!eng_finite_vec(pose.position) || !eng_finite_vec(s) || !(s.x >= 0 && s.y >= 0 && s.z >= 0))
        eng_error("Avatar needs a finite position and a nonnegative scale");
    const size_t slot = (uint32_t)id, known = eng_avatar_state_capacity;
    if (slot >= known) {
        eng_avatar_states = eng_reserve(eng_avatar_states, &eng_avatar_state_capacity, slot + 1, sizeof(*eng_avatar_states));
        memset(eng_avatar_states + known, 0, (eng_avatar_state_capacity - known) * sizeof(*eng_avatar_states));
    }
    if (!layers || !s.x || !s.y || !s.z || eng_hidden(id)) return;
    eng_open_avatars();
    const eng_model_header *file = eng_models[model].file;
    const float *low = file->low, *size = file->size;
    const float scale = fmaxf(s.x, fmaxf(s.y, s.z));
    float m[16];
    eng_rotation_matrix(pose.rotation, m);
    const float x = (low[0] + size[0]*0.5f)*s.x, y = (low[1] + size[1]*0.5f)*s.y, z = (low[2] + size[2]*0.5f)*s.z;
    eng_avatars = eng_reserve(eng_avatars, &eng_avatar_capacity, eng_avatar_count + 1, sizeof(*eng_avatars));
    eng_avatars[eng_avatar_count++] = (eng_avatar){
        .id = id, .layers = layers, .pose = pose, .model = model, .casts = casts,
        .center = {pose.position.x + m[0]*x + m[4]*y + m[8]*z, pose.position.y + m[1]*x + m[5]*y + m[9]*z,
                   pose.position.z + m[2]*x + m[6]*y + m[10]*z},
        // The rest pose spreads the arms. The margin covers jumps and kicks.
        .radius = 0.6f * scale * sqrtf(size[0]*size[0] + size[1]*size[1] + size[2]*size[2]),
        .height = size[1] * s.y,
    };
}

static double eng_track_phase(const eng_motion_track *track)
{
    return track->phase + (eng_avatar_clock - track->since) * track->speed;
}

// Follows eng_place_avatar for the same entity.
static void eng_play_avatar(uint64_t id, uint32_t clip, float speed, float offset, float fade, bool loop)
{
    if (!isfinite(speed) || !isfinite(offset) || !isfinite(fade) || fade < 0)
        eng_error("Animator needs finite parameters and a nonnegative fade");
    if (!eng_avatar_count || eng_avatars[eng_avatar_count - 1].id != id) return;
    eng_avatars[eng_avatar_count - 1].animated = true;
    eng_avatar_state *state = &eng_avatar_states[(uint32_t)id];
    if (state->id != id || !state->playing) *state = (eng_avatar_state){.id = id};
    eng_motion_track *now = &state->now;
    if (state->playing && now->clip == clip && now->loop == loop && state->offset == offset) {
        if (now->speed != speed) {
            now->phase = eng_track_phase(now);
            now->since = eng_avatar_clock;
            now->speed = speed;
        }
        state->fade = fade;
        return;
    }
    state->fading = state->playing && fade > 0;
    if (!state->fading) state->posed = 0;
    state->before = *now;
    *now = (eng_motion_track){clip, speed, loop, offset, eng_avatar_clock};
    state->switched = eng_avatar_clock;
    state->offset = offset;
    state->fade = fade;
    state->playing = true;
}

static float eng_track_frames(const eng_motion_track *track, uint32_t *frames)
{
    const eng_clip *clip = &eng_clips[track->clip];
    double cycle = eng_track_phase(track) / clip->duration;
    cycle = track->loop ? cycle - floor(cycle) : cycle < 0 ? 0 : cycle > 1 ? 1 : cycle;
    if (track->loop && clip->tail > 0) {
        const double end = 1.0 - clip->tail;
        if (cycle >= end) {
            frames[0] = clip->first + clip->frames - 1;
            frames[1] = clip->first;
            const float u = (float)((cycle - end) / clip->tail);
            const float ease = fminf(1, fmaxf(0, clip->duration * clip->tail * 12 - 0.5f));
            return u + ease*u*(1-u)*(2*u-1);
        }
        cycle /= end;
    }
    const double at = cycle * (clip->frames - 1);
    uint32_t frame = (uint32_t)at;
    if (frame > clip->frames - 2) frame = clip->frames - 2;
    frames[0] = clip->first + frame;
    frames[1] = frames[0] + 1;
    return (float)(at - frame);
}

static void eng_upload_avatars(void)
{
    if (!eng_model_headers.buffer) {
        // A single read-only storage buffer holds the fixed header array followed
        // by the sparse tables. Replace each count with its GPU vec4 offset.
        size_t cursor = (size_t)eng_scene.model_count * ENG_AVATAR_HEADER, rows = cursor;
        for (uint32_t i = 0; i < eng_scene.model_count; ++i) rows += eng_models[i].file->corrections;
        if (rows > UINT32_MAX / 16) eng_error("avatar pose tables too large");
        char *headers = gpu_rewrite(&eng_model_headers, rows * 16);
        for (uint32_t i = 0; i < eng_scene.model_count; ++i) {
            const eng_model_header *file = eng_models[i].file;
            eng_model_header header = *file;
            header.corrections = (uint32_t)cursor;
            memcpy(headers + i * sizeof(header), &header, sizeof(header));
            memcpy(headers + cursor * 16, (const char *)(file + 1) + eng_geometry_bytes(file),
                   (size_t)file->corrections * 16);
            cursor += file->corrections;
        }
        size_t frames = 1;
        for (uint32_t i = 0; i < eng_scene.animation_count; ++i) frames += eng_clips[i].frames;
        char *out = gpu_rewrite(&eng_clip_frames, frames * ENG_AVATAR_FRAME);
        int16_t rest[ENG_AVATAR_FRAME / 2] = {0};
        for (unsigned i = 0; i < ENG_AVATAR_BONES; ++i) rest[4*i + 3] = INT16_MAX;
        memcpy(out, rest, sizeof(rest));
        const char *at = eng_scene.animations;
        for (uint32_t i = 0; i < eng_scene.animation_count; ++i) {
            const size_t bytes = (size_t)eng_clips[i].frames * ENG_AVATAR_FRAME;
            memcpy(out + (size_t)eng_clips[i].first * ENG_AVATAR_FRAME, at + 16, bytes);
            at += 16 + bytes;
        }
    }
    // One atlas per frame, so that staging memory stays at a few atlases.
    if (eng_model_uploads == eng_scene.model_count) return;
    eng_model *model = &eng_models[eng_model_uploads++];
    const eng_model_header *file = model->file;
    const size_t geometry = eng_geometry_bytes(file);
    memcpy(gpu_rewrite(&model->geometry, geometry), file + 1, geometry);
    model->atlas = gpu_new_mipmaps(VK_FORMAT_BC7_SRGB_BLOCK, VK_IMAGE_USAGE_TRANSFER_DST_BIT, file->side, file->side, file->levels);
    gpu_slice staging = gpu_new_slice(file->texture, GPU_MAPPED);
    memcpy(staging.data, (const char *)(file + 1) + geometry + (size_t)file->corrections * 16, file->texture);
    VkBufferImageCopy regions[16];
    VkDeviceSize offset = staging.offset;
    for (uint32_t i = 0; i < file->levels; ++i) {
        const uint32_t side = file->side >> i, blocks = (side + 3) / 4;
        regions[i] = (VkBufferImageCopy){.bufferOffset = offset,
            .imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, i, 0, 1}, .imageExtent = {side, side, 1}};
        offset += (VkDeviceSize)blocks * blocks * 16;
    }
    gpu_transition(model->atlas, GPU_COPY_TARGET, true);
    gpu_flush_barriers();
    vkCmdCopyBufferToImage(gpu.commands, staging.buffer, model->atlas->handle,
        VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, file->levels, regions);
    gpu_transition(model->atlas, GPU_SAMPLED, false);
    gpu_retire(&staging);
}

static void eng_begin_avatars(void)
{
    // Hidden characters load too, so that showing them never waits.
    eng_open_avatars();
    eng_upload_avatars();
    if (!eng_avatar_count) return;
    const size_t bytes = eng_avatar_capacity * ENG_POSE_ROWS * 16;
    if (eng_bones.size < bytes) {
        gpu_retire(&eng_bones);
        eng_bones = gpu_new_slice(bytes, GPU_LOCAL);
        eng_bones_created = gpu.frame;
    }
}

static void eng_release_avatars(void)
{
    for (uint32_t i = 0; eng_models && i < eng_scene.model_count; ++i) {
        gpu_retire(&eng_models[i].geometry);
        gpu_retire_image(&eng_models[i].atlas);
    }
    gpu_retire(&eng_model_headers);
    gpu_retire(&eng_clip_frames);
    gpu_retire(&eng_bones);
    eng_model_uploads = 0;
}

static void eng_free_avatars(void)
{
    free(eng_models);
    free(eng_clips);
    free(eng_avatars);
    free(eng_avatar_states);
}

static eng_pose_request eng_request_pose(uint32_t slot)
{
    const eng_avatar *avatar = &eng_avatars[slot];
    eng_pose_request request = {
        .position = avatar->pose.position, .slot = slot, .rotation = avatar->pose.rotation,
        .scale = avatar->pose.scale, .model = avatar->model * ENG_AVATAR_HEADER,
    };
    request.dt = -1;
    if (!avatar->animated) return request;
    request.pixels = avatar->pose_pixels;
    eng_avatar_state *state = &eng_avatar_states[(uint32_t)avatar->id];
    // History belongs to this entity only while it owns the same GPU row.
    double dt = eng_avatar_clock - state->sampled;
    if (state->posed + 1 == gpu.frame && state->slot == slot && state->model == avatar->model
            && gpu.frame != eng_bones_created && dt >= 0 && dt <= 0.1)
        request.dt = (float)dt;
    state->posed = gpu.frame;
    state->sampled = eng_avatar_clock;
    state->slot = slot;
    state->model = avatar->model;
    request.phases[0] = eng_track_frames(&state->now, request.frames);
    if (state->fading) {
        const float age = (float)(eng_avatar_clock - state->switched);
        if (age < state->fade) {
            const float t = age / state->fade;
            request.phases[1] = eng_track_frames(&state->before, request.frames + 2);
            request.blend = 1 - t*t*(3 - 2*t);
        } else {
            state->fading = false;
        }
    }
    return request;
}

// Smallest projected height, in pixels, that keeps each level.
static const float eng_avatar_limits[ENG_AVATAR_LODS] = {720, 320, 110, 0};

// Select the avatars of one pass and evaluate the skeletons that no earlier
// pass of this frame needed. Call outside of any pass. False when none is visible.
static bool eng_cull_avatars(eng_avatar_list *list, const eng_frustum *frustum, float focal, uint64_t layers, bool shadow)
{
    list->draw_count = 0;
    if (!eng_avatar_count) return false;
    static uint32_t *keys, *counts;
    static size_t key_capacity, count_capacity;
    const size_t groups = (size_t)eng_scene.model_count * ENG_AVATAR_LODS;
    keys = eng_reserve(keys, &key_capacity, eng_avatar_count, sizeof(*keys));
    counts = eng_reserve(counts, &count_capacity, groups, sizeof(*counts));
    memset(counts, 0, groups * sizeof(*counts));
    uint32_t total = 0, fresh = 0;
    for (size_t i = 0; i < eng_avatar_count; ++i) {
        const eng_avatar *a = &eng_avatars[i];
        keys[i] = UINT32_MAX;
        if (!(a->layers & layers) || (shadow && !a->casts) || a->model >= eng_model_uploads) continue;
        const float depth = eng_visible_depth(frustum, a->center.x, a->center.y, a->center.z, a->radius);
        const float pixels = a->height * focal / depth;
        if (depth < 0 || pixels < 1) continue;
        // A shadow map only keeps the silhouette.
        uint32_t level = shadow ? 2 : 0;
        while (level + 1 < ENG_AVATAR_LODS && pixels < (shadow ? 320 : eng_avatar_limits[level])) ++level;
        eng_avatars[i].pose_pixels = shadow ? fminf(pixels, 319.f) : pixels;
        keys[i] = a->model * ENG_AVATAR_LODS + level;
        ++counts[keys[i]];
        ++total;
        fresh += a->posed != gpu.frame;
    }
    if (!total) return false;
    uint32_t next = 0;
    for (uint32_t key = 0; key < groups; ++key) {
        const uint32_t count = counts[key];
        counts[key] = next;
        if (!count) continue;
        list->draws = eng_reserve(list->draws, &list->draw_capacity, list->draw_count + 1, sizeof(*list->draws));
        list->draws[list->draw_count++] = (eng_avatar_draw){next, count, key / ENG_AVATAR_LODS, key % ENG_AVATAR_LODS};
        next += count;
    }
    uint32_t *rows = gpu_rewrite(&list->visible, total * sizeof(*rows));
    gpu_slice requests = {0};
    eng_pose_request *request = fresh ? gpu_rewrite(&requests, fresh * sizeof(*request)) : NULL;
    for (uint32_t i = 0; i < eng_avatar_count; ++i) {
        if (keys[i] == UINT32_MAX) continue;
        rows[counts[keys[i]]++] = i;
        if (eng_avatars[i].posed == gpu.frame) continue;
        eng_avatars[i].posed = gpu.frame;
        *request++ = eng_request_pose(i);
    }
    if (fresh) {
        gpu_hazard(VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT | VK_PIPELINE_STAGE_2_VERTEX_SHADER_BIT,
                   VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT, VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT,
                   VK_ACCESS_2_SHADER_STORAGE_READ_BIT | VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT);
        gpu_dispatch(eng_pose_pipeline, (gpu_slice[]){requests, eng_model_headers, eng_clip_frames, eng_bones}, 4,
                     NULL, &fresh, sizeof(fresh), (fresh + 7) / 8, 1);
        gpu_hazard(VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT, VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT,
                   VK_PIPELINE_STAGE_2_VERTEX_SHADER_BIT, VK_ACCESS_2_SHADER_STORAGE_READ_BIT);
        gpu_retire(&requests);
    }
    return true;
}

// Opaque triangles come first. Alpha-tested ones use their own pipeline, so
// only they give up early depth writes. Contours come last and only on the two
// nearest levels: further away the ink is thinner than half a pixel.
static void eng_draw_avatars(const eng_avatar_list *list, unsigned pipeline, uint64_t layers)
{
    if (!list->draw_count) return;
    const bool shadow = pipeline == ENG_AVATAR_DEPTH;
    gpu_bind(GPU_LEAVES, eng_model_headers);
    gpu_bind(GPU_ROWS, eng_bones);
    gpu_bind(GPU_VISIBLE, list->visible);
    for (unsigned pass = 0; pass < (shadow ? 1 : 3); ++pass) {
        const bool cut = pass == 1, ink = pass == 2;
        if (ink) {
            eng_bind_pipeline(pipeline & ENG_BLOOM ? ENG_AVATAR_INK_GLOW : ENG_AVATAR_INK, false, false);
            vkCmdSetCullMode(gpu.commands, VK_CULL_MODE_FRONT_BIT);
        } else {
            eng_bind_pipeline(pipeline + cut * 8, false, false);
        }
        for (size_t i = 0; i < list->draw_count; ++i) {
            const eng_avatar_draw draw = list->draws[i];
            const eng_model *model = &eng_models[draw.model];
            const eng_model_header *file = model->file;
            const uint32_t opaque = file->lods[draw.level].opaque, cuts = file->lods[draw.level].cut;
            const uint32_t count = shadow ? opaque + cuts : ink ? (draw.level < 2 ? file->inked[draw.level] : 0) : cut ? cuts : opaque;
            if (!count) continue;
            const VkDeviceSize vertices = model->geometry.offset + (VkDeviceSize)file->lods[draw.level].vertex * ENG_AVATAR_VERTEX;
            vkCmdBindVertexBuffers(gpu.commands, 0, 1, &model->geometry.buffer, &vertices);
            vkCmdBindIndexBuffer(gpu.commands, model->geometry.buffer,
                model->geometry.offset + (VkDeviceSize)file->vertices * ENG_AVATAR_VERTEX, VK_INDEX_TYPE_UINT32);
            if (!shadow) gpu_bind_image(GPU_TEXTURE, model->atlas);
            const struct { uint32_t model, first; uint64_t layers; } constants = {draw.model * ENG_AVATAR_HEADER, draw.first, layers};
            gpu_constants(&constants, sizeof(constants));
            gpu_draw_indexed(count, draw.count, file->lods[draw.level].index + (cut ? opaque : 0), 0);
            #ifdef ENG_STATS
            eng_stats.triangles += (uint64_t)draw.count * (count / 3);
            eng_stats.instances += pass ? 0 : draw.count;
            ++eng_stats.draws;
            #endif
        }
    }
}
