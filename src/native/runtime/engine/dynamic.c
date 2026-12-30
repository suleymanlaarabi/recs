/* Meshes whose points and faces the program writes. */

// The simulation compares each changed table of a MeshData with the copy it
// sent last, one page at a time, and records the pages that differ. The
// renderer owns a second copy, from which it encodes vertices, and refills the
// device from it. A mesh nobody writes costs one record and no comparison.
enum { ENG_POINTS, ENG_FACES, ENG_COLORS, ENG_NORMALS, ENG_BONES, ENG_JOINTS, ENG_WEIGHTS, ENG_MOVES, ENG_UVS, ENG_MESH_TABLES };
enum { ENG_PAGE = 256 };
static const uint8_t eng_table_stride[ENG_MESH_TABLES] = {12, 12, 3, 12, 44, 8, 16, 20, 8};

// The component of the program. Bit N of `changes` tells that table N may have
// changed, bit N + 16 tells it to `meshes/query.c`, which owns the index. Copying
// the component sets every bit.
typedef struct { const char *data; uint32_t count, capacity; } eng_mesh_table;
struct eng_mesh_data { eng_mesh_table tables[ENG_MESH_TABLES]; uint32_t changes; eng_mesh_table index; };
_Static_assert(sizeof(struct eng_mesh_data) == 168, "MeshData layout");

typedef struct { uint32_t parent; eng_pose rest; } eng_bone;
typedef struct { uint32_t slider, point; eng_vec move; } eng_slider_move;
_Static_assert(sizeof(eng_bone) == 44 && sizeof(eng_slider_move) == 20, "MeshData layout");
struct eng_mesh_bend { eng_mesh_table bones, sliders; }; // MeshPose

typedef struct {
    uint8_t op, table;
    uint32_t total; // items of the table after the change
    uint32_t first, count; // items that follow the record
    uint64_t id;
} eng_pages_op;
typedef struct {
    uint8_t op; bool casts; eng_color color;
    uint64_t id, shape, layers; // `shape` is the entity that owns the MeshData
    eng_bloom bloom;
    eng_pose pose;
} eng_dynamic_op;
// The bones, then the sliders, follow.
typedef struct { uint8_t op; uint32_t bones, sliders; uint64_t id; } eng_bend_op;
typedef struct { uint8_t op; eng_color color; float width, pixels; uint64_t id; } eng_outline_op;

/* The simulation's half. */

typedef struct {
    uint64_t id;
    bool seen;
    eng_mesh_table sent[ENG_MESH_TABLES]; // the capacity is in whole pages
    uint32_t *tops; // largest point of every page of faces
    size_t top_capacity;
} eng_mesh_source;
static eng_mesh_source *eng_mesh_sources;
static size_t eng_mesh_source_count, eng_mesh_source_capacity;
static eng_canvas_index eng_mesh_source_slots;

static inline uint32_t eng_pages(uint32_t items) { return items / ENG_PAGE + (items % ENG_PAGE != 0); }

typedef struct {
    const char *now;
    char *sent;
    uint32_t *tops;
    uint8_t *changed; // 1: differs, 2: holds a number out of range
    uint32_t count, known, table;
} eng_page_scan;

static void eng_scan_pages(uint32_t first, uint32_t last, void *context)
{
    const eng_page_scan *scan = context;
    const size_t stride = eng_table_stride[scan->table];
    for (uint32_t page = first; page < last; ++page) {
        const uint32_t start = page * ENG_PAGE;
        const uint32_t items = scan->count - start < ENG_PAGE ? scan->count - start : ENG_PAGE;
        const char *now = scan->now + start * stride;
        char *sent = scan->sent + start * stride;
        scan->changed[page] = 0;
        const bool same = start + items <= scan->known && !memcmp(now, sent, items * stride);
        // A last page that lost faces has another top with the same first bytes.
        if (scan->table == ENG_FACES && (!same || items < ENG_PAGE)) {
            const uint32_t *points = (const void *)now;
            uint32_t top = 0;
            for (uint32_t i = 0; i < items * 3; ++i) top = points[i] > top ? points[i] : top;
            scan->tops[page] = top;
        }
        if (same) continue;
        memcpy(sent, now, items * stride);
        scan->changed[page] = 1;
        if (scan->table == ENG_POINTS || scan->table == ENG_NORMALS) {
            // Infinity, NaN, and what the position format cannot hold: 2^62.
            const uint32_t *bits = (const void *)now;
            uint32_t wrong = 0;
            for (uint32_t i = 0; i < items * 3; ++i) wrong |= (bits[i] & 0x7fffffffu) >= 0x5e800000u;
            scan->changed[page] |= (uint8_t)(wrong << 1);
        }
    }
}

static void eng_send_table(eng_mesh_source *source, unsigned table, const eng_mesh_table *now)
{
    static uint8_t *changed;
    static size_t changed_capacity;
    eng_mesh_table *sent = &source->sent[table];
    const size_t stride = eng_table_stride[table];
    const uint32_t pages = eng_pages(now->count), known = sent->count < now->count ? sent->count : now->count;
    if (pages * (size_t)ENG_PAGE > sent->capacity) {
        size_t capacity = sent->capacity;
        char *data = (char *)sent->data;
        data = eng_reserve(data, &capacity, pages * (size_t)ENG_PAGE, stride);
        sent->data = data;
        sent->capacity = (uint32_t)capacity;
    }
    if (table == ENG_FACES)
        source->tops = eng_reserve(source->tops, &source->top_capacity, pages, sizeof(*source->tops));
    changed = eng_reserve(changed, &changed_capacity, pages, 1);
    eng_page_scan scan = {now->data, (char *)sent->data, source->tops, changed, now->count, known, table};
    recs_parallel_range(eng_scan_pages, 0, pages, 64, &scan);
    bool any = false;
    for (uint32_t page = 0; page < pages;) {
        if (!changed[page]) { ++page; continue; }
        const uint32_t from = page;
        uint8_t state = 0;
        while (page < pages && changed[page]) state |= changed[page++];
        if (state & 2)
            eng_error(table == ENG_POINTS ? "MeshData points must be finite" : "MeshData normals must be finite");
        const uint32_t first = from * ENG_PAGE, end = page == pages ? now->count : page * ENG_PAGE;
        const size_t bytes = (end - first) * stride;
        eng_pages_op *op = eng_append(ENG_SHAPES, sizeof(*op) + bytes);
        *op = (eng_pages_op){ENG_OP_PAGES, (uint8_t)table, now->count, first, end - first, source->id};
        memcpy(op + 1, now->data + first * stride, bytes);
        any = true;
    }
    if (!any && sent->count != now->count)
        ENG_RECORD(ENG_SHAPES, eng_pages_op, ENG_OP_PAGES, (uint8_t)table, now->count, 0, 0, source->id);
    sent->count = now->count;
}

static void eng_free_mesh_source(eng_mesh_source *source)
{
    for (unsigned i = 0; i < ENG_MESH_TABLES; ++i) free((char *)source->sent[i].data);
    free(source->tops);
}

static eng_mesh_source *eng_find_mesh_source(uint64_t id)
{
    const size_t row = eng_find_slot(&eng_mesh_source_slots, id);
    if (row < eng_mesh_source_count && eng_mesh_sources[row].id == id) return &eng_mesh_sources[row];
    eng_mesh_sources = eng_reserve(eng_mesh_sources, &eng_mesh_source_capacity, eng_mesh_source_count + 1,
                                   sizeof(*eng_mesh_sources));
    eng_set_slot(&eng_mesh_source_slots, id, eng_mesh_source_count);
    eng_mesh_sources[eng_mesh_source_count] = (eng_mesh_source){.id = id};
    return &eng_mesh_sources[eng_mesh_source_count++];
}

static bool eng_finite_pose(const eng_pose *pose)
{
    const eng_quat q = pose->rotation;
    return eng_finite_vec(pose->position) && eng_finite_vec(pose->scale)
        && isnormal(q.x*q.x + q.y*q.y + q.z*q.z + q.w*q.w);
}

// These tables change rarely: read them whole.
static void eng_check_bend(const eng_mesh_data *mesh)
{
    const uint32_t points = mesh->tables[ENG_POINTS].count, bones = mesh->tables[ENG_BONES].count;
    const eng_bone *bone = (const void *)mesh->tables[ENG_BONES].data;
    if (bones > UINT16_MAX) eng_error("MeshData has too many bones");
    for (uint32_t i = 0; i < bones; ++i) {
        if (bone[i].parent != UINT32_MAX && bone[i].parent >= i)
            eng_error("a MeshData bone must come after its parent");
        if (!eng_finite_pose(&bone[i].rest)) eng_error("MeshData bones must be finite");
    }
    const uint32_t joints = mesh->tables[ENG_JOINTS].count;
    if (joints != mesh->tables[ENG_WEIGHTS].count || (joints && joints != points))
        eng_error("MeshData needs joints and weights for every point, or none");
    const uint16_t *joint = (const void *)mesh->tables[ENG_JOINTS].data;
    const float *weight = (const void *)mesh->tables[ENG_WEIGHTS].data;
    for (size_t i = 0; i < (size_t)joints * 4; ++i) {
        if (!(weight[i] >= 0 && weight[i] <= FLT_MAX / 4)) eng_error("MeshData weights must be finite and positive");
        if (weight[i] > 0 && joint[i] >= bones) eng_error("a MeshData joint names a missing bone");
    }
    const eng_slider_move *move = (const void *)mesh->tables[ENG_MOVES].data;
    for (uint32_t i = 0; i < mesh->tables[ENG_MOVES].count; ++i) {
        if (move[i].point >= points) eng_error("a MeshData slider moves a missing point");
        if (move[i].slider > UINT16_MAX) eng_error("MeshData has too many sliders");
        if (!eng_finite_vec(move[i].move)) eng_error("MeshData moves must be finite");
    }
}

static void eng_check_bloom(eng_bloom bloom)
{
    if (!(bloom.intensity >= 0 && bloom.intensity <= 16))
        eng_error("Bloom intensity must be between zero and sixteen");
}

ENG_API void eng_add_instance(uint64_t id, eng_pose pose, eng_color color, uint64_t layers, eng_bloom bloom,
                              bool casts, uint64_t shape)
{
    eng_check_bloom(bloom);
    ENG_RECORD_POSED(ENG_SURFACES, eng_dynamic_op, &pose, ENG_OP_DYNAMIC, casts, color, id, shape, layers, bloom);
}

