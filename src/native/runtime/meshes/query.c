// Rays, distances and bounds on the points and faces of a MeshData.
//
// The component carries its own index: a box around every page of points, and
// for every page of faces the pages of points it uses. The first query after a
// write refreshes it, later ones only read, so parallel loops query without a
// lock. The index lives and leaves with the component. No engine is needed.
#include <math.h>
#include <pthread.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define RECS_API __attribute__((visibility("hidden")))
extern __attribute__((cold, noreturn)) void recs_fail(const char *code, const char *location, const char *message);
extern void recs_parallel_range(void (*body)(uint32_t, uint32_t, void *), uint32_t first, uint32_t end,
                                uint32_t grain, void *context);

// A page is also what a query tests one by one: small pages have tight boxes.
enum { PAGE = 64, POINT_PAGE = 16, GROUP = 32, REFS = 8 };
// Bits of `changes` for the tables of this index. The renderer has its own.
enum { POINTS_CHANGED = 1 << 16, FACES_CHANGED = 1 << 17 };

typedef struct { void *data; uint32_t count, capacity; } table;
typedef struct {
    table points, faces, colors, normals, bones, joints, weights, moves, uvs;
    uint32_t changes;
    table index; // words
} mesh_data;
_Static_assert(offsetof(mesh_data, changes) == 144 && offsetof(mesh_data, index) == 152, "MeshData layout");

typedef struct { float low[3], high[3]; } box;
typedef struct {
    box bounds;
    uint32_t top; // largest point
    uint32_t count; // of `pages`, above REFS when they do not fit
    uint32_t pages[REFS];
} face_page;
typedef struct { uint32_t point_pages, face_pages; } index_header;
typedef struct {
    index_header *header;
    face_page *faces;
    box *face_groups, *points, *point_groups;
    uint32_t face_pages, point_pages;
    size_t words;
} mesh_index;

static inline uint32_t parts(uint32_t items, uint32_t size) { return items / size + (items % size != 0); }
static inline uint32_t least(uint32_t a, uint32_t b) { return a < b ? a : b; }

static mesh_index view_index(const mesh_data *mesh)
{
    mesh_index index = {.face_pages = parts(mesh->faces.count, PAGE), .point_pages = parts(mesh->points.count, POINT_PAGE)};
    index.words = (sizeof(index_header) + index.face_pages * sizeof(face_page)
                   + ((size_t)parts(index.face_pages, GROUP) + index.point_pages
                      + parts(index.point_pages, GROUP)) * sizeof(box)) / sizeof(uint32_t);
    index.header = mesh->index.data;
    if (!index.header) return index; // before the first refresh
    index.faces = (face_page *)(index.header + 1);
    index.face_groups = (box *)(index.faces + index.face_pages);
    index.points = index.face_groups + parts(index.face_pages, GROUP);
    index.point_groups = index.points + index.point_pages;
    return index;
}

static const box empty_box = {{INFINITY, INFINITY, INFINITY}, {-INFINITY, -INFINITY, -INFINITY}};

static inline void add_point(box *b, const float *p)
{
    for (int i = 0; i < 3; ++i) {
        b->low[i] = p[i] < b->low[i] ? p[i] : b->low[i];
        b->high[i] = p[i] > b->high[i] ? p[i] : b->high[i];
    }
}

static inline void add_box(box *b, const box *other)
{
    for (int i = 0; i < 3; ++i) {
        b->low[i] = other->low[i] < b->low[i] ? other->low[i] : b->low[i];
        b->high[i] = other->high[i] > b->high[i] ? other->high[i] : b->high[i];
    }
}

/* Refresh. */

typedef struct {
    const mesh_data *mesh;
    mesh_index index;
    bool wrong; // a point is not finite
    uint32_t missing; // one more than a point that a face names and the mesh lacks
} refresh_job;

