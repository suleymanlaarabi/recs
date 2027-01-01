// Motion between two steps of a cadence.
//
// A system or phase with `every D` writes poses at its deadlines. Each frame
// shows them one period later, between the two last steps. Every moving node
// keeps its world pose at the start of the step. The GPU interpolates the rows
// of meshes, and the renderer interpolates the few poses it reads itself.
typedef struct {
    uint64_t deadline, period;
    uint32_t tick; // unique to the last step of all cadences
    float progress; // from its start to its end
    bool fresh;     // its step is in this packet
} eng_cadence;
static eng_cadence *eng_cadences;
static size_t eng_cadence_capacity;
static uint32_t eng_cadence_count, eng_last_tick;
static uint32_t eng_stepping; // one plus the cadence whose step is replayed
static bool eng_stepped;      // the packet holds a step

typedef struct {
    uint64_t id;
    // World and local poses at the start of the step.
    eng_pose from, start;
    // A node moves on its own or with an ancestor while its tick is current.
    uint32_t tick, cadence, own_tick, own_cadence;
} eng_glide;
static eng_glide *eng_glides; // by motion record
static size_t eng_glide_capacity;

typedef struct { eng_pose from; uint32_t tick, cadence; } eng_glide_span;

// Moving rows of one table, read by the GPU.
typedef struct {
    float from[3]; uint32_t row;
    float turned_from[4];
    float scale_from[3]; uint32_t tick;
    float to[3]; uint32_t cadence;
    float turned_to[4];
    float scale_to[3]; uint32_t set;
} eng_glide_move;
_Static_assert(sizeof(eng_glide_move) == 96, "GPU move layout");
typedef struct {
    eng_glide_move *moves;
    uint32_t *index; // one plus the move, by row
    size_t capacity, index_capacity;
    uint32_t count, sorted;
    gpu_mirror mirror;
} eng_glide_set;
static eng_glide_set eng_row_glides, eng_anchor_glides;

// Last local poses while a tree is rebuilt, by motion record.
static eng_pose *eng_recalled;
static size_t eng_recall_capacity, eng_recall_count;
static unsigned eng_step_due;
static bool eng_step_rows;
static enum { ENG_SETTLED, ENG_LANDING, ENG_GLIDING } eng_flight;

static void eng_step_cadence(uint32_t cadence, uint64_t deadline, uint64_t period)
{
    eng_cadences = eng_reserve(eng_cadences, &eng_cadence_capacity, cadence + 1, sizeof(*eng_cadences));
    while (eng_cadence_count <= cadence) eng_cadences[eng_cadence_count++] = (eng_cadence){.progress = 1};
    if (!++eng_last_tick) ++eng_last_tick;
    eng_cadences[cadence] = (eng_cadence){deadline, period, eng_last_tick, 0, true};
    eng_stepping = cadence + 1;
    eng_stepped = true;
}

static inline bool eng_current(uint32_t tick, uint32_t cadence)
{
    return tick && eng_cadences[cadence].tick == tick;
}

static eng_glide *eng_glide_at(uint32_t slot)
{
    const uint32_t motion = eng_nodes[slot].motion;
    return motion && motion <= eng_glide_capacity ? &eng_glides[motion - 1] : NULL;
}

// Too fast to be a motion: the entity was placed elsewhere.
static bool eng_teleported(eng_vec a, eng_vec b, uint64_t period)
{
    const float x = b.x - a.x, y = b.y - a.y, z = b.z - a.z, limit = (float)period * 1e-6f;
    return !(x*x + y*y + z*z <= limit*limit);
}

// Remember where the step of this node starts.
static void eng_reserve_glide(uint32_t motion)
{
    if (motion > eng_glide_capacity) {
        const size_t old = eng_glide_capacity;
        eng_glides = eng_reserve(eng_glides, &eng_glide_capacity, motion, sizeof(*eng_glides));
        memset(eng_glides + old, 0, (eng_glide_capacity - old) * sizeof(*eng_glides));
    }
}