ENG_API void eng_pose_mesh(uint64_t id, const eng_mesh_bend *bend)
{
    const eng_pose *bones = (const void *)bend->bones.data;
    const float *sliders = (const void *)bend->sliders.data;
    if (!bend->bones.count && !bend->sliders.count) return;
    for (uint32_t i = 0; i < bend->bones.count; ++i)
        if (!eng_finite_pose(&bones[i])) eng_error("MeshPose bones must be finite, with a nonzero rotation");
    for (uint32_t i = 0; i < bend->sliders.count; ++i)
        if (!isfinite(sliders[i])) eng_error("MeshPose sliders must be finite");
    const size_t size = bend->bones.count * sizeof(eng_pose), more = bend->sliders.count * sizeof(float);
    eng_bend_op *op = eng_append(ENG_SURFACES, sizeof(*op) + size + more);
    *op = (eng_bend_op){ENG_OP_BEND, bend->bones.count, bend->sliders.count, id};
    if (size) memcpy(op + 1, bones, size);
    if (more) memcpy((char *)(op + 1) + size, sliders, more);
}

ENG_API void eng_outline_mesh(uint64_t id, eng_color color, float width, float pixels)
{
    if (!(width >= 0 && pixels >= 0) || !isfinite(width) || !isfinite(pixels)) eng_error("Outline width and pixels must be finite and positive");
    if (width > 0) ENG_RECORD(ENG_SURFACES, eng_outline_op, ENG_OP_OUTLINE, color, width, pixels, id);
}

ENG_API void eng_add_dynamic(uint64_t id, eng_pose pose, eng_color color, uint64_t layers, eng_bloom bloom,
                             bool casts, eng_mesh_data *mesh)
{
    eng_check_bloom(bloom);
    const size_t known = eng_mesh_source_count;
    eng_mesh_source *source = eng_find_mesh_source(id);
    source->seen = true;
    // A mesh the program never writes can live in read-only memory: its tables
    // are empty and its bits stay.
    uint32_t changes = mesh->changes & ((1u << ENG_MESH_TABLES) - 1), items = 0;
    if (eng_mesh_source_count != known) changes = (1u << ENG_MESH_TABLES) - 1;
    for (unsigned i = 0; i < ENG_MESH_TABLES; ++i) items |= mesh->tables[i].count | source->sent[i].count;
    if (changes && items) {
        const uint32_t points = mesh->tables[ENG_POINTS].count;
        for (unsigned i = 0; i < ENG_MESH_TABLES; ++i)
            if (changes >> i & 1) eng_send_table(source, i, &mesh->tables[i]);
        for (unsigned i = ENG_COLORS; i <= ENG_NORMALS; ++i)
            if (mesh->tables[i].count && mesh->tables[i].count != points)
                eng_error(i == ENG_COLORS ? "MeshData needs one color per point, or none"
                                          : "MeshData needs one normal per point, or none");
        if (mesh->tables[ENG_UVS].count && mesh->tables[ENG_UVS].count != points)
            eng_error("MeshData needs one uv per point, or none");
        for (uint32_t i = 0; i < eng_pages(mesh->tables[ENG_FACES].count); ++i)
            if (source->tops[i] >= points) {
                char message[128];
                snprintf(message, sizeof(message), "a MeshData face names point %u of %u", source->tops[i], points);
                eng_error(message);
            }
        if ((changes & (1u << ENG_POINTS | 15u << ENG_BONES))
            && (mesh->tables[ENG_BONES].count | mesh->tables[ENG_JOINTS].count | mesh->tables[ENG_WEIGHTS].count
                | mesh->tables[ENG_MOVES].count))
            eng_check_bend(mesh);
        mesh->changes &= ~((1u << ENG_MESH_TABLES) - 1);
    }
    ENG_RECORD_POSED(ENG_SURFACES, eng_dynamic_op, &pose, ENG_OP_DYNAMIC, casts, color, id, id, layers, bloom);
}

// After a pass over every mesh, forget those it did not meet.
static void eng_sweep_mesh_sources(void)
{
    for (size_t i = 0; i < eng_mesh_source_count;) {
        eng_mesh_source *source = &eng_mesh_sources[i];
        if (source->seen) {
            source->seen = false;
            ++i;
            continue;
        }
        eng_free_mesh_source(source);
        if (eng_find_slot(&eng_mesh_source_slots, source->id) == i)
            eng_mesh_source_slots.slots[(uint32_t)source->id] = 0;
        if (i != --eng_mesh_source_count) {
            *source = eng_mesh_sources[eng_mesh_source_count];
            // A newer entity can own the slot already.
            if (eng_find_slot(&eng_mesh_source_slots, source->id) == eng_mesh_source_count)
                eng_set_slot(&eng_mesh_source_slots, source->id, i);
        }
    }
}

/* The renderer's half. */

typedef struct { uint64_t position; int16_t normal[2]; uint8_t color[4]; } eng_dynamic_vertex;
_Static_assert(sizeof(eng_dynamic_vertex) == 16, "vertex layout");
typedef struct { eng_vec low, high; } eng_page_box;

enum { ENG_BLOCK = 1024, ENG_BLOCK_REFS = 12 };
// Faces culled together, with the pages of points they use. A block with more
// pages than fit reads its own points.
typedef struct { eng_vec center, half; uint32_t count, pages[ENG_BLOCK_REFS]; } eng_face_block;
typedef struct { gpu_slice faces; uint32_t count; float error; } eng_shape_level;
typedef struct { uint32_t slider; eng_vec move, turn; } eng_point_move;
_Static_assert(sizeof(eng_point_move) == 28, "move layout");

// The shape of one MeshData. Any number of entities draw it.
typedef struct {
    uint64_t id;
    bool seen;
    bool linked; // `starts` and `links` describe the faces
    bool all; // every vertex is stale
    bool grouped; // the blocks describe the faces
    bool skin_stale, moves_stale, uvs_stale;
    char *tables[ENG_MESH_TABLES]; // whole pages
    size_t capacities[ENG_MESH_TABLES];
    uint32_t counts[ENG_MESH_TABLES];
    // The faces around point P are links[starts[P] .. starts[P + 1]].
    uint32_t *starts, *links;
    size_t start_capacity, link_capacity;
    eng_dynamic_vertex *vertices;
    uint64_t *stale; // vertices to encode again
    eng_page_box *boxes;
    eng_face_block *blocks;
    size_t vertex_capacity, stale_capacity, box_capacity, block_capacity;
    gpu_mirror vertex_rows, face_rows; // by page
    gpu_slice vertices_gpu, faces_gpu, uvs_gpu;
    eng_vec center; // of the box around the points, in the axes of the mesh
    float radius;
    uint64_t version; // of the rest shape, its bones and its sliders
    uint64_t prepared; // version that the fields below for posed entities follow
    uint32_t still; // packets since the last change
    bool leveled;
    eng_shape_level levels[ENG_SHAPE_LEVELS];
    uint32_t level_count;
    // For posed entities.
    float (*unrest)[12]; // from the shape to the axes of each bone
    eng_bounds *spheres; // points that follow each bone, then those that follow none
    float *reaches; // longest move of each slider
    size_t unrest_capacity, sphere_capacity, reach_capacity;
    uint32_t slider_count;
    gpu_slice skin_gpu, move_starts_gpu, moves_gpu;
} eng_dynamic;

// One entity that draws a shape.
typedef struct {
    uint64_t id, shape_id, layers;
    bool seen, casts, shown, mirrored;
    bool bent; // draws from `vertices`
    bool was_bent; // before this pass
    bool rebend; // `vertices` are out of date
    uint32_t shape; // UINT32_MAX without a shape
    float outline, outline_pixels; // width, zero without one, and its least on screen
    uint32_t outline_color;
    eng_pose pose;
    eng_bounds bounds; // in the world
    // Transforms of the bones, then sliders, as the program gave them.
    float *given;
    uint32_t bones, sliders;
    size_t given_capacity;
    float *matrices;
    size_t matrix_capacity;
    eng_vec center;
    float radius;
    uint64_t version; // of the shape that `matrices` follow
    gpu_slice vertices;
} eng_placed;

static eng_dynamic *eng_dynamics;
static size_t eng_dynamic_count, eng_dynamic_capacity;
static eng_canvas_index eng_dynamic_slots;
static eng_placed *eng_placed_rows;
static size_t eng_placed_count, eng_placed_capacity;
static eng_canvas_index eng_placed_slots;
// Entities by shape: those of shape S are order[firsts[S] .. firsts[S + 1]].
static uint32_t *eng_placed_order, *eng_shape_firsts;
static size_t eng_order_capacity, eng_first_capacity;
static eng_item *eng_dynamic_items;
static size_t eng_dynamic_item_capacity;
static gpu_mirror eng_dynamic_rows;
static gpu_slice eng_dynamic_items_gpu, eng_bends_gpu;
// Changes with every image a shadow map can have of these meshes.
static uint64_t eng_dynamic_version;

static eng_dynamic *eng_find_dynamic(uint64_t id)
{
    const size_t row = eng_find_slot(&eng_dynamic_slots, id);
    return row < eng_dynamic_count && eng_dynamics[row].id == id ? &eng_dynamics[row] : NULL;
}

static eng_dynamic *eng_open_dynamic(uint64_t id)
{
    eng_dynamic *mesh = eng_find_dynamic(id);
    if (mesh) return mesh;
    eng_dynamics = eng_reserve(eng_dynamics, &eng_dynamic_capacity, eng_dynamic_count + 1, sizeof(*eng_dynamics));
    eng_set_slot(&eng_dynamic_slots, id, eng_dynamic_count);
    eng_dynamics[eng_dynamic_count] = (eng_dynamic){.id = id};
    return &eng_dynamics[eng_dynamic_count++];
}

static void eng_drop_levels(eng_dynamic *mesh)
{
    for (uint32_t i = 0; i < mesh->level_count; ++i) gpu_retire(&mesh->levels[i].faces);
    mesh->level_count = 0;
    mesh->leveled = false;
    mesh->still = 0;
}

static inline void eng_mark_vertex(eng_dynamic *mesh, uint32_t point)
{
    mesh->stale[point / 64] |= UINT64_C(1) << (point % 64);
}