static void scan_points(uint32_t first, uint32_t end, void *context)
{
    refresh_job *job = context;
    for (uint32_t page = first * GROUP; page < least(end * GROUP, job->index.point_pages); ++page) {
        const uint32_t start = page * POINT_PAGE, count = least(job->mesh->points.count - start, POINT_PAGE);
        const float *at = (const float *)job->mesh->points.data + (size_t)start * 3;
        const uint32_t *bits = (const uint32_t *)job->mesh->points.data + (size_t)start * 3;
        box bounds = empty_box;
        uint32_t wrong = 0;
        if (count == POINT_PAGE) {
            // Two halves of eight points fill whole vectors.
            float low[24], high[24];
            for (int i = 0; i < 24; ++i) {
                low[i] = at[i] < at[i + 24] ? at[i] : at[i + 24];
                high[i] = at[i] > at[i + 24] ? at[i] : at[i + 24];
            }
            for (int i = 0; i < 24; i += 3) {
                add_point(&bounds, low + i);
                add_point(&bounds, high + i);
            }
        } else {
            for (uint32_t i = 0; i < count; ++i) add_point(&bounds, at + i * 3);
        }
        // The renderer has the same limit.
        for (uint32_t i = 0; i < count * 3; ++i) wrong |= (bits[i] & 0x7fffffffu) >= 0x5e800000u;
        if (wrong) __atomic_store_n(&job->wrong, true, __ATOMIC_RELAXED);
        job->index.points[page] = bounds;
        if (page % GROUP == 0) job->index.point_groups[page / GROUP] = empty_box;
        add_box(&job->index.point_groups[page / GROUP], &bounds);
    }
}

static void scan_faces(uint32_t first, uint32_t end, void *context)
{
    const refresh_job *job = context;
    for (uint32_t page = first; page < end; ++page) {
        const uint32_t start = page * PAGE, count = least(job->mesh->faces.count - start, PAGE);
        const uint32_t *at = (const uint32_t *)job->mesh->faces.data + (size_t)start * 3;
        face_page *out = &job->index.faces[page];
        out->top = out->count = 0;
        for (uint32_t i = 0; i < count * 3; ++i) {
            const uint32_t used = at[i] / POINT_PAGE;
            out->top = at[i] > out->top ? at[i] : out->top;
            uint32_t known = 0;
            while (known < out->count && known < REFS && out->pages[known] != used) ++known;
            if (known < out->count) continue;
            if (known < REFS) out->pages[known] = used;
            if (out->count <= REFS) ++out->count;
        }
    }
}

static void bound_faces(uint32_t first, uint32_t end, void *context)
{
    refresh_job *job = context;
    const float *points = job->mesh->points.data;
    for (uint32_t page = first * GROUP; page < least(end * GROUP, job->index.face_pages); ++page) {
        face_page *out = &job->index.faces[page];
        box bounds = empty_box;
        if (out->top >= job->mesh->points.count) {
            __atomic_store_n(&job->missing, out->top + 1, __ATOMIC_RELAXED);
            return;
        }
        if (out->count <= REFS) {
            for (uint32_t i = 0; i < out->count; ++i) add_box(&bounds, &job->index.points[out->pages[i]]);
        } else {
            const uint32_t start = page * PAGE, count = least(job->mesh->faces.count - start, PAGE);
            const uint32_t *at = (const uint32_t *)job->mesh->faces.data + (size_t)start * 3;
            for (uint32_t i = 0; i < count * 3; ++i) add_point(&bounds, points + (size_t)at[i] * 3);
        }
        out->bounds = bounds;
        if (page % GROUP == 0) job->index.face_groups[page / GROUP] = empty_box;
        add_box(&job->index.face_groups[page / GROUP], &bounds);
    }
}

