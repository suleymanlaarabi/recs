/* Meshes whose points and faces the program writes. */

// The simulation compares each changed table of a MeshData with the copy it
// sent last, one page at a time, and records the pages that differ. The
// renderer owns a second copy, from which it encodes vertices, and refills the
// device from it. A mesh nobody writes costs one record and no comparison.
enum { ENG_POINTS, ENG_FACES, ENG_COLORS, ENG_NORMALS, ENG_MESH_TABLES };
enum { ENG_PAGE = 256 };
static const uint8_t eng_table_stride[ENG_MESH_TABLES] = {12, 12, 3, 12};

// The component of the program. Bit N of `changes` tells that table N may have
// changed, bit N + 4 tells it to `mesh_query.c`, which owns the index. Copying
// the component sets every bit.
typedef struct { const char *data; uint32_t count, capacity; } eng_mesh_table;
struct eng_mesh_data { eng_mesh_table tables[ENG_MESH_TABLES]; uint32_t changes; eng_mesh_table index; };
_Static_assert(sizeof(struct eng_mesh_data) == 88, "MeshData layout");

typedef struct {
    uint8_t op, table;
    uint32_t total; // items of the table after the change
    uint32_t first, count; // items that follow the record
    uint64_t id;
} eng_pages_op;
typedef struct {
    uint8_t op; bool casts; eng_color color;
    uint64_t id, layers;
    eng_bloom bloom;
    eng_pose pose;
} eng_dynamic_op;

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
        if (start + items <= scan->known && !memcmp(now, sent, items * stride)) continue;
        memcpy(sent, now, items * stride);
        scan->changed[page] = 1;
        if (scan->table == ENG_FACES) {
            const uint32_t *points = (const void *)now;
            uint32_t top = 0;
            for (uint32_t i = 0; i < items * 3; ++i) top = points[i] > top ? points[i] : top;
            scan->tops[page] = top;
        } else if (scan->table != ENG_COLORS) {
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

ENG_API void eng_add_dynamic(uint64_t id, eng_pose pose, eng_color color, uint64_t layers, eng_bloom bloom,
                             bool casts, eng_mesh_data *mesh)
{
    if (!(bloom.intensity >= 0 && bloom.intensity <= 16))
        eng_error("Bloom intensity must be between zero and sixteen");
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
        for (uint32_t i = 0; i < eng_pages(mesh->tables[ENG_FACES].count); ++i)
            if (source->tops[i] >= points) {
                char message[128];
                snprintf(message, sizeof(message), "a MeshData face names point %u of %u", source->tops[i], points);
                eng_error(message);
            }
        mesh->changes &= ~((1u << ENG_MESH_TABLES) - 1);
    }
    ENG_RECORD_POSED(ENG_SURFACES, eng_dynamic_op, &pose, ENG_OP_DYNAMIC, casts, color, id, layers, bloom);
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

typedef struct {
    uint64_t id, layers;
    bool seen, casts, shown, mirrored;
    bool linked; // `starts` and `links` describe the faces
    bool all; // every vertex is stale
    char *tables[ENG_MESH_TABLES]; // whole pages
    size_t capacities[ENG_MESH_TABLES];
    uint32_t counts[ENG_MESH_TABLES];
    // The faces around point P are links[starts[P] .. starts[P + 1]].
    uint32_t *starts, *links;
    size_t start_capacity, link_capacity;
    eng_dynamic_vertex *vertices;
    uint64_t *stale; // vertices to encode again
    eng_page_box *boxes;
    size_t vertex_capacity, stale_capacity, box_capacity;
    gpu_mirror vertex_rows, face_rows; // by page
    gpu_slice vertices_gpu, faces_gpu;
    eng_vec center; // of the box around the points, in the axes of the mesh
    float radius;
    eng_bounds bounds; // in the world
} eng_dynamic;

static eng_dynamic *eng_dynamics;
static size_t eng_dynamic_count, eng_dynamic_capacity;
static eng_canvas_index eng_dynamic_slots;
// One row per mesh, and the numbers of the rows.
static eng_item *eng_dynamic_items;
static size_t eng_dynamic_item_capacity;
static gpu_mirror eng_dynamic_rows;
static gpu_slice eng_dynamic_items_gpu, eng_dynamic_numbers;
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
    eng_dynamic_items = eng_reserve(eng_dynamic_items, &eng_dynamic_item_capacity, eng_dynamic_count + 1,
                                    sizeof(*eng_dynamic_items));
    eng_set_slot(&eng_dynamic_slots, id, eng_dynamic_count);
    eng_dynamics[eng_dynamic_count] = (eng_dynamic){.id = id};
    eng_dynamic_items[eng_dynamic_count] = (eng_item){0};
    return &eng_dynamics[eng_dynamic_count++];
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
    mesh->tables[table] = eng_reserve(mesh->tables[table], &mesh->capacities[table],
                                      eng_pages(total) * (size_t)ENG_PAGE, stride);
    mesh->counts[table] = total;
    char *to = mesh->tables[table] + op->first * stride;
    const char *from = (const char *)(op + 1);
    if (table == ENG_FACES) {
        mesh->linked = false;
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
static eng_vec eng_point_normal(const eng_dynamic *mesh, uint32_t point)
{
    const eng_vec *points = (const void *)mesh->tables[ENG_POINTS];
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
            eng_pack_normal(given ? normals[i] : eng_point_normal(mesh, i), vertex.normal);
            if (colored) memcpy(vertex.color, (uint8_t[]){colors[i].r, colors[i].g, colors[i].b, 255}, 4);
            mesh->vertices[i] = vertex;
        }
        mesh->boxes[page] = box;
    }
}