// Items `first` and up of one table replace the copy of the renderer.
static void eng_replay_pages(const eng_pages_op *op)
{
    eng_dynamic *mesh = eng_open_dynamic(op->id);
    const unsigned table = op->table;
    const size_t stride = eng_table_stride[table];
    const uint32_t old = mesh->counts[table], total = op->total;
    if (table <= ENG_NORMALS) {
        eng_cancel_levels(mesh->id);
        eng_drop_levels(mesh);
    }
    mesh->tables[table] = eng_reserve(mesh->tables[table], &mesh->capacities[table],
                                      eng_pages(total) * (size_t)ENG_PAGE, stride);
    mesh->counts[table] = total;
    char *to = mesh->tables[table] + op->first * stride;
    const char *from = (const char *)(op + 1);
    if (table >= ENG_BONES) {
        mesh->skin_stale |= table < ENG_MOVES;
        mesh->moves_stale |= table == ENG_MOVES;
        mesh->uvs_stale |= table == ENG_UVS;
        memcpy(to, from, op->count * stride);
        return;
    }
    if (table == ENG_POINTS) mesh->skin_stale = true;
    if (table != ENG_COLORS) mesh->moves_stale = true;
    if (table == ENG_FACES) {
        mesh->linked = mesh->grouped = false;
        for (uint32_t page = op->first / ENG_PAGE; page < eng_pages(op->first + op->count); ++page)
            gpu_touch(&mesh->face_rows, page);
    }
    if (table == ENG_POINTS) {
        mesh->linked &= old == total;
        const size_t words = mesh->stale_capacity, pages = eng_pages(total);
        mesh->vertices = eng_reserve(mesh->vertices, &mesh->vertex_capacity, pages * ENG_PAGE, sizeof(*mesh->vertices));
        mesh->boxes = eng_reserve(mesh->boxes, &mesh->box_capacity, pages, sizeof(*mesh->boxes));
        mesh->stale = eng_reserve(mesh->stale, &mesh->stale_capacity, pages * (ENG_PAGE / 64), sizeof(*mesh->stale));
        if (mesh->stale_capacity > words)
            memset(mesh->stale + words, 0, (mesh->stale_capacity - words) * sizeof(*mesh->stale));
    }
    // A table that appears, goes away or changes size concerns every vertex.
    // So does a change of a large part of it, which costs less than a search.
    if (table == ENG_FACES || old != total || op->count > total / 4) mesh->all = true;
    if (!mesh->all) {
        const bool around = table == ENG_POINTS && !mesh->counts[ENG_NORMALS];
        for (uint32_t i = 0; i < op->count; ++i) {
            if (!memcmp(to + i * stride, from + i * stride, stride)) continue;
            const uint32_t point = op->first + i;
            eng_mark_vertex(mesh, point);
            if (!around) continue;
            const uint32_t *faces = (const void *)mesh->tables[ENG_FACES];
            for (uint32_t j = mesh->starts[point]; j < mesh->starts[point + 1]; ++j)
                for (unsigned k = 0; k < 3; ++k) eng_mark_vertex(mesh, faces[mesh->links[j] * 3 + k]);
        }
    }
    memcpy(to, from, op->count * stride);
}

static void eng_link_faces(eng_dynamic *mesh)
{
    const uint32_t points = mesh->counts[ENG_POINTS], corners = mesh->counts[ENG_FACES] * 3;
    const uint32_t *faces = (const void *)mesh->tables[ENG_FACES];
    mesh->starts = eng_reserve(mesh->starts, &mesh->start_capacity, (size_t)points + 2, sizeof(*mesh->starts));
    mesh->links = eng_reserve(mesh->links, &mesh->link_capacity, corners, sizeof(*mesh->links));
    // Count into the entry after next, so that filling leaves the starts.
    uint32_t *starts = mesh->starts;
    memset(starts, 0, ((size_t)points + 2) * sizeof(*starts));
    for (uint32_t i = 0; i < corners; ++i) ++starts[faces[i] + 2];
    for (uint32_t i = 2; i < points + 2; ++i) starts[i] += starts[i - 1];
    for (uint32_t i = 0; i < corners; ++i) mesh->links[starts[faces[i] + 1]++] = i / 3;
    mesh->linked = true;
}

// The same format as `pack_position` in src/geometry/mod.rs.
static uint64_t eng_pack_position(eng_vec p)
{
    const float largest = fmaxf(fabsf(p.x), fmaxf(fabsf(p.y), fabsf(p.z)));
    int e = -64;
    if (largest > 0) {
        frexpf(largest, &e);
        if (e < -64) e = -64;
        // The next power of two, unless rounding reaches it.
        if (ldexp(largest, 18 - e) >= 262143.5) ++e;
    }
    const double scale = ldexp(1, 18 - e);
    const uint64_t mask = 0x7ffff;
    return (uint64_t)(e + 64) << 57 | ((uint64_t)lrint(p.x * scale) & mask)
        | ((uint64_t)lrint(p.y * scale) & mask) << 19 | ((uint64_t)lrint(p.z * scale) & mask) << 38;
}

static void eng_pack_normal(eng_vec n, int16_t *out)
{
    const float sum = fmaxf(fabsf(n.x) + fabsf(n.y) + fabsf(n.z), FLT_MIN);
    float x = n.x / sum, y = n.y / sum;
    if (n.z < 0) {
        const float flat = x;
        x = (1 - fabsf(y)) * (x >= 0 ? 1 : -1);
        y = (1 - fabsf(flat)) * (y >= 0 ? 1 : -1);
    }
    out[0] = (int16_t)lrintf(fminf(1, fmaxf(-1, x)) * 32767);
    out[1] = (int16_t)lrintf(fminf(1, fmaxf(-1, y)) * 32767);
}

// The sum of the normals around a point, each weighted by the area of its face.
static eng_vec eng_point_normal(const eng_dynamic *mesh, const eng_vec *points, uint32_t point)
{
    const uint32_t *faces = (const void *)mesh->tables[ENG_FACES];
    eng_vec sum = {0, 0, 0};
    for (uint32_t i = mesh->starts[point]; i < mesh->starts[point + 1]; ++i) {
        const uint32_t *face = faces + (size_t)mesh->links[i] * 3;
        const eng_vec a = points[face[0]];
        const eng_vec n = eng_cross(eng_sub3(points[face[1]], a), eng_sub3(points[face[2]], a));
        sum = (eng_vec){sum.x + n.x, sum.y + n.y, sum.z + n.z};
    }
    return sum.x || sum.y || sum.z ? sum : (eng_vec){0, 1, 0};
}

static void eng_encode_pages(uint32_t first, uint32_t last, void *context)
{
    eng_dynamic *mesh = context;
    const eng_vec *points = (const void *)mesh->tables[ENG_POINTS], *normals = (const void *)mesh->tables[ENG_NORMALS];
    const eng_color *colors = (const void *)mesh->tables[ENG_COLORS];
    const uint32_t count = mesh->counts[ENG_POINTS];
    const bool colored = mesh->counts[ENG_COLORS], given = mesh->counts[ENG_NORMALS];
    for (uint32_t page = first; page < last; ++page) {
        const uint32_t start = page * ENG_PAGE, end = count - start < ENG_PAGE ? count : start + ENG_PAGE;
        const uint64_t *stale = &mesh->stale[start / 64];
        if (!mesh->all && !(stale[0] | stale[1] | stale[2] | stale[3])) continue;
        eng_page_box box = {points[start], points[start]};
        for (uint32_t i = start; i < end; ++i) {
            const eng_vec p = points[i];
            box.low = (eng_vec){fminf(box.low.x, p.x), fminf(box.low.y, p.y), fminf(box.low.z, p.z)};
            box.high = (eng_vec){fmaxf(box.high.x, p.x), fmaxf(box.high.y, p.y), fmaxf(box.high.z, p.z)};
            if (!mesh->all && !(mesh->stale[i / 64] >> (i % 64) & 1)) continue;
            eng_dynamic_vertex vertex = {.position = eng_pack_position(p)};
            eng_pack_normal(given ? normals[i] : eng_point_normal(mesh, points, i), vertex.normal);
            if (colored) memcpy(vertex.color, (uint8_t[]){colors[i].r, colors[i].g, colors[i].b, 255}, 4);
            mesh->vertices[i] = vertex;
        }
        mesh->boxes[page] = box;
    }
}

static void eng_group_faces(uint32_t first, uint32_t last, void *context)
{
    const eng_dynamic *mesh = context;
    const uint32_t *faces = (const void *)mesh->tables[ENG_FACES];
    for (uint32_t i = first; i < last; ++i) {
        eng_face_block *block = &mesh->blocks[i];
        const size_t start = (size_t)i * ENG_BLOCK * 3, all = (size_t)mesh->counts[ENG_FACES] * 3;
        const size_t end = start + ENG_BLOCK * 3 < all ? start + ENG_BLOCK * 3 : all;
        block->count = 0;
        for (size_t k = start; k < end && block->count <= ENG_BLOCK_REFS; ++k) {
            const uint32_t page = faces[k] / ENG_PAGE;
            uint32_t known = 0;
            while (known < block->count && block->pages[known] != page) ++known;
            if (known < block->count) continue;
            if (known < ENG_BLOCK_REFS) block->pages[known] = page;
            ++block->count;
        }
    }
}

static inline eng_page_box eng_join(eng_page_box a, eng_page_box b)
{
    return (eng_page_box){{fminf(a.low.x, b.low.x), fminf(a.low.y, b.low.y), fminf(a.low.z, b.low.z)},
                          {fmaxf(a.high.x, b.high.x), fmaxf(a.high.y, b.high.y), fmaxf(a.high.z, b.high.z)}};
}

static const eng_page_box eng_no_box = {{INFINITY, INFINITY, INFINITY}, {-INFINITY, -INFINITY, -INFINITY}};

// The sphere around a box. An empty box gives an empty sphere.
static eng_bounds eng_box_sphere(eng_page_box box)
{
    if (box.low.x > box.high.x) return (eng_bounds){0, 0, 0, 0};
    const eng_vec half = {(box.high.x - box.low.x) / 2, (box.high.y - box.low.y) / 2, (box.high.z - box.low.z) / 2};
    return (eng_bounds){box.low.x + half.x, box.low.y + half.y, box.low.z + half.z,
                        sqrtf(half.x*half.x + half.y*half.y + half.z*half.z)};
}

static void eng_bound_blocks(uint32_t first, uint32_t last, void *context)
{
    const eng_dynamic *mesh = context;
    const uint32_t *faces = (const void *)mesh->tables[ENG_FACES];
    const eng_vec *points = (const void *)mesh->tables[ENG_POINTS];
    for (uint32_t i = first; i < last; ++i) {
        eng_face_block *block = &mesh->blocks[i];
        eng_page_box box = eng_no_box;
        if (block->count <= ENG_BLOCK_REFS) {
            for (uint32_t k = 0; k < block->count; ++k) box = eng_join(box, mesh->boxes[block->pages[k]]);
        } else {
            const size_t start = (size_t)i * ENG_BLOCK * 3, all = (size_t)mesh->counts[ENG_FACES] * 3;
            const size_t end = start + ENG_BLOCK * 3 < all ? start + ENG_BLOCK * 3 : all;
            for (size_t k = start; k < end; ++k)
                box = eng_join(box, (eng_page_box){points[faces[k]], points[faces[k]]});
        }
        block->half = (eng_vec){(box.high.x - box.low.x) / 2, (box.high.y - box.low.y) / 2, (box.high.z - box.low.z) / 2};
        block->center = (eng_vec){box.low.x + block->half.x, box.low.y + block->half.y, box.low.z + block->half.z};
    }
}