static __attribute__((noinline)) void refresh(mesh_data *mesh)
{
    static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
    pthread_mutex_lock(&lock);
    const uint32_t changes = __atomic_load_n(&mesh->changes, __ATOMIC_ACQUIRE);
    if (changes & (POINTS_CHANGED | FACES_CHANGED)) {
        refresh_job job = {mesh, view_index(mesh), false, 0};
        bool points = changes & POINTS_CHANGED, faces = changes & FACES_CHANGED;
        if (!mesh->index.count || job.index.header->point_pages != job.index.point_pages
            || job.index.header->face_pages != job.index.face_pages)
            points = faces = true;
        if (job.index.words > mesh->index.capacity) {
            const size_t capacity = job.index.words + job.index.words / 2;
            void *data = capacity > UINT32_MAX ? NULL : malloc(capacity * sizeof(uint32_t));
            if (!data) recs_fail("N107", "mesh query", "world storage capacity exhausted");
            // A larger index has more pages: all of it is computed below.
            free(mesh->index.data);
            mesh->index.data = data;
            mesh->index.capacity = (uint32_t)capacity;
            job.index = view_index(mesh);
        }
        mesh->index.count = (uint32_t)job.index.words;
        *job.index.header = (index_header){job.index.point_pages, job.index.face_pages};
        if (points) recs_parallel_range(scan_points, 0, parts(job.index.point_pages, GROUP), 32, &job);
        if (job.wrong) recs_fail("R030", "engine", "MeshData points must be finite");
        if (faces) recs_parallel_range(scan_faces, 0, job.index.face_pages, 128, &job);
        recs_parallel_range(bound_faces, 0, parts(job.index.face_pages, GROUP), 32, &job);
        if (job.missing) {
            char message[128];
            snprintf(message, sizeof(message), "a MeshData face names point %u of %u", job.missing - 1,
                     mesh->points.count);
            recs_fail("R030", "engine", message);
        }
        __atomic_fetch_and(&mesh->changes, ~(uint32_t)(POINTS_CHANGED | FACES_CHANGED), __ATOMIC_RELEASE);
    }
    pthread_mutex_unlock(&lock);
}

// An empty mesh can live in read-only memory: callers leave before this.
static inline mesh_index current_index(mesh_data *mesh)
{
    if (__atomic_load_n(&mesh->changes, __ATOMIC_ACQUIRE) & (POINTS_CHANGED | FACES_CHANGED)) refresh(mesh);
    return view_index(mesh);
}

/* Queries. Every argument is in the axes of the mesh. */

typedef struct { uint32_t face; float distance; } recs_mesh_cross;

typedef struct { float origin[3], inverse[3]; } slab_ray;

static inline bool crosses(const box *b, const slab_ray *ray, float limit)
{
    float near = 0, far = limit;
    for (int i = 0; i < 3; ++i) {
        const float a = (b->low[i] - ray->origin[i]) * ray->inverse[i];
        const float c = (b->high[i] - ray->origin[i]) * ray->inverse[i];
        const float enter = a < c ? a : c, leave = a < c ? c : a;
        near = enter > near ? enter : near;
        far = leave < far ? leave : far;
    }
    // Rounding must not lose a face that lies in a side of its box.
    return near <= far * 1.000002f + 1e-30f;
}