static void eng_glide_local(uint64_t id, uint32_t motion, const eng_pose *previous, const eng_pose *pose)
{
    eng_glide *glide = &eng_glides[motion - 1];
    const bool known = glide->id == id;
    // A rebuilt tree records every pose again. Those that did not change go on.
    if (motion <= eng_recall_count) {
        previous = &eng_recalled[motion - 1];
        if (known && !memcmp(previous, pose, sizeof(*pose))) return;
    }
    glide->own_tick = 0;
    if (eng_stepping) {
        const eng_cadence *cadence = &eng_cadences[eng_stepping - 1];
        if (known && !eng_teleported(previous->position, pose->position, cadence->period)) {
            glide->start = *previous;
            glide->own_tick = cadence->tick;
            glide->own_cadence = eng_stepping - 1;
        }
    }
    glide->id = id;
}

// Follow the composition of the final pose with the one the step starts from.
static void eng_glide_node(uint32_t slot, const eng_motion *node, eng_basis *basis)
{
    eng_glide *glide = eng_glide_at(slot);
    const uint32_t parent = eng_nodes[slot].parent;
    const eng_glide *above = parent ? eng_glide_at(parent - 1) : NULL;
    if (above && !eng_current(above->tick, above->cadence)) above = NULL;
    if (!glide) return;
    const bool own = eng_current(glide->own_tick, glide->own_cadence);
    glide->tick = 0;
    if (!own && !above) return;
    glide->tick = own ? glide->own_tick : above->tick;
    glide->cadence = own ? glide->own_cadence : above->cadence;
#if ENG_COMPACT
    const eng_pose local = own ? glide->start : eng_read_local(node);
#else
    const eng_pose local = own ? glide->start : node->local;
#endif
    glide->from = parent ? eng_compose_cached(above ? above->from : eng_nodes[parent - 1].world, local, basis, parent) : local;
}

static bool eng_gliding(uint32_t slot)
{
    const eng_glide *glide = eng_glide_at(slot);
    return glide && eng_current(glide->tick, glide->cadence);
}

static inline bool eng_hidden(uint64_t id);
static void eng_stale_views(void);
static eng_bounds eng_anchor_bounds(const eng_set *set, eng_pose pose);

// Where a node that is still moving comes from.
static bool eng_read_span(uint32_t slot, eng_glide_span *span)
{
    if (!ENG_HIERARCHY || !eng_gliding(slot)) return false;
    const eng_glide *glide = eng_glide_at(slot);
    *span = (eng_glide_span){glide->from, glide->tick, glide->cadence};
    if (eng_hidden(slot)) span->from.scale = (eng_vec){0, 0, 0};
    return true;
}

// The pose of this frame.
static eng_pose eng_shown_pose(uint32_t slot)
{
    const eng_pose to = eng_nodes[slot].world;
    if (!eng_gliding(slot)) return to;
    const eng_glide *glide = eng_glide_at(slot);
    const eng_pose from = glide->from;
    const float t = eng_cadences[glide->cadence].progress;
    if (t >= 1) return to;
    const float *a = &from.position.x, *b = &to.position.x;
    eng_pose pose;
    float *out = &pose.position.x;
    const float turn = a[3]*b[3] + a[4]*b[4] + a[5]*b[5] + a[6]*b[6] < 0 ? -1 : 1;
    for (unsigned i = 0; i < 10; ++i) {
        const float start = i >= 3 && i < 7 ? a[i] * turn : a[i];
        out[i] = start + (b[i] - start) * t;
    }
    const eng_quat q = pose.rotation;
    const float length = 1 / sqrtf(q.x*q.x + q.y*q.y + q.z*q.z + q.w*q.w);
    pose.rotation = (eng_quat){q.x * length, q.y * length, q.z * length, q.w * length};
    return pose;
}

// The smallest sphere around two spheres contains the motion between them.
static eng_bounds eng_cover_bounds(eng_bounds a, eng_bounds b)
{
    const float x = b.x - a.x, y = b.y - a.y, z = b.z - a.z;
    const float length = sqrtf(x*x + y*y + z*z);
    if (length + b.radius <= a.radius) return a;
    if (length + a.radius <= b.radius) return b;
    const float radius = (length + a.radius + b.radius) * 0.5f, t = (radius - a.radius) / length;
    return (eng_bounds){a.x + x*t, a.y + y*t, a.z + z*t, radius * (1 + 8 * FLT_EPSILON)};
}