static inline uint32_t eng_blocks(const eng_dynamic *mesh)
{
    return mesh->counts[ENG_FACES] / ENG_BLOCK + (mesh->counts[ENG_FACES] % ENG_BLOCK != 0);
}

// The pass that recorded these pages also places the mesh, right after.
static void eng_update_dynamic(eng_dynamic *mesh)
{
    const uint32_t pages = eng_pages(mesh->counts[ENG_POINTS]);
    ++mesh->version;
    if ((!mesh->counts[ENG_NORMALS] || mesh->counts[ENG_MOVES]) && !mesh->linked) eng_link_faces(mesh);
    recs_parallel_range(eng_encode_pages, 0, pages, 4, mesh);
    eng_page_box around = eng_no_box;
    for (uint32_t page = 0; page < pages; ++page) {
        uint64_t *stale = &mesh->stale[page * (ENG_PAGE / 64)];
        if (mesh->all || (stale[0] | stale[1] | stale[2] | stale[3])) gpu_touch(&mesh->vertex_rows, page);
        memset(stale, 0, ENG_PAGE / 8);
        around = eng_join(around, mesh->boxes[page]);
    }
    const eng_bounds sphere = eng_box_sphere(around);
    mesh->center = (eng_vec){sphere.x, sphere.y, sphere.z};
    mesh->radius = sphere.radius;
    mesh->all = false;
    const uint32_t blocks = eng_blocks(mesh);
    if (blocks < 2) return;
    if (!mesh->grouped) {
        mesh->blocks = eng_reserve(mesh->blocks, &mesh->block_capacity, blocks, sizeof(*mesh->blocks));
        recs_parallel_range(eng_group_faces, 0, blocks, 32, mesh);
        mesh->grouped = true;
    }
    recs_parallel_range(eng_bound_blocks, 0, blocks, 256, mesh);
}

/* Bones and sliders. */

static void eng_pose_matrix(eng_pose pose, float *out)
{
    float r[16];
    eng_rotation_matrix(pose.rotation, r);
    const float s[3] = {pose.scale.x, pose.scale.y, pose.scale.z}, p[3] = {pose.position.x, pose.position.y, pose.position.z};
    for (unsigned row = 0; row < 3; ++row) {
        for (unsigned column = 0; column < 3; ++column) out[row*4 + column] = r[column*4 + row] * s[column];
        out[row*4 + 3] = p[row];
    }
}

static bool eng_invert_matrix(const float *m, float *out)
{
    double c[9];
    for (unsigned i = 0; i < 3; ++i)
        for (unsigned j = 0; j < 3; ++j) {
            const unsigned a = (j + 1) % 3, b = (j + 2) % 3, d = (i + 1) % 3, e = (i + 2) % 3;
            c[i*3 + j] = (double)m[a*4 + d] * m[b*4 + e] - (double)m[a*4 + e] * m[b*4 + d];
        }
    const double det = m[0] * c[0] + m[1] * c[3] + m[2] * c[6];
    if (!isnormal(det)) return false;
    for (unsigned i = 0; i < 3; ++i) {
        for (unsigned j = 0; j < 3; ++j) out[i*4 + j] = (float)(c[i*3 + j] / det);
        out[i*4 + 3] = (float)(-(c[i*3] * m[3] + c[i*3 + 1] * m[7] + c[i*3 + 2] * m[11]) / det);
    }
    return true;
}

static void eng_multiply_matrix(const float *a, const float *b, float *out)
{
    for (unsigned row = 0; row < 3; ++row)
        for (unsigned column = 0; column < 4; ++column)
            out[row*4 + column] = a[row*4] * b[column] + a[row*4 + 1] * b[4 + column] + a[row*4 + 2] * b[8 + column]
                + (column == 3 ? a[row*4 + 3] : 0);
}

static eng_vec eng_apply_matrix(const float *m, eng_vec p)
{
    return (eng_vec){m[0]*p.x + m[1]*p.y + m[2]*p.z + m[3], m[4]*p.x + m[5]*p.y + m[6]*p.z + m[7],
                     m[8]*p.x + m[9]*p.y + m[10]*p.z + m[11]};
}

static bool eng_skinned(const eng_dynamic *mesh) { return mesh->counts[ENG_BONES] && mesh->counts[ENG_JOINTS]; }

static int eng_move_by_slider(const void *a, const void *b)
{
    const eng_slider_move *x = a, *y = b;
    return x->slider != y->slider ? (x->slider > y->slider) - (x->slider < y->slider) : (x->point > y->point) - (x->point < y->point);
}

static uint32_t eng_used_bones(const eng_placed *placed) { return eng_skinned(&eng_dynamics[placed->shape]) ? placed->bones : 0; }

// What the bones and sliders of the shape need before any entity bends it.
static void eng_prepare_bend(eng_dynamic *mesh)
{
    if (mesh->prepared == mesh->version) return;
    mesh->prepared = mesh->version;
    if (eng_skinned(mesh)) {
        const uint32_t bones = mesh->counts[ENG_BONES], points = mesh->counts[ENG_POINTS];
        const eng_bone *bone = (const void *)mesh->tables[ENG_BONES];
        const eng_vec *point = (const void *)mesh->tables[ENG_POINTS];
        const uint16_t *joints = (const void *)mesh->tables[ENG_JOINTS];
        const float *weights = (const void *)mesh->tables[ENG_WEIGHTS];
        mesh->unrest = eng_reserve(mesh->unrest, &mesh->unrest_capacity, bones, sizeof(*mesh->unrest));
        mesh->spheres = eng_reserve(mesh->spheres, &mesh->sphere_capacity, (size_t)bones + 1, sizeof(*mesh->spheres));
        eng_pose *rest = eng_reserve(NULL, &(size_t){0}, bones, sizeof(*rest));
        eng_page_box *boxes = eng_reserve(NULL, &(size_t){0}, (size_t)bones + 1, sizeof(*boxes));
        for (uint32_t i = 0; i < bones; ++i) {
            rest[i] = bone[i].parent == UINT32_MAX ? bone[i].rest : eng_compose(rest[bone[i].parent], bone[i].rest);
            float matrix[12];
            eng_pose_matrix(rest[i], matrix);
            if (!eng_invert_matrix(matrix, mesh->unrest[i])) eng_error("a MeshData bone has no size at rest");
        }
        for (uint32_t i = 0; i <= bones; ++i) boxes[i] = eng_no_box;
        for (uint32_t i = 0; i < points; ++i) {
            bool follows = false;
            for (unsigned k = 0; k < 4; ++k) {
                if (!(weights[i*4 + k] > 0)) continue;
                boxes[joints[i*4 + k]] = eng_join(boxes[joints[i*4 + k]], (eng_page_box){point[i], point[i]});
                follows = true;
            }
            if (!follows) boxes[bones] = eng_join(boxes[bones], (eng_page_box){point[i], point[i]});
        }
        // No points at all: a radius below zero.
        for (uint32_t i = 0; i <= bones; ++i) {
            mesh->spheres[i] = eng_box_sphere(boxes[i]);
            if (boxes[i].low.x > boxes[i].high.x) mesh->spheres[i].radius = -1;
        }
        free(rest);
        free(boxes);
    }
    if (mesh->counts[ENG_MOVES]) {
        const eng_slider_move *move = (const void *)mesh->tables[ENG_MOVES];
        mesh->slider_count = 0;
        for (uint32_t i = 0; i < mesh->counts[ENG_MOVES]; ++i)
            if (move[i].slider >= mesh->slider_count) mesh->slider_count = move[i].slider + 1;
        mesh->reaches = eng_reserve(mesh->reaches, &mesh->reach_capacity, mesh->slider_count, sizeof(*mesh->reaches));
        memset(mesh->reaches, 0, mesh->slider_count * sizeof(*mesh->reaches));
        // A slider can name a point twice: its moves add up.
        eng_slider_move *sorted = eng_reserve(NULL, &(size_t){0}, mesh->counts[ENG_MOVES], sizeof(*sorted));
        memcpy(sorted, move, mesh->counts[ENG_MOVES] * sizeof(*sorted));
        qsort(sorted, mesh->counts[ENG_MOVES], sizeof(*sorted), eng_move_by_slider);
        float sum = 0;
        for (uint32_t i = 0; i < mesh->counts[ENG_MOVES]; ++i) {
            const eng_vec v = sorted[i].move;
            if (i && eng_move_by_slider(&sorted[i], &sorted[i - 1])) sum = 0;
            sum += sqrtf(v.x*v.x + v.y*v.y + v.z*v.z);
            float *reach = &mesh->reaches[sorted[i].slider];
            *reach = fmaxf(*reach, sum);
        }
        free(sorted);
    }
}

typedef struct { uint32_t point; eng_point_move move; } eng_spread_move;

static eng_vec eng_unit_normal(eng_vec n) { return eng_normalize(&n) ? n : (eng_vec){0, 1, 0}; }