// The first face whose front the ray meets, or whose back from `inside`, with the distance in lengths of
// the direction. The face is UINT32_MAX when there is none.
RECS_API recs_mesh_cross recs_mesh_hit(mesh_data *mesh, float ox, float oy, float oz, float dx, float dy, float dz,
                                       bool inside)
{
    const float side = inside ? -1 : 1;
    recs_mesh_cross best = {UINT32_MAX, INFINITY};
    if (!mesh->points.count || !mesh->faces.count) return best;
    const mesh_index index = current_index(mesh);
    const float *points = mesh->points.data;
    const uint32_t *faces = mesh->faces.data;
    const float direction[3] = {dx, dy, dz};
    slab_ray ray = {{ox, oy, oz}, {0}};
    for (int i = 0; i < 3; ++i) ray.inverse[i] = fabsf(direction[i]) < 1e-30f ? 1e30f : 1 / direction[i];
    for (uint32_t page = 0; page < index.face_pages; ++page) {
        if (page % GROUP == 0 && !crosses(&index.face_groups[page / GROUP], &ray, best.distance)) {
            page += GROUP - 1;
            continue;
        }
        if (!crosses(&index.faces[page].bounds, &ray, best.distance)) continue;
        const uint32_t start = page * PAGE, count = least(mesh->faces.count - start, PAGE);
        // Corners from the origin of the ray, by corner, axis and face.
        float p[3][3][PAGE] = {0}, sides[3][PAGE];
        for (uint32_t i = 0; i < count; ++i)
            for (int corner = 0; corner < 3; ++corner) {
                const float *at = points + (size_t)faces[(size_t)(start + i) * 3 + corner] * 3;
                for (int k = 0; k < 3; ++k) p[corner][k][i] = at[k] - ray.origin[k];
            }
        // Two faces compute the opposite value for the edge they share, so no
        // ray passes between them.
        for (int corner = 0; corner < 3; ++corner) {
            float (*const a)[PAGE] = p[(corner + 1) % 3], (*const b)[PAGE] = p[(corner + 2) % 3];
            for (uint32_t i = 0; i < PAGE; ++i)
                sides[corner][i] = side * (dx * (a[1][i] * b[2][i] - a[2][i] * b[1][i])
                    + dy * (a[2][i] * b[0][i] - a[0][i] * b[2][i])
                    + dz * (a[0][i] * b[1][i] - a[1][i] * b[0][i]));
        }
        uint8_t met[PAGE];
        for (uint32_t i = 0; i < PAGE; ++i)
            met[i] = (sides[0][i] <= 0) & (sides[1][i] <= 0) & (sides[2][i] <= 0);
        for (uint32_t i = 0; i < count; ++i) {
            if (!met[i]) continue;
            double u[3], v[3], first[3];
            for (int k = 0; k < 3; ++k) {
                first[k] = p[0][k][i];
                u[k] = p[1][k][i] - first[k];
                v[k] = p[2][k][i] - first[k];
            }
            const double normal[3] = {u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]};
            const double facing = normal[0] * dx + normal[1] * dy + normal[2] * dz;
            if (!(facing * side < 0)) continue;
            const float distance =
                (float)((normal[0] * first[0] + normal[1] * first[1] + normal[2] * first[2]) / facing);
            if (distance >= 0 && distance < best.distance) best = (recs_mesh_cross){start + i, distance};
        }
    }
    return best;
}

static void reserve(table *buffer, uint32_t extra)
{
    const uint64_t needed = (uint64_t)buffer->count + extra;
    if (needed <= buffer->capacity) return;
    const uint64_t capacity = needed > (uint64_t)buffer->capacity * 2 ? needed : (uint64_t)buffer->capacity * 2;
    void *data = capacity > UINT32_MAX ? NULL : realloc(buffer->data, capacity * sizeof(uint32_t));
    if (!data) recs_fail("N107", "mesh query", "world storage capacity exhausted");
    buffer->data = data;
    buffer->capacity = (uint32_t)capacity;
}

static inline bool reaches(const box *b, const float *center, const float *scale, float limit)
{
    float sum = 0;
    for (int i = 0; i < 3; ++i) {
        const float a = b->low[i] * scale[i] - center[i], c = b->high[i] * scale[i] - center[i];
        const float low = a < c ? a : c, high = a < c ? c : a;
        const float away = low > 0 ? low : high < 0 ? high : 0;
        sum += away * away;
    }
    return sum <= limit;
}