// Reserve before workers add moves.
static void eng_reserve_glides(eng_glide_set *set, size_t rows)
{
    const size_t old = set->index_capacity;
    if (rows > old) {
        set->index = eng_reserve(set->index, &set->index_capacity, rows, sizeof(*set->index));
        memset(set->index + old, 0, (set->index_capacity - old) * sizeof(*set->index));
    }
    set->moves = eng_reserve(set->moves, &set->capacity, rows, sizeof(*set->moves));
    gpu_reserve_marks(&set->mirror, rows);
}

static inline void eng_touch_shared(gpu_mirror *mirror, uint32_t row)
{
    const uint64_t bit = UINT64_C(1) << (row % 64);
    for (unsigned i = 0; i < GPU_FRAMES; ++i) {
        uint64_t *word = &mirror->frames[i].dirty[row / 64];
        if (!(__atomic_load_n(word, __ATOMIC_RELAXED) & bit)) __atomic_fetch_or(word, bit, __ATOMIC_RELAXED);
    }
}

// The GPU writes the pose of a row from its first motion on. NULL places it.
// False while the row never moved: its table holds the pose.
static bool eng_glide_row(eng_glide_set *set, uint32_t row, uint32_t owner, const eng_glide_span *span, eng_pose to)
{
    uint32_t at = set->index[row];
    if (!at) {
        if (!span) return false;
        at = set->index[row] = __atomic_add_fetch(&set->count, 1, __ATOMIC_RELAXED);
    }
    --at;
    to.rotation = eng_unit_quat(to.rotation);
    const eng_pose from = span ? span->from : to;
    eng_glide_move *move = &set->moves[at];
    *move = (eng_glide_move){.row = row, .tick = span ? span->tick : 0, .cadence = span ? span->cadence : 0, .set = owner};
    memcpy(move->from, &from.position, 12);
    memcpy(move->turned_from, &from.rotation, 16);
    memcpy(move->scale_from, &from.scale, 12);
    memcpy(move->to, &to.position, 12);
    memcpy(move->turned_to, &to.rotation, 16);
    memcpy(move->scale_to, &to.scale, 12);
    eng_touch_shared(&set->mirror, at);
    return true;
}

static int eng_move_order(const void *a, const void *b)
{
    const uint32_t x = ((const eng_glide_move *)a)->row, y = ((const eng_glide_move *)b)->row;
    return (x > y) - (x < y);
}

// Workers add moves in any order. Keep them in the order of their rows, so
// that later steps write neighbors together.
static void eng_sort_glides(eng_glide_set *set)
{
    if (set->sorted && set->count - set->sorted <= set->sorted / 8) return;
    qsort(set->moves, set->count, sizeof(*set->moves), eng_move_order);
    for (uint32_t i = 0; i < set->count; ++i) {
        set->index[set->moves[i].row] = i + 1;
        gpu_touch(&set->mirror, i);
    }
    set->sorted = set->count;
}

// The table keeps an old pose once a row has moved with a cadence.
static void eng_land_item(const eng_glide_move *move, eng_item *item)
{
    memcpy(item->position, move->to, sizeof(move->to));
    memcpy(item->rotation, move->turned_to, sizeof(move->turned_to));
    memcpy(item->scale, move->scale_to, sizeof(move->scale_to));
}

static inline eng_item eng_read_item(const eng_glide_set *set, const eng_item *items, size_t row)
{
    eng_item item = items[row];
    if (set->count && row < set->index_capacity && set->index[row]) eng_land_item(&set->moves[set->index[row] - 1], &item);
    return item;
}

// Rows are about to be numbered again. Restore what the GPU wrote over them.
static void eng_forget_glides(eng_glide_set *set, eng_item *items, gpu_mirror *rows)
{
    for (uint32_t i = 0; i < set->count; ++i) {
        const uint32_t row = set->moves[i].row;
        eng_land_item(&set->moves[i], &items[row]);
        gpu_touch(rows, row);
        set->index[row] = 0;
    }
    set->count = set->sorted = 0;
}