// Sort the moves by point, with the change of the normal each slider causes
// at one. The sum of these changes is exact for one slider at a time.
static void eng_upload_moves(eng_dynamic *mesh)
{
    const uint32_t points = mesh->counts[ENG_POINTS], count = mesh->counts[ENG_MOVES];
    const eng_vec *rest = (const void *)mesh->tables[ENG_POINTS];
    const uint32_t *faces = (const void *)mesh->tables[ENG_FACES];
    eng_slider_move *moves = eng_reserve(NULL, &(size_t){0}, count, sizeof(*moves));
    memcpy(moves, mesh->tables[ENG_MOVES], count * sizeof(*moves));
    qsort(moves, count, sizeof(*moves), eng_move_by_slider);
    eng_vec *moved = eng_reserve(NULL, &(size_t){0}, points, sizeof(*moved));
    uint32_t *seen = eng_reserve(NULL, &(size_t){0}, points, sizeof(*seen)); // one plus the row of this slider
    memcpy(moved, rest, points * sizeof(*moved));
    memset(seen, 0, points * sizeof(*seen));
    eng_spread_move *spread = NULL;
    size_t spread_count = 0, spread_capacity = 0;
    const bool given = mesh->counts[ENG_NORMALS];
    for (uint32_t first = 0; first < count;) {
        uint32_t last = first;
        const size_t start = spread_count;
        const uint32_t slider = moves[first].slider;
        for (; last < count && moves[last].slider == slider; ++last) {
            const uint32_t point = moves[last].point;
            const eng_vec v = moves[last].move;
            if (!seen[point]) {
                spread = eng_reserve(spread, &spread_capacity, spread_count + 1, sizeof(*spread));
                spread[spread_count++] = (eng_spread_move){point, {slider, {0, 0, 0}, {0, 0, 0}}};
                seen[point] = (uint32_t)spread_count;
            }
            eng_vec *sum = &spread[seen[point] - 1].move.move;
            *sum = (eng_vec){sum->x + v.x, sum->y + v.y, sum->z + v.z};
            moved[point] = (eng_vec){moved[point].x + v.x, moved[point].y + v.y, moved[point].z + v.z};
        }
        const size_t direct = spread_count;
        for (size_t i = start; i < direct && !given; ++i) {
            const uint32_t point = spread[i].point;
            for (uint32_t j = mesh->starts[point]; j < mesh->starts[point + 1]; ++j)
                for (unsigned k = 0; k < 3; ++k) {
                    const uint32_t near = faces[(size_t)mesh->links[j] * 3 + k];
                    if (seen[near]) continue;
                    spread = eng_reserve(spread, &spread_capacity, spread_count + 1, sizeof(*spread));
                    spread[spread_count++] = (eng_spread_move){near, {slider, {0, 0, 0}, {0, 0, 0}}};
                    seen[near] = (uint32_t)spread_count;
                }
        }
        for (size_t i = start; i < spread_count; ++i) {
            const uint32_t point = spread[i].point;
            if (!given)
                spread[i].move.turn = eng_sub3(eng_unit_normal(eng_point_normal(mesh, moved, point)),
                                               eng_unit_normal(eng_point_normal(mesh, rest, point)));
        }
        for (size_t i = start; i < spread_count; ++i) {
            seen[spread[i].point] = 0;
            moved[spread[i].point] = rest[spread[i].point];
        }
        first = last;
    }
    uint32_t *starts = eng_reserve(NULL, &(size_t){0}, (size_t)points + 2, sizeof(*starts));
    memset(starts, 0, ((size_t)points + 2) * sizeof(*starts));
    for (size_t i = 0; i < spread_count; ++i) ++starts[spread[i].point + 2];
    for (uint32_t i = 2; i < points + 2; ++i) starts[i] += starts[i - 1];
    eng_point_move *out = eng_reserve(NULL, &(size_t){0}, spread_count + 1, sizeof(*out));
    for (size_t i = 0; i < spread_count; ++i) out[starts[spread[i].point + 1]++] = spread[i].move;
    memcpy(gpu_rewrite(&mesh->move_starts_gpu, ((size_t)points + 1) * sizeof(*starts)), starts, ((size_t)points + 1) * sizeof(*starts));
    memcpy(gpu_rewrite(&mesh->moves_gpu, (spread_count + 1) * sizeof(*out)), out, spread_count * sizeof(*out));
    free(moves); free(moved); free(seen); free(spread); free(starts); free(out);
}

static void eng_upload_skin(eng_dynamic *mesh)
{
    const uint32_t points = mesh->counts[ENG_POINTS];
    const uint16_t *joints = (const void *)mesh->tables[ENG_JOINTS];
    const float *weights = (const void *)mesh->tables[ENG_WEIGHTS];
    uint16_t (*out)[8] = gpu_rewrite(&mesh->skin_gpu, points * sizeof(*out));
    for (uint32_t i = 0; i < points; ++i) {
        uint16_t row[8] = {0};
        const float *w = weights + (size_t)i * 4;
        const float sum = w[0] + w[1] + w[2] + w[3];
        for (unsigned k = 0; k < 4 && sum > 0; ++k) {
            row[4 + k] = (uint16_t)lrintf(w[k] / sum * 65535);
            row[k] = row[4 + k] ? joints[i*4 + k] : 0;
        }
        memcpy(out[i], row, sizeof(row));
    }
}

// The matrices of one entity, and a sphere around what they draw.
static void eng_bend_placed(uint32_t first, uint32_t last, void *context)
{
    (void)context;
    for (uint32_t row = first; row < last; ++row) {
        eng_placed *placed = &eng_placed_rows[row];
        if (!placed->rebend || !placed->bent) continue;
        const eng_dynamic *mesh = &eng_dynamics[placed->shape];
        const float *sliders = placed->given + (size_t)placed->bones * 10;
        float reach = 0;
        for (uint32_t i = 0; mesh->counts[ENG_MOVES] && i < placed->sliders && i < mesh->slider_count; ++i)
            reach += fabsf(sliders[i]) * mesh->reaches[i];
        if (!eng_used_bones(placed)) {
            placed->center = mesh->center;
            placed->radius = mesh->radius + reach;
            continue;
        }
        const eng_bone *bone = (const void *)mesh->tables[ENG_BONES];
        const eng_pose *local = (const void *)placed->given;
        eng_pose now[256], *poses = placed->bones <= 256 ? now : malloc(placed->bones * sizeof(*poses));
        if (!poses) eng_error("engine allocation failed");
        eng_page_box around = eng_no_box;
        for (uint32_t i = 0; i <= placed->bones; ++i) {
            const bool still = i == placed->bones;
            eng_bounds sphere = mesh->spheres[i];
            eng_vec c = {sphere.x, sphere.y, sphere.z};
            float radius = sphere.radius + reach;
            if (!still) {
                poses[i] = bone[i].parent == UINT32_MAX ? local[i] : eng_compose(poses[bone[i].parent], local[i]);
                float matrix[12], *out = placed->matrices + (size_t)i * 12;
                eng_pose_matrix(poses[i], matrix);
                eng_multiply_matrix(matrix, mesh->unrest[i], out);
                c = eng_apply_matrix(out, c);
                // The norm of the matrix bounds how far it stretches.
                float sum = 0;
                for (unsigned k = 0; k < 12; ++k) sum += k % 4 == 3 ? 0 : out[k] * out[k];
                float widest = 0;
                for (unsigned k = 0; k < 3; ++k) {
                    float along = 0;
                    for (unsigned j = 0; j < 3; ++j)
                        along += fabsf(out[k]*out[j] + out[4 + k]*out[4 + j] + out[8 + k]*out[8 + j]);
                    widest = fmaxf(widest, along);
                }
                radius *= sqrtf(fminf(sum, widest));
            }
            if (sphere.radius < 0) continue;
            around = eng_join(around, (eng_page_box){{c.x - radius, c.y - radius, c.z - radius},
                                                     {c.x + radius, c.y + radius, c.z + radius}});
        }
        if (poses != now) free(poses);
        const eng_bounds sphere = eng_box_sphere(around);
        placed->center = (eng_vec){sphere.x, sphere.y, sphere.z};
        placed->radius = sphere.radius;
    }
}

static void eng_replay_shapes(const eng_stream *stream)
{
    if (!stream->count) return;
    // The records of one mesh follow each other.
    uint64_t id = 0;
    bool open = false;
    for (const char *at = stream->data, *end = at + stream->count; at < end;) {
        const eng_pages_op *op = (const void *)at;
        if (open && op->id != id) eng_update_dynamic(eng_find_dynamic(id));
        id = op->id;
        open = true;
        eng_replay_pages(op);
        at += eng_align(sizeof(*op) + op->count * (size_t)eng_table_stride[op->table]);
    }
    eng_update_dynamic(eng_find_dynamic(id));
    ++eng_dynamic_version;
}


static eng_placed *eng_find_placed(uint64_t id)
{
    const size_t row = eng_find_slot(&eng_placed_slots, id);
    return row < eng_placed_count && eng_placed_rows[row].id == id ? &eng_placed_rows[row] : NULL;
}

static void eng_place_dynamic(uint64_t id, uint64_t shape, eng_pose pose, eng_color color, uint64_t layers, eng_bloom bloom,
                              bool casts)
{
    const eng_vec s = pose.scale;
    if (!eng_finite_vec(pose.position) || !eng_finite_vec(s))
        eng_error("Mesh position and scale must be finite");
    eng_placed *placed = eng_find_placed(id);
    if (!placed) {
        eng_placed_rows = eng_reserve(eng_placed_rows, &eng_placed_capacity, eng_placed_count + 1, sizeof(*eng_placed_rows));
        eng_dynamic_items = eng_reserve(eng_dynamic_items, &eng_dynamic_item_capacity, eng_placed_count + 1,
                                        sizeof(*eng_dynamic_items));
        eng_set_slot(&eng_placed_slots, id, eng_placed_count);
        placed = &eng_placed_rows[eng_placed_count];
        *placed = (eng_placed){.id = id};
        eng_dynamic_items[eng_placed_count++] = (eng_item){0};
    }
    // A mesh without points sends no pages: only this record keeps its shape.
    if (id == shape) eng_open_dynamic(id)->seen = true;
    const size_t row = (size_t)(placed - eng_placed_rows);
    const bool shown = s.x && s.y && s.z && !eng_hidden(id);
    eng_item item = eng_pose_item(pose);
    eng_item_color(&item, color);
    eng_item_material(&item, eng_material_of(id));
#if ENG_BLOOM_LAYOUT
    eng_item_bloom(&item, bloom);
#else
    (void)bloom;
#endif
    if (memcmp(&item, &eng_dynamic_items[row], sizeof(item))) {
        eng_dynamic_items[row] = item;
        gpu_touch(&eng_dynamic_rows, row);
        ++eng_dynamic_version;
    }
    eng_dynamic_version += placed->layers != layers || placed->casts != casts || placed->shown != shown
        || placed->shape_id != shape;
    placed->seen = true;
    placed->rebend |= placed->shape_id != shape;
    placed->shape_id = shape;
    placed->layers = layers;
    placed->casts = casts;
    placed->shown = shown;
    placed->mirrored = s.x * s.y * s.z < 0;
    placed->pose = pose;
    placed->bent = false; // until its own record
    placed->outline = 0;
}

// Follows the record that places the entity.
static void eng_bend_dynamic(const eng_bend_op *op)
{
    eng_placed *placed = eng_find_placed(op->id);
    const size_t words = (size_t)op->bones * 10 + op->sliders;
    if (placed->bones != op->bones || placed->sliders != op->sliders || memcmp(placed->given, op + 1, words * 4)) {
        placed->given = eng_reserve(placed->given, &placed->given_capacity, words, sizeof(float));
        memcpy(placed->given, op + 1, words * 4);
        placed->bones = op->bones;
        placed->sliders = op->sliders;
        placed->rebend = true;
    }
    placed->bent = true;
}

static void eng_outline_dynamic(const eng_outline_op *op)
{
    eng_placed *placed = eng_find_placed(op->id);
    placed->outline = op->width;
    placed->outline_pixels = op->pixels;
    // Never zero: the shader tells dynamic meshes by it.
    placed->outline_color = op->color.r | (uint32_t)op->color.g << 8 | (uint32_t)op->color.b << 16 | 0xff000000u;
}

static void eng_bound_placed(uint32_t first, uint32_t last, void *context)
{
    (void)context;
    for (uint32_t i = first; i < last; ++i) {
        eng_placed *placed = &eng_placed_rows[i];
        if (placed->shape == UINT32_MAX) continue;
        const eng_dynamic *mesh = &eng_dynamics[placed->shape];
        placed->bounds = eng_shape_bounds(placed->pose, &(eng_shape){
            .center = placed->bent ? placed->center : mesh->center, .radius = placed->bent ? placed->radius : mesh->radius});
    }
}