// The points at most `radius` away from the center once scaled, in order.
RECS_API void recs_mesh_near(mesh_data *mesh, float cx, float cy, float cz, float sx, float sy, float sz,
                             float radius, table *found, table *distances)
{
    if (!mesh->points.count || !(radius >= 0)) return;
    const mesh_index index = current_index(mesh);
    const float center[3] = {cx, cy, cz}, scale[3] = {sx, sy, sz}, limit = radius * radius;
    for (uint32_t page = 0; page < index.point_pages; ++page) {
        if (page % GROUP == 0 && !reaches(&index.point_groups[page / GROUP], center, scale, limit)) {
            page += GROUP - 1;
            continue;
        }
        if (!reaches(&index.points[page], center, scale, limit)) continue;
        const uint32_t start = page * POINT_PAGE, count = least(mesh->points.count - start, POINT_PAGE);
        const float *at = (const float *)mesh->points.data + (size_t)start * 3;
        float squares[POINT_PAGE];
        for (uint32_t i = 0; i < count; ++i) {
            const float x = at[i * 3] * sx - cx, y = at[i * 3 + 1] * sy - cy, z = at[i * 3 + 2] * sz - cz;
            squares[i] = x * x + y * y + z * z;
        }
        reserve(found, count);
        reserve(distances, count);
        uint32_t *ids = (uint32_t *)found->data + found->count;
        float *lengths = (float *)distances->data + distances->count;
        uint32_t kept = 0;
        for (uint32_t i = 0; i < count; ++i) {
            ids[kept] = start + i;
            lengths[kept] = sqrtf(squares[i]);
            kept += squares[i] <= limit;
        }
        found->count += kept;
        distances->count += kept;
    }
}

RECS_API void recs_mesh_box(mesh_data *mesh, float *out)
{
    box bounds = {0};
    if (mesh->points.count) {
        const mesh_index index = current_index(mesh);
        bounds = empty_box;
        for (uint32_t i = 0; i < parts(index.point_pages, GROUP); ++i) add_box(&bounds, &index.point_groups[i]);
    }
    memcpy(out, &bounds, sizeof(bounds));
}

/* Embedded models, written by `src/semantic/gltf.rs`. */

// The start of each file in words, then the files. One begins with the count
// of each table and its place in bytes, in the order of MeshData, then the same
// for the names of the bones.
enum { FILE_TABLES = 9 };
typedef struct { uint32_t count, start; } file_table;
static const uint8_t file_stride[FILE_TABLES] = {12, 12, 3, 12, 44, 8, 16, 20, 8};
_Static_assert(offsetof(mesh_data, changes) == FILE_TABLES * sizeof(table), "MeshData tables");

RECS_API void recs_mesh_load(mesh_data *mesh, const uint32_t *files, uint32_t id)
{
    const uint32_t *file = files + files[id];
    const file_table *from = (const void *)file;
    table *to = &mesh->points;
    for (int i = 0; i < FILE_TABLES; ++i) {
        const size_t bytes = (size_t)from[i].count * file_stride[i];
        if (from[i].count > to[i].capacity) {
            void *data = realloc(to[i].data, bytes);
            if (!data) recs_fail("N107", "load_mesh", "world storage capacity exhausted");
            to[i].data = data;
            to[i].capacity = from[i].count;
        }
        if (bytes) memcpy(to[i].data, (const char *)file + from[i].start, bytes);
        to[i].count = from[i].count;
    }
    mesh->changes |= 0x1ff01ff;
}

typedef struct { const char *data; size_t length; } text;

RECS_API uint32_t recs_mesh_bone(const uint32_t *files, uint32_t id, const text *name)
{
    const uint32_t *file = files + files[id];
    const file_table names = ((const file_table *)(const void *)file)[FILE_TABLES];
    const char *at = (const char *)file + names.start;
    for (uint32_t i = 0; i < names.count; ++i) {
        const size_t length = strlen(at);
        if (length == name->length && !memcmp(at, name->data, length)) return i;
        at += length + 1;
    }
    return UINT32_MAX;
}