// The clock of the frame. Poses change until the last step has ended, and once
// more to land exactly.
static void eng_advance_cadences(uint64_t now)
{
    bool moving = false;
    for (uint32_t i = 0; i < eng_cadence_count; ++i) {
        eng_cadence *cadence = &eng_cadences[i];
        const uint64_t age = now > cadence->deadline ? now - cadence->deadline : 0;
        cadence->progress = age < cadence->period ? (float)((double)age / (double)cadence->period) : 1;
        moving |= cadence->progress < 1;
    }
    if (moving) eng_flight = ENG_GLIDING;
    else if (eng_flight) --eng_flight;
    if (!eng_flight) return;
    eng_due |= eng_step_due;
    if (eng_step_rows) eng_stale_views();
}

typedef struct { eng_glide_set *set; size_t changes; } eng_settling;

static void eng_settle_moves(uint32_t first, uint32_t last, void *context)
{
    eng_settling *settling = context;
    const bool anchors = settling->set == &eng_anchor_glides;
    for (uint32_t i = first; i < last; ++i) {
        eng_glide_move *move = &settling->set->moves[i];
        if (!move->tick) continue;
        const eng_cadence *cadence = &eng_cadences[move->cadence];
        const bool current = cadence->tick == move->tick;
        // The propagation of the step already told of its rows.
        if (current && cadence->fresh) continue;
        // Arrived: this is the last frame that has to draw it again.
        if (!current || cadence->progress >= 1) move->tick = 0;
        eng_bounds bounds;
        uint64_t layers;
        if (anchors) {
            const eng_set *set = &eng_scene.sets[move->set];
            eng_pose to;
            memcpy(&to.position, move->to, 12);
            memcpy(&to.scale, move->scale_to, 12);
            eng_pose from;
            memcpy(&from.position, move->from, 12);
            memcpy(&from.scale, move->scale_from, 12);
            bounds = eng_cover_bounds(eng_anchor_bounds(set, from), eng_anchor_bounds(set, to));
            layers = set->caster_layers;
        } else {
            const eng_batch *batch = &eng_batches[eng_instance_batches[move->row]];
            bounds = eng_instance_bounds[move->row];
            layers = batch->casts ? batch->layers : 0;
        }
        if (!layers) continue;
        eng_caster_changes[__atomic_fetch_add(&settling->changes, 1, __ATOMIC_RELAXED)] = (eng_caster_change){bounds, layers};
    }
}

// Shadows follow the poses of each frame. A map kept between two steps would
// shade moving casters with where they were. Tell of the rows on their way, and
// once more of those that arrived.
static void eng_settle_step(void)
{
    if (!(ENG_EFFECTS & 2) || (!eng_stepped && !eng_flight)) return;
    for (unsigned i = 0; i < 2; ++i) {
        eng_glide_set *set = i ? &eng_anchor_glides : &eng_row_glides;
        if (!set->count) continue;
        eng_caster_changes = eng_reserve(eng_caster_changes, &eng_caster_change_capacity,
            eng_caster_change_count + set->count, sizeof(*eng_caster_changes));
        eng_settling settling = {set, eng_caster_change_count};
        recs_parallel_range(eng_settle_moves, 0, set->count, 2048, &settling);
        eng_caster_change_count = settling.changes;
    }
}

// What the frames until the next step must refresh.
static void eng_keep_step(unsigned due, bool rows)
{
    eng_stepped = false;
    for (uint32_t i = 0; i < eng_cadence_count; ++i) eng_cadences[i].fresh = false;
    eng_step_due = due;
    eng_step_rows = rows;
}

// Keep the local poses that a new tree is compared with.
static void eng_recall_locals(void)
{
#if !ENG_COMPACT
    eng_recall_count = eng_cadence_count ? eng_node_capacity : 0;
    eng_recalled = eng_reserve(eng_recalled, &eng_recall_capacity, eng_recall_count, sizeof(*eng_recalled));
    for (size_t i = 0; i < eng_recall_count; ++i) eng_recalled[i] = eng_motions[i].local;
#endif
}

static void eng_free_glides(void)
{
    free(eng_cadences);
    free(eng_glides);
    free(eng_recalled);
    for (unsigned i = 0; i < 2; ++i) {
        eng_glide_set *set = i ? &eng_anchor_glides : &eng_row_glides;
        free(set->moves);
        free(set->index);
    }
}