static void eng_unload_placed(eng_placed *placed)
{
    gpu_retire(&placed->vertices);
    placed->rebend = true;
}

static void eng_unload_dynamic(eng_dynamic *mesh)
{
    gpu_release_mirror(&mesh->vertex_rows);
    gpu_release_mirror(&mesh->face_rows);
    mesh->vertices_gpu = mesh->faces_gpu = (gpu_slice){0};
    gpu_retire(&mesh->skin_gpu);
    gpu_retire(&mesh->move_starts_gpu);
    gpu_retire(&mesh->moves_gpu);
    gpu_retire(&mesh->uvs_gpu);
    mesh->skin_stale = mesh->moves_stale = mesh->uvs_stale = true;
    eng_drop_levels(mesh);
}

static void eng_free_dynamic(eng_dynamic *mesh)
{
    for (unsigned i = 0; i < ENG_MESH_TABLES; ++i) free(mesh->tables[i]);
    free(mesh->starts);
    free(mesh->links);
    free(mesh->vertices);
    free(mesh->stale);
    free(mesh->boxes);
    free(mesh->blocks);
    free(mesh->unrest);
    free(mesh->spheres);
    free(mesh->reaches);
}

static void eng_free_placed(eng_placed *placed)
{
    free(placed->given);
    free(placed->matrices);
}

// After a pass over every mesh: forget those it did not meet, then join each
// entity with its shape.
static void eng_finish_dynamics(void)
{
    for (size_t i = 0; i < eng_placed_count;) {
        eng_placed *placed = &eng_placed_rows[i];
        if (placed->seen) {
            placed->seen = false;
            ++i;
            continue;
        }
        eng_unload_placed(placed);
        eng_free_placed(placed);
        if (eng_find_slot(&eng_placed_slots, placed->id) == i) eng_placed_slots.slots[(uint32_t)placed->id] = 0;
        if (i != --eng_placed_count) {
            *placed = eng_placed_rows[eng_placed_count];
            eng_dynamic_items[i] = eng_dynamic_items[eng_placed_count];
            if (eng_find_slot(&eng_placed_slots, placed->id) == eng_placed_count)
                eng_set_slot(&eng_placed_slots, placed->id, i);
            gpu_touch(&eng_dynamic_rows, i);
        }
        ++eng_dynamic_version;
    }
    for (size_t i = 0; i < eng_dynamic_count;) {
        eng_dynamic *mesh = &eng_dynamics[i];
        if (mesh->seen) {
            mesh->seen = false;
            ++i;
            continue;
        }
        eng_cancel_levels(mesh->id);
        eng_unload_dynamic(mesh);
        eng_free_dynamic(mesh);
        if (eng_find_slot(&eng_dynamic_slots, mesh->id) == i) eng_dynamic_slots.slots[(uint32_t)mesh->id] = 0;
        if (i != --eng_dynamic_count) {
            *mesh = eng_dynamics[eng_dynamic_count];
            if (eng_find_slot(&eng_dynamic_slots, mesh->id) == eng_dynamic_count)
                eng_set_slot(&eng_dynamic_slots, mesh->id, i);
        }
        ++eng_dynamic_version;
    }
    // Count into the entry after next, so that filling leaves the firsts.
    eng_shape_firsts = eng_reserve(eng_shape_firsts, &eng_first_capacity, eng_dynamic_count + 2, sizeof(*eng_shape_firsts));
    eng_placed_order = eng_reserve(eng_placed_order, &eng_order_capacity, eng_placed_count, sizeof(*eng_placed_order));
    memset(eng_shape_firsts, 0, (eng_dynamic_count + 2) * sizeof(*eng_shape_firsts));
    bool bends = false;
    for (size_t i = 0; i < eng_placed_count; ++i) {
        eng_placed *placed = &eng_placed_rows[i];
        const eng_dynamic *found = eng_find_dynamic(placed->shape_id);
        placed->shape = found ? (uint32_t)(found - eng_dynamics) : UINT32_MAX;
        if (!found) continue;
        const bool was_bent = placed->was_bent;
        placed->was_bent = false;
        ++eng_shape_firsts[placed->shape + 2];
        if (!placed->bent) {
            eng_dynamic_version += was_bent;
            continue;
        }
        eng_dynamic *mesh = &eng_dynamics[placed->shape];
        if (placed->bones && placed->bones != mesh->counts[ENG_BONES])
            eng_error("MeshPose needs one transform per bone, or none");
        placed->bent = (placed->bones && eng_skinned(mesh)) || (placed->sliders && mesh->counts[ENG_MOVES]);
        placed->was_bent = placed->bent;
        eng_dynamic_version += was_bent != placed->bent;
        if (!placed->bent) continue;
        placed->rebend |= placed->version != mesh->version;
        if (!placed->rebend) continue;
        eng_prepare_bend(mesh);
        bends = true;
        placed->version = mesh->version;
        placed->matrices = eng_reserve(placed->matrices, &placed->matrix_capacity, (size_t)placed->bones * 12, sizeof(float));
        ++eng_dynamic_version;
    }
    for (size_t i = 2; i < eng_dynamic_count + 2; ++i) eng_shape_firsts[i] += eng_shape_firsts[i - 1];
    for (uint32_t i = 0; i < eng_placed_count; ++i)
        if (eng_placed_rows[i].shape != UINT32_MAX)
            eng_placed_order[eng_shape_firsts[eng_placed_rows[i].shape + 1]++] = i;
    if (bends) recs_parallel_range(eng_bend_placed, 0, (uint32_t)eng_placed_count, 4, NULL);
    recs_parallel_range(eng_bound_placed, 0, (uint32_t)eng_placed_count, 1024, NULL);
}

// The row of a mesh whose style changes on its own.
static eng_item *eng_style_dynamic(uint64_t id)
{
    if (!eng_scene.dynamic) return NULL;
    eng_placed *placed = eng_find_placed(id);
    if (!placed) return NULL;
    gpu_touch(&eng_dynamic_rows, (size_t)(placed - eng_placed_rows));
    eng_restyled = true;
    return &eng_dynamic_items[placed - eng_placed_rows];
}

// Once per packet, drawn or not. Take the levels a thread finished, then give it the meshes at rest. Programs
// that write an image wait for it, so that each frame is always the same.
static void eng_refresh_levels(void)
{
    if (eng_virtual || !gpu.device || gpu.lost) return;
    if (eng_simplify_job.running && ++eng_simplify_job.age >= ENG_REST_FRAMES
            && (eng_screenshot || atomic_load(&eng_simplify_job.over))) {
        pthread_join(eng_simplify_job.thread, NULL);
        for (size_t i = 0; i < eng_simplify_job.count; ++i) {
            eng_simplify_item *item = &eng_simplify_job.items[i];
            eng_dynamic *mesh = atomic_load(&item->cancelled) ? NULL : eng_find_dynamic(item->id);
            for (uint32_t k = 0; mesh && k < item->level_count; ++k) {
                const eng_level_faces *level = &item->levels[k];
                memcpy(gpu_rewrite(&mesh->levels[k].faces, (size_t)level->faces * 12), level->corners, (size_t)level->faces * 12);
                mesh->levels[k].count = level->faces;
                mesh->levels[k].error = level->error;
                mesh->level_count = k + 1;
            }
            for (uint32_t k = 0; k < item->level_count; ++k) free(item->levels[k].corners);
        }
        free(eng_simplify_job.items);
        eng_simplify_job.items = NULL;
        eng_simplify_job.count = 0;
        eng_simplify_job.running = false;
    }
    eng_simplify_item *items = NULL;
    size_t count = 0, capacity = 0;
    for (size_t i = 0; i < eng_dynamic_count; ++i) {
        eng_dynamic *mesh = &eng_dynamics[i];
        if (mesh->leveled || mesh->counts[ENG_FACES] < ENG_LEVEL_FACES) continue;
        if (mesh->still < ENG_REST_FRAMES) { ++mesh->still; continue; }
        if (eng_simplify_job.running) continue;
        items = eng_reserve(items, &capacity, count + 1, sizeof(*items));
        memset(&items[count], 0, sizeof(*items));
        items[count].id = mesh->id;
        items[count].points = (const void *)mesh->tables[ENG_POINTS];
        items[count].normals = mesh->counts[ENG_NORMALS] ? (const void *)mesh->tables[ENG_NORMALS] : NULL;
        items[count].colors = mesh->counts[ENG_COLORS] ? (const void *)mesh->tables[ENG_COLORS] : NULL;
        items[count].faces = (const void *)mesh->tables[ENG_FACES];
        items[count].point_count = mesh->counts[ENG_POINTS];
        items[count++].face_count = mesh->counts[ENG_FACES];
        mesh->leveled = true;
    }
    if (count) eng_start_levels(items, count);
}

typedef struct { uint32_t count, row, bones, sliders, slider_count; } eng_deform_constants;

static void eng_dispatch_bends(void)
{
    size_t words = 0;
    for (size_t i = 0; i < eng_placed_count; ++i) {
        const eng_placed *placed = &eng_placed_rows[i];
        if (placed->bent && placed->rebend && placed->shown && eng_dynamics[placed->shape].counts[ENG_FACES])
            words += (size_t)eng_used_bones(placed) * 12 + placed->sliders;
    }
    if (!words) return;
    float *out = gpu_rewrite(&eng_bends_gpu, words * sizeof(float));
    size_t at = 0;
    // The frame before this one can still read the vertices.
    gpu_hazard(VK_PIPELINE_STAGE_2_VERTEX_ATTRIBUTE_INPUT_BIT | VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT,
               VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT, VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT, VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT);
    for (size_t i = 0; i < eng_placed_count; ++i) {
        eng_placed *placed = &eng_placed_rows[i];
        if (!placed->bent || !placed->rebend || !placed->shown) continue;
        eng_dynamic *mesh = &eng_dynamics[placed->shape];
        if (!mesh->counts[ENG_FACES]) continue;
        const uint32_t points = mesh->counts[ENG_POINTS];
        if (mesh->skin_stale && eng_skinned(mesh)) {
            eng_upload_skin(mesh);
            mesh->skin_stale = false;
        }
        if (mesh->moves_stale && mesh->counts[ENG_MOVES]) {
            eng_upload_moves(mesh);
            mesh->moves_stale = false;
        }
        if (placed->vertices.size < points * sizeof(eng_dynamic_vertex)) {
            gpu_retire(&placed->vertices);
            placed->vertices = gpu_new_slice(points * sizeof(eng_dynamic_vertex), GPU_LOCAL);
        }
        eng_deform_constants constants = {points, 0, UINT32_MAX, UINT32_MAX, placed->sliders};
        const uint32_t bones = eng_used_bones(placed);
        if (bones) {
            constants.bones = (uint32_t)at;
            memcpy(out + at, placed->matrices, (size_t)bones * 48);
            at += (size_t)bones * 12;
        }
        if (placed->sliders) {
            if (mesh->counts[ENG_MOVES]) constants.sliders = (uint32_t)at;
            memcpy(out + at, placed->given + (size_t)placed->bones * 10, placed->sliders * sizeof(float));
            at += placed->sliders;
        }
        const gpu_slice none = mesh->vertices_gpu;
        const gpu_slice slices[] = {mesh->vertices_gpu, bones ? mesh->skin_gpu : none,
            constants.sliders != UINT32_MAX ? mesh->move_starts_gpu : none, constants.sliders != UINT32_MAX ? mesh->moves_gpu : none,
            eng_bends_gpu, placed->vertices};
        // Vulkan guarantees 65,535 workgroups on an axis.
        for (uint32_t groups = (points + 63) / 64; constants.row < groups; constants.row += 65535) {
            const uint32_t left = groups - constants.row;
            gpu_dispatch(eng_deform_pipeline, slices, 6, NULL, &constants, sizeof(constants), left < 65535 ? left : 65535, 1);
        }
        placed->rebend = false;
    }
    gpu_hazard(VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT, VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT,
               VK_PIPELINE_STAGE_2_VERTEX_ATTRIBUTE_INPUT_BIT, VK_ACCESS_2_VERTEX_ATTRIBUTE_READ_BIT);
}