// The pass that recorded these pages also places the mesh, right after.
static void eng_update_dynamic(eng_dynamic *mesh)
{
    const uint32_t pages = eng_pages(mesh->counts[ENG_POINTS]);
    if (!mesh->counts[ENG_NORMALS] && !mesh->linked) eng_link_faces(mesh);
    recs_parallel_range(eng_encode_pages, 0, pages, 4, mesh);
    eng_vec low = {0, 0, 0}, high = {0, 0, 0};
    for (uint32_t page = 0; page < pages; ++page) {
        uint64_t *stale = &mesh->stale[page * (ENG_PAGE / 64)];
        if (mesh->all || (stale[0] | stale[1] | stale[2] | stale[3])) gpu_touch(&mesh->vertex_rows, page);
        memset(stale, 0, ENG_PAGE / 8);
        const eng_page_box box = mesh->boxes[page];
        low = !page ? box.low : (eng_vec){fminf(low.x, box.low.x), fminf(low.y, box.low.y), fminf(low.z, box.low.z)};
        high = !page ? box.high : (eng_vec){fmaxf(high.x, box.high.x), fmaxf(high.y, box.high.y), fmaxf(high.z, box.high.z)};
    }
    const eng_vec half = {(high.x - low.x) / 2, (high.y - low.y) / 2, (high.z - low.z) / 2};
    mesh->center = (eng_vec){low.x + half.x, low.y + half.y, low.z + half.z};
    mesh->radius = sqrtf(half.x*half.x + half.y*half.y + half.z*half.z);
    mesh->all = false;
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

static void eng_place_dynamic(uint64_t id, eng_pose pose, eng_color color, uint64_t layers, eng_bloom bloom, bool casts)
{
    const eng_vec s = pose.scale;
    if (!eng_finite_vec(pose.position) || !eng_finite_vec(s))
        eng_error("Mesh position and scale must be finite");
    eng_dynamic *mesh = eng_open_dynamic(id);
    const size_t row = (size_t)(mesh - eng_dynamics);
    const bool shown = s.x && s.y && s.z && !eng_hidden(id);
    eng_item item = eng_pose_item(pose);
    eng_item_color(&item, color);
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
    eng_dynamic_version += mesh->layers != layers || mesh->casts != casts || mesh->shown != shown;
    mesh->seen = true;
    mesh->layers = layers;
    mesh->casts = casts;
    mesh->shown = shown;
    mesh->mirrored = s.x * s.y * s.z < 0;
    mesh->bounds = eng_shape_bounds(pose, &(eng_shape){.center = mesh->center, .radius = mesh->radius});
}

static void eng_unload_dynamic(eng_dynamic *mesh)
{
    gpu_release_mirror(&mesh->vertex_rows);
    gpu_release_mirror(&mesh->face_rows);
    mesh->vertices_gpu = mesh->faces_gpu = (gpu_slice){0};
}

static void eng_free_dynamic(eng_dynamic *mesh)
{
    for (unsigned i = 0; i < ENG_MESH_TABLES; ++i) free(mesh->tables[i]);
    free(mesh->starts);
    free(mesh->links);
    free(mesh->vertices);
    free(mesh->stale);
    free(mesh->boxes);
}

static void eng_sweep_dynamics(void)
{
    for (size_t i = 0; i < eng_dynamic_count;) {
        eng_dynamic *mesh = &eng_dynamics[i];
        if (mesh->seen) {
            mesh->seen = false;
            ++i;
            continue;
        }
        eng_unload_dynamic(mesh);
        eng_free_dynamic(mesh);
        if (eng_find_slot(&eng_dynamic_slots, mesh->id) == i) eng_dynamic_slots.slots[(uint32_t)mesh->id] = 0;
        if (i != --eng_dynamic_count) {
            *mesh = eng_dynamics[eng_dynamic_count];
            eng_dynamic_items[i] = eng_dynamic_items[eng_dynamic_count];
            if (eng_find_slot(&eng_dynamic_slots, mesh->id) == eng_dynamic_count)
                eng_set_slot(&eng_dynamic_slots, mesh->id, i);
            gpu_touch(&eng_dynamic_rows, i);
        }
        ++eng_dynamic_version;
    }
}

// The row of a mesh whose style changes on its own.
static eng_item *eng_style_dynamic(uint64_t id)
{
    if (!eng_scene.dynamic) return NULL;
    eng_dynamic *mesh = eng_find_dynamic(id);
    if (!mesh) return NULL;
    gpu_touch(&eng_dynamic_rows, (size_t)(mesh - eng_dynamics));
    eng_restyled = true;
    return &eng_dynamic_items[mesh - eng_dynamics];
}

static void eng_begin_dynamics(void)
{
    if (!eng_dynamic_count) return;
    eng_dynamic_items_gpu = gpu_sync(&eng_dynamic_rows, eng_dynamic_items, eng_dynamic_count, sizeof(eng_item));
    if (eng_dynamic_numbers.size < eng_dynamic_count * sizeof(uint32_t)) {
        uint32_t *numbers = gpu_rewrite(&eng_dynamic_numbers, eng_dynamic_capacity * sizeof(uint32_t));
        for (uint32_t i = 0; i < eng_dynamic_capacity; ++i) numbers[i] = i;
    }
    for (size_t i = 0; i < eng_dynamic_count; ++i) {
        eng_dynamic *mesh = &eng_dynamics[i];
        if (!mesh->counts[ENG_FACES]) continue;
        mesh->vertices_gpu = gpu_sync(&mesh->vertex_rows, mesh->vertices, eng_pages(mesh->counts[ENG_POINTS]),
                                      ENG_PAGE * sizeof(eng_dynamic_vertex));
        mesh->faces_gpu = gpu_sync(&mesh->face_rows, mesh->tables[ENG_FACES], eng_pages(mesh->counts[ENG_FACES]),
                                   ENG_PAGE * 12);
    }
}

static inline bool eng_sees_dynamic(const eng_dynamic *mesh, const eng_frustum *frustum, uint64_t layers)
{
    return mesh->shown && (mesh->layers & layers) && mesh->counts[ENG_FACES]
        && eng_visible_depth(frustum, mesh->bounds.x, mesh->bounds.y, mesh->bounds.z, mesh->bounds.radius) >= 0;
}

#if ENG_BLOOM_LAYOUT
static bool eng_dynamics_glow(const eng_view *view)
{
    if (!eng_dynamic_count) return false;
    const eng_frustum frustum = eng_view_frustum(view);
    for (size_t i = 0; i < eng_dynamic_count; ++i)
        if (eng_dynamic_items[i].bloom_bi >> 16 && eng_sees_dynamic(&eng_dynamics[i], &frustum, view->rect.layers))
            return true;
    return false;
}
#endif

// Draw with the pipelines of the other meshes, from the buffers of each one.
static void eng_draw_dynamics(const eng_frustum *frustum, unsigned pipeline, uint64_t layers, bool shadow)
{
    bool bound = false;
    for (uint32_t i = 0; i < eng_dynamic_count; ++i) {
        const eng_dynamic *mesh = &eng_dynamics[i];
        if ((shadow && !mesh->casts) || !eng_sees_dynamic(mesh, frustum, layers)) continue;
        eng_bind_pipeline(pipeline, false, !mesh->mirrored);
        if (!bound) {
            gpu_bind(GPU_LEAVES, eng_leaves_gpu);
            gpu_bind(GPU_ROWS, eng_dynamic_items_gpu);
            gpu_bind(GPU_VISIBLE, eng_dynamic_numbers);
            gpu_bind(GPU_DRAWS, eng_leaves_gpu);
            bound = true;
        }
        vkCmdBindVertexBuffers(gpu.commands, 0, 1, &mesh->vertices_gpu.buffer, &mesh->vertices_gpu.offset);
        vkCmdBindIndexBuffer(gpu.commands, mesh->faces_gpu.buffer, mesh->faces_gpu.offset, VK_INDEX_TYPE_UINT32);
        gpu_constants(&(eng_draw_constants){0, 1, i, 1, mesh->layers}, sizeof(eng_draw_constants));
        gpu_draw_indexed(mesh->counts[ENG_FACES] * 3, 1, 0, 0);
#ifdef ENG_STATS
        eng_stats.triangles += mesh->counts[ENG_FACES];
        ++eng_stats.instances;
        ++eng_stats.draws;
#endif
    }
}

static void eng_release_dynamics(void)
{
    for (size_t i = 0; i < eng_dynamic_count; ++i) eng_unload_dynamic(&eng_dynamics[i]);
    gpu_release_mirror(&eng_dynamic_rows);
    gpu_retire(&eng_dynamic_numbers);
}

static void eng_free_dynamics(void)
{
    for (size_t i = 0; i < eng_dynamic_count; ++i) eng_free_dynamic(&eng_dynamics[i]);
    for (size_t i = 0; i < eng_mesh_source_count; ++i) eng_free_mesh_source(&eng_mesh_sources[i]);
    free(eng_dynamics);
    free(eng_dynamic_items);
    free(eng_dynamic_slots.slots);
    free(eng_mesh_sources);
    free(eng_mesh_source_slots.slots);
}