static void eng_begin_dynamics(void)
{
    if (!eng_placed_count) return;
    eng_dynamic_items_gpu = gpu_sync(&eng_dynamic_rows, eng_dynamic_items, eng_placed_count, sizeof(eng_item));
    for (size_t i = 0; i < eng_dynamic_count; ++i) {
        eng_dynamic *mesh = &eng_dynamics[i];
        if (!mesh->counts[ENG_FACES]) continue;
        mesh->vertices_gpu = gpu_sync(&mesh->vertex_rows, mesh->vertices, eng_pages(mesh->counts[ENG_POINTS]),
                                      ENG_PAGE * sizeof(eng_dynamic_vertex));
        mesh->faces_gpu = gpu_sync(&mesh->face_rows, mesh->tables[ENG_FACES], eng_pages(mesh->counts[ENG_FACES]),
                                   ENG_PAGE * 12);
        // Only the surfaces of the program read them.
        const size_t uvs = mesh->counts[ENG_UVS] * (size_t)eng_table_stride[ENG_UVS];
        if (mesh->uvs_stale && uvs && eng_scene.surface_count)
            memcpy(gpu_rewrite(&mesh->uvs_gpu, uvs), mesh->tables[ENG_UVS], uvs);
        mesh->uvs_stale = false;
    }
    eng_dispatch_bends();
}

// What a pass draws of each entity: a level, or the visible blocks.
enum { ENG_LEVEL_HIDDEN = 255, ENG_LEVEL_BLOCKS = 254 };

typedef struct {
    const eng_frustum *frustum;
    float focal;
    uint64_t layers;
    bool shadow;
    uint8_t *levels;
} eng_dynamic_cull;

static bool eng_holds(const eng_frustum *f, eng_bounds b)
{
    const float *m = f->matrix;
    const float x = b.x - f->origin.x, y = b.y - f->origin.y, z = b.z - f->origin.z;
    const float right = fabsf(m[0]*x + m[1]*y + m[2]*z), up = fabsf(m[4]*x + m[5]*y + m[6]*z);
    const float depth = -(m[8]*x + m[9]*y + m[10]*z);
    if (depth - b.radius < f->near || depth + b.radius > f->far) return false;
    if (f->half_width > 0) return right + b.radius < f->half_width && up + b.radius < f->half_width;
    return right * f->side_x - depth * f->limit_x < -b.radius && up * f->side_y - depth * f->limit_y < -b.radius;
}

static void eng_cull_placed(uint32_t first, uint32_t last, void *context)
{
    const eng_dynamic_cull *cull = context;
    for (uint32_t i = first; i < last; ++i) {
        const eng_placed *placed = &eng_placed_rows[i];
        cull->levels[i] = ENG_LEVEL_HIDDEN;
        if (!placed->shown || placed->shape == UINT32_MAX || !(placed->layers & cull->layers) || (cull->shadow && !placed->casts))
            continue;
        const eng_dynamic *mesh = &eng_dynamics[placed->shape];
        if (!mesh->counts[ENG_FACES]) continue;
        const eng_bounds b = placed->bounds;
        const float depth = eng_visible_depth(cull->frustum, b.x, b.y, b.z, b.radius);
        if (depth < 0) continue;
        const eng_vec s = placed->pose.scale;
        const float pixels = fmaxf(fabsf(s.x), fmaxf(fabsf(s.y), fabsf(s.z))) * cull->focal / depth;
        uint32_t level = 0;
        while (level < mesh->level_count && mesh->levels[level].error * pixels <= 1) ++level;
        cull->levels[i] = !level && !placed->bent && eng_blocks(mesh) > 1 && !eng_holds(cull->frustum, b)
            ? ENG_LEVEL_BLOCKS : (uint8_t)level;
    }
}

// `side` of a draw: 4 when its points have uvs, 8 for the outline.
enum { ENG_SIDE_UVS = 4, ENG_SIDE_OUTLINE = 8 };

static void eng_draw_faces(const eng_placed *placed, uint32_t count, uint32_t instances, uint32_t first, uint32_t row)
{
    gpu_constants(&(eng_draw_constants){0, 1, row, 1, placed->layers, eng_dynamics[placed->shape].counts[ENG_UVS] ? ENG_SIDE_UVS : 0}, sizeof(eng_draw_constants));
    gpu_draw_indexed(count * 3, instances, first * 3, 0);
#ifdef ENG_STATS
    eng_stats.triangles += (uint64_t)count * instances;
    eng_stats.instances += instances;
    ++eng_stats.draws;
#endif
}

// The planes of a view in the axes of a mesh. A point is outside of one when
// the sum of its products and the last number is above zero.
static void eng_local_planes(const eng_frustum *f, eng_pose pose, float planes[6][4])
{
    const float *m = f->matrix, side = f->half_width > 0 ? 1 : f->side_x, up = f->half_width > 0 ? 1 : f->side_y;
    const float across = f->half_width > 0 ? 0 : f->limit_x, along = f->half_width > 0 ? 0 : f->limit_y;
    const float edge = f->half_width > 0 ? -f->half_width : 0;
    // Factors of the right, up and depth axes of the view, then a distance.
    const float views[6][4] = {{side, 0, -across, edge}, {-side, 0, -across, edge}, {0, up, -along, edge},
                               {0, -up, -along, edge}, {0, 0, -1, f->near}, {0, 0, 1, -f->far}};
    float local[12];
    eng_pose_matrix(pose, local);
    for (unsigned i = 0; i < 6; ++i) {
        float world[3];
        for (unsigned k = 0; k < 3; ++k) world[k] = views[i][0] * m[k] + views[i][1] * m[4 + k] - views[i][2] * m[8 + k];
        for (unsigned k = 0; k < 3; ++k)
            planes[i][k] = world[0] * local[k] + world[1] * local[4 + k] + world[2] * local[8 + k];
        planes[i][3] = views[i][3] + world[0] * (local[3] - f->origin.x) + world[1] * (local[7] - f->origin.y)
            + world[2] * (local[11] - f->origin.z);
    }
}

static bool eng_sees_block(const float planes[6][4], const eng_face_block *block)
{
    const eng_vec c = block->center, h = block->half;
    for (unsigned i = 0; i < 6; ++i) {
        const float *p = planes[i], x = fabsf(p[0]), y = fabsf(p[1]), z = fabsf(p[2]);
        // The margin covers the rounding of the sums.
        const float margin = 1e-5f * (fabsf(p[3]) + x * fabsf(c.x) + y * fabsf(c.y) + z * fabsf(c.z));
        if (p[0]*c.x + p[1]*c.y + p[2]*c.z + p[3] - (x*h.x + y*h.y + z*h.z) > margin) return false;
    }
    return true;
}

static void eng_draw_blocks(const eng_placed *placed, const eng_dynamic *mesh, const eng_frustum *frustum, uint32_t row)
{
    const uint32_t blocks = eng_blocks(mesh);
    float planes[6][4];
    eng_local_planes(frustum, placed->pose, planes);
    for (uint32_t i = 0; i < blocks;) {
        uint32_t end = i;
        while (end < blocks && eng_sees_block(planes, &mesh->blocks[end])) ++end;
        if (end > i) {
            const uint32_t first = i * ENG_BLOCK, last = end == blocks ? mesh->counts[ENG_FACES] : end * ENG_BLOCK;
            eng_draw_faces(placed, last - first, 1, first, row);
        }
        i = end + 1;
    }
}

// The outline of an entity: its shape grown along the normals, seen from
// behind. The depth test keeps what the shape itself does not cover.
static void eng_draw_outline(const eng_placed *placed, gpu_slice vertices, gpu_slice faces, uint32_t count, uint32_t row, float focal)
{
    vkCmdBindVertexBuffers(gpu.commands, 0, 1, &vertices.buffer, &vertices.offset);
    vkCmdBindIndexBuffer(gpu.commands, faces.buffer, faces.offset, VK_INDEX_TYPE_UINT32);
    vkCmdSetCullMode(gpu.commands, placed->mirrored ? VK_CULL_MODE_BACK_BIT : VK_CULL_MODE_FRONT_BIT);
    uint32_t width;
    memcpy(&width, &placed->outline, 4);
    gpu_constants(&(eng_draw_constants){0, width, row, placed->outline_color, placed->layers, ENG_SIDE_OUTLINE,
                                       placed->outline_pixels / focal},
                  sizeof(eng_draw_constants));
    gpu_draw_indexed(count * 3, 1, 0, 0);
}

// What lets light through waits for the end of the pass.
typedef struct { uint32_t row, at; uint8_t level; float depth; } eng_sheer_item;
static eng_sheer_item *eng_sheer_items;
static size_t eng_sheer_count, eng_sheer_capacity;
static gpu_slice eng_sheer_list;
static float eng_sheer_focal;

static bool eng_is_sheer(uint32_t row)
{
    const uint32_t material = eng_dynamic_items[row].color_ba >> 16;
    if (!eng_scene.surfaces_sheer || !material) return false;
    return eng_scene.surfaces[2 * eng_material_words[(size_t)material * eng_scene.material_stride] + 1] >> 31;
}

static int eng_farther(const void *a, const void *b)
{
    const eng_sheer_item *x = a, *y = b;
    return x->depth != y->depth ? (x->depth < y->depth) - (x->depth > y->depth) : (x->row > y->row) - (x->row < y->row);
}

// From back to front, the inside of each shape before its outside. The depth
// they leave keeps the outline around the shape.
static void eng_draw_sheer(unsigned pipeline)
{
    if (!eng_sheer_count) return;
    qsort(eng_sheer_items, eng_sheer_count, sizeof(*eng_sheer_items), eng_farther);
    gpu_bind(GPU_LEAVES, eng_leaves_gpu);
    gpu_bind(GPU_ROWS, eng_dynamic_items_gpu);
    gpu_bind(GPU_VISIBLE, eng_sheer_list);
    gpu_bind(GPU_DRAWS, eng_leaves_gpu);
    eng_bind_pipeline(ENG_SHEER + pipeline, false, true);
    for (size_t i = 0; i < eng_sheer_count; ++i) {
        const eng_sheer_item item = eng_sheer_items[i];
        const eng_placed *placed = &eng_placed_rows[item.row];
        const eng_dynamic *mesh = &eng_dynamics[placed->shape];
        const gpu_slice vertices = placed->bent ? placed->vertices : mesh->vertices_gpu;
        const gpu_slice faces = item.level ? mesh->levels[item.level - 1].faces : mesh->faces_gpu;
        const uint32_t count = item.level ? mesh->levels[item.level - 1].count : mesh->counts[ENG_FACES];
        gpu_bind(GPU_UVS, mesh->uvs_gpu.size ? mesh->uvs_gpu : eng_leaves_gpu);
        vkCmdBindVertexBuffers(gpu.commands, 0, 1, &vertices.buffer, &vertices.offset);
        vkCmdBindIndexBuffer(gpu.commands, faces.buffer, faces.offset, VK_INDEX_TYPE_UINT32);
        for (unsigned side = 0; side < 2; ++side) {
            vkCmdSetCullMode(gpu.commands, side != placed->mirrored ? VK_CULL_MODE_BACK_BIT : VK_CULL_MODE_FRONT_BIT);
            eng_draw_faces(placed, count, 1, 0, item.at);
        }
        if (placed->outline > 0) eng_draw_outline(placed, vertices, faces, count, item.at, eng_sheer_focal);
    }
    eng_sheer_count = 0;
}

// Draw with the pipelines of the other meshes, from the buffers of each shape.
static void eng_draw_dynamics(const eng_frustum *frustum, float focal, unsigned pipeline, uint64_t layers, bool shadow)
{
    static uint8_t *levels;
    static uint32_t *rows;
    static size_t level_capacity, row_capacity;
    if (!shadow) eng_sheer_count = 0;
    if (!eng_placed_count) return;
    levels = eng_reserve(levels, &level_capacity, eng_placed_count, 1);
    rows = eng_reserve(rows, &row_capacity, eng_placed_count, sizeof(*rows));
    recs_parallel_range(eng_cull_placed, 0, (uint32_t)eng_placed_count, 1024,
                        &(eng_dynamic_cull){frustum, focal, layers, shadow, levels});
    uint32_t used = 0;
    gpu_slice list = {0};
    uint32_t *written = gpu_rewrite(&list, eng_placed_count * sizeof(*rows));
    gpu_bind(GPU_LEAVES, eng_leaves_gpu);
    gpu_bind(GPU_ROWS, eng_dynamic_items_gpu);
    gpu_bind(GPU_VISIBLE, list);
    gpu_bind(GPU_DRAWS, eng_leaves_gpu);
    for (size_t s = 0; s < eng_dynamic_count; ++s) {
        const eng_dynamic *mesh = &eng_dynamics[s];
        const uint32_t first = eng_shape_firsts[s], last = eng_shape_firsts[s + 1];
        gpu_bind(GPU_UVS, mesh->uvs_gpu.size ? mesh->uvs_gpu : eng_leaves_gpu);
        // Entities that share a draw: level, then side of the faces.
        uint32_t starts[(ENG_SHAPE_LEVELS + 1) * 2 + 1] = {0};
        for (uint32_t i = first; i < last; ++i) {
            const uint32_t row = eng_placed_order[i];
            const eng_placed *placed = &eng_placed_rows[row];
            const uint8_t level = levels[row];
            if (level == ENG_LEVEL_HIDDEN) continue;
            if (!shadow && eng_is_sheer(row)) {
                const eng_vec c = {placed->bounds.x - frustum->origin.x, placed->bounds.y - frustum->origin.y,
                                   placed->bounds.z - frustum->origin.z};
                const float *m = frustum->matrix;
                eng_sheer_items = eng_reserve(eng_sheer_items, &eng_sheer_capacity, eng_sheer_count + 1, sizeof(*eng_sheer_items));
                eng_sheer_items[eng_sheer_count++] = (eng_sheer_item){row, used, level == ENG_LEVEL_BLOCKS ? 0 : level,
                                                                      -(m[8] * c.x + m[9] * c.y + m[10] * c.z)};
                rows[used++] = row;
                levels[row] = ENG_LEVEL_HIDDEN;
                continue;
            }
            if (level != ENG_LEVEL_BLOCKS && !placed->bent) {
                ++starts[level * 2 + placed->mirrored + 1];
                continue;
            }
            const gpu_slice vertices = placed->bent ? placed->vertices : mesh->vertices_gpu;
            const gpu_slice faces = level == ENG_LEVEL_BLOCKS || !level ? mesh->faces_gpu : mesh->levels[level - 1].faces;
            eng_bind_pipeline(pipeline, false, !placed->mirrored);
            vkCmdBindVertexBuffers(gpu.commands, 0, 1, &vertices.buffer, &vertices.offset);
            vkCmdBindIndexBuffer(gpu.commands, faces.buffer, faces.offset, VK_INDEX_TYPE_UINT32);
            if (level == ENG_LEVEL_BLOCKS) eng_draw_blocks(placed, mesh, frustum, used);
            else eng_draw_faces(placed, level ? mesh->levels[level - 1].count : mesh->counts[ENG_FACES], 1, 0, used);
            if (placed->outline > 0 && !shadow)
                eng_draw_outline(placed, vertices, faces, level == ENG_LEVEL_BLOCKS || !level ? mesh->counts[ENG_FACES]
                                 : mesh->levels[level - 1].count, used, focal);
            rows[used++] = row;
        }
        uint32_t total = 0;
        for (unsigned i = 0; i < sizeof(starts) / sizeof(*starts); ++i) {
            total += starts[i];
            starts[i] = used + total;
        }
        if (!total) continue;
        uint32_t ends[(ENG_SHAPE_LEVELS + 1) * 2];
        memcpy(ends, starts, sizeof(ends));
        for (uint32_t i = first; i < last; ++i) {
            const uint32_t row = eng_placed_order[i];
            if (levels[row] >= ENG_LEVEL_BLOCKS || eng_placed_rows[row].bent) continue;
            rows[ends[levels[row] * 2 + eng_placed_rows[row].mirrored]++] = row;
        }
        vkCmdBindVertexBuffers(gpu.commands, 0, 1, &mesh->vertices_gpu.buffer, &mesh->vertices_gpu.offset);
        for (unsigned group = 0; group < sizeof(ends) / sizeof(*ends); ++group) {
            if (ends[group] == starts[group]) continue;
            const unsigned level = group / 2;
            const gpu_slice faces = level ? mesh->levels[level - 1].faces : mesh->faces_gpu;
            eng_bind_pipeline(pipeline, false, !(group & 1));
            vkCmdBindIndexBuffer(gpu.commands, faces.buffer, faces.offset, VK_INDEX_TYPE_UINT32);
            for (uint32_t i = starts[group]; i < ends[group];) {
                const eng_placed *placed = &eng_placed_rows[rows[i]];
                uint32_t end = i + 1;
                while (end < ends[group] && eng_placed_rows[rows[end]].layers == placed->layers) ++end;
                eng_draw_faces(placed, level ? mesh->levels[level - 1].count : mesh->counts[ENG_FACES], end - i, 0, i);
                i = end;
            }
            for (uint32_t i = starts[group]; i < ends[group] && !shadow; ++i) {
                const eng_placed *placed = &eng_placed_rows[rows[i]];
                if (placed->outline > 0)
                    eng_draw_outline(placed, mesh->vertices_gpu, faces, level ? mesh->levels[level - 1].count : mesh->counts[ENG_FACES], i, focal);
            }
        }
        used += total;
    }
    // The device reads the list once the frame is complete.
    memcpy(written, rows, used * sizeof(*rows));
    if (!shadow) {
        eng_sheer_list = list;
        eng_sheer_focal = focal;
    }
    gpu_retire(&list);
}

#if ENG_BLOOM_LAYOUT
static bool eng_dynamics_glow(const eng_view *view)
{
    if (!eng_placed_count) return false;
    const eng_frustum frustum = eng_view_frustum(view);
    for (size_t i = 0; i < eng_placed_count; ++i) {
        const eng_placed *placed = &eng_placed_rows[i];
        if (eng_dynamic_items[i].bloom_bi >> 16 && placed->shown && placed->shape != UINT32_MAX
                && (placed->layers & view->rect.layers) && eng_dynamics[placed->shape].counts[ENG_FACES]
                && eng_visible_depth(&frustum, placed->bounds.x, placed->bounds.y, placed->bounds.z, placed->bounds.radius) >= 0)
            return true;
    }
    return false;
}
#endif

static void eng_release_dynamics(void)
{
    for (size_t i = 0; i < eng_dynamic_count; ++i) {
        eng_cancel_levels(eng_dynamics[i].id);
        eng_unload_dynamic(&eng_dynamics[i]);
    }
    for (size_t i = 0; i < eng_placed_count; ++i) eng_unload_placed(&eng_placed_rows[i]);
    gpu_release_mirror(&eng_dynamic_rows);
    gpu_retire(&eng_bends_gpu);
}

static void eng_free_dynamics(void)
{
    for (size_t i = 0; i < eng_dynamic_count; ++i) eng_cancel_levels(eng_dynamics[i].id);
    eng_close_levels();
    for (size_t i = 0; i < eng_dynamic_count; ++i) eng_free_dynamic(&eng_dynamics[i]);
    for (size_t i = 0; i < eng_placed_count; ++i) eng_free_placed(&eng_placed_rows[i]);
    for (size_t i = 0; i < eng_mesh_source_count; ++i) eng_free_mesh_source(&eng_mesh_sources[i]);
    free(eng_dynamics);
    free(eng_dynamic_items);
    free(eng_dynamic_slots.slots);
    free(eng_placed_rows);
    free(eng_placed_slots.slots);
    free(eng_placed_order);
    free(eng_shape_firsts);
    free(eng_mesh_sources);
    free(eng_mesh_source_slots.slots);
}
