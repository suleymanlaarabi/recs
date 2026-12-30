/* Levels of detail of the meshes that a program writes. */

#include <stdatomic.h>
#include <sched.h>
#include <pthread.h>

// A level keeps the vertices of the mesh and has its own faces. Points of one
// cell of a grid become the point nearest to their mean, so a level costs one
// walk over the mesh. A thread builds the levels of meshes at rest.
enum { ENG_SHAPE_LEVELS = 5, ENG_LEVEL_FACES = 2048, ENG_REST_FRAMES = 30 };

typedef struct { uint32_t *corners; uint32_t faces; float error; } eng_level_faces;
typedef struct { uint64_t cell; uint32_t cluster; } eng_grid_slot;
typedef struct { eng_vec sum; uint32_t count, best, head; float distance; } eng_grid_cluster;

typedef struct {
    // Tables of the renderer. It cancels the item before it changes them.
    const eng_vec *points, *normals; // no normals: those of the faces decide
    const eng_color *colors;
    const uint32_t *faces;
    uint32_t point_count, face_count;
    uint64_t id;
    eng_level_faces levels[ENG_SHAPE_LEVELS];
    uint32_t level_count;
    atomic_int state, cancelled; // 0: waits, 1: runs, 2: over
} eng_simplify_item;

static struct {
    eng_simplify_item *items;
    size_t count;
    atomic_bool over;
    bool running;
    uint32_t age; // in packets
    pthread_t thread;
} eng_simplify_job;

static eng_vec eng_face_normal(const eng_vec *points, const uint32_t *face)
{
    const eng_vec a = points[face[0]];
    return eng_cross(eng_sub3(points[face[1]], a), eng_sub3(points[face[2]], a));
}

static uint64_t eng_grid_cell(eng_vec p, float side)
{
    const uint64_t mask = (1 << 21) - 1;
    return ((uint64_t)(int64_t)floorf(p.x / side) & mask) | ((uint64_t)(int64_t)floorf(p.y / side) & mask) << 21
        | ((uint64_t)(int64_t)floorf(p.z / side) & mask) << 42;
}

static void eng_build_levels(eng_simplify_item *item)
{
    const uint32_t count = item->point_count;
    const eng_vec *points = item->points;
    size_t slots = 64;
    while (slots < (size_t)count * 2) slots *= 2;
    // Where each point of the mesh went, the points still in use, and the
    // cluster and neighbor of each of those.
    uint32_t *to = malloc(count * sizeof(*to)), *used = malloc(count * sizeof(*used));
    uint32_t *cluster_of = malloc(count * sizeof(*cluster_of)), *next = malloc(count * sizeof(*next));
    eng_vec *normals = calloc(count, sizeof(*normals));
    eng_grid_slot *grid = malloc(slots * sizeof(*grid));
    eng_grid_cluster *clusters = malloc(count * sizeof(*clusters));
    uint32_t *corners = malloc(item->face_count * 3 * sizeof(*corners));
    if (!to || !used || !cluster_of || !next || !normals || !grid || !clusters || !corners) goto done;
    memcpy(corners, item->faces, item->face_count * 3 * sizeof(*corners));
    uint32_t faces = item->face_count, used_count = 0;
    double edges = 0;
    float reach = 0;
    for (uint32_t i = 0; i < faces; ++i) {
        const eng_vec n = eng_face_normal(points, corners + i * 3);
        const eng_vec e = eng_sub3(points[corners[i*3 + 1]], points[corners[i*3]]);
        edges += sqrtf(eng_dot3(e, e));
        for (unsigned k = 0; k < 3; ++k) {
            eng_vec *sum = &normals[corners[i*3 + k]];
            *sum = (eng_vec){sum->x + n.x, sum->y + n.y, sum->z + n.z};
        }
    }
    memset(to, 255, count * sizeof(*to));
    for (uint32_t i = 0; i < faces * 3; ++i) {
        const uint32_t v = corners[i];
        if (to[v] != UINT32_MAX) continue;
        to[v] = v;
        used[used_count++] = v;
        eng_vec n = item->normals ? item->normals[v] : normals[v];
        if (!eng_normalize(&n)) n = (eng_vec){0, 1, 0};
        normals[v] = n;
        reach = fmaxf(reach, fmaxf(fabsf(points[v].x), fmaxf(fabsf(points[v].y), fabsf(points[v].z))));
    }
    const uint32_t original_count = used_count;
    uint32_t *original = malloc(original_count * sizeof(*original));
    if (!original) goto done;
    memcpy(original, used, original_count * sizeof(*original));
    float side = (float)(2 * edges / faces), error = 0;
    side = fmaxf(side, reach / (1 << 19));
    for (unsigned round = 0; side > 0 && round < 12 && item->level_count < ENG_SHAPE_LEVELS && faces > 256; ++round, side *= 2) {
        if (atomic_load(&item->cancelled)) break;
        memset(grid, 255, slots * sizeof(*grid));
        uint32_t cluster_count = 0;
        for (uint32_t i = 0; i < used_count; ++i) {
            const uint32_t v = used[i];
            const uint64_t cell = eng_grid_cell(points[v], side);
            size_t at = (cell * UINT64_C(0x9e3779b97f4a7c15)) >> 32 & (slots - 1);
            while (grid[at].cluster != UINT32_MAX && grid[at].cell != cell) at = (at + 1) & (slots - 1);
            if (grid[at].cluster == UINT32_MAX) {
                grid[at] = (eng_grid_slot){cell, cluster_count};
                clusters[cluster_count++] = (eng_grid_cluster){.best = UINT32_MAX, .head = UINT32_MAX, .distance = INFINITY};
            }
            eng_grid_cluster *cluster = &clusters[cluster_of[v] = grid[at].cluster];
            cluster->sum = (eng_vec){cluster->sum.x + points[v].x, cluster->sum.y + points[v].y, cluster->sum.z + points[v].z};
            ++cluster->count;
        }
        if (atomic_load(&item->cancelled)) break;
        for (uint32_t i = 0; i < used_count; ++i) {
            const uint32_t v = used[i];
            eng_grid_cluster *cluster = &clusters[cluster_of[v]];
            const float weight = 1.0f / (float)cluster->count;
            const eng_vec d = {points[v].x - cluster->sum.x * weight, points[v].y - cluster->sum.y * weight,
                               points[v].z - cluster->sum.z * weight};
            const float distance = eng_dot3(d, d);
            if (distance < cluster->distance) {
                cluster->distance = distance;
                cluster->best = v;
            }
        }
        // Points at one place can differ by normal and color: a hard edge
        // stays hard, and no gap opens because the place is the same.
        for (uint32_t i = 0; i < used_count; ++i) {
            const uint32_t v = used[i];
            eng_grid_cluster *cluster = &clusters[cluster_of[v]];
            if (memcmp(&points[v], &points[cluster->best], sizeof(eng_vec))) continue;
            next[v] = cluster->head;
            cluster->head = v;
        }
        if (atomic_load(&item->cancelled)) break;
        uint32_t *kept = malloc(faces * 3 * sizeof(*kept));
        if (!kept) break;
        uint32_t kept_faces = 0;
        for (uint32_t i = 0; i < faces; ++i) {
            const uint32_t *face = corners + i * 3;
            const uint32_t a = cluster_of[face[0]], b = cluster_of[face[1]], c = cluster_of[face[2]];
            if (a == b || b == c || a == c) continue;
            uint32_t *out = kept + kept_faces++ * 3;
            for (unsigned k = 0; k < 3; ++k) {
                float most = -INFINITY;
                for (uint32_t v = clusters[cluster_of[face[k]]].head; v != UINT32_MAX; v = next[v]) {
                    float like = eng_dot3(normals[v], normals[face[k]]);
                    if (item->colors && !memcmp(&item->colors[v], &item->colors[face[k]], sizeof(eng_color))) like += 1;
                    if (like > most) { most = like; out[k] = v; }
                }
            }
            // A face can turn over in a fold. It keeps its order of points: the
            // surface stays closed, so another face covers the same place.
        }
        // The next grid holds this one: a level continues the previous one.
        for (uint32_t i = 0; i < original_count; ++i) {
            const uint32_t v = original[i];
            to[v] = clusters[cluster_of[to[v]]].best;
            const eng_vec d = eng_sub3(points[to[v]], points[v]);
            // Moves along the surface show less than moves out of it.
            error = fmaxf(error, fmaxf(fabsf(eng_dot3(d, normals[v])), 0.5f * sqrtf(eng_dot3(d, d))));
        }
        const bool useful = kept_faces && kept_faces < faces / 5 * 3;
        uint32_t *old = corners;
        corners = kept;
        if (useful) {
            item->levels[item->level_count].corners = malloc(kept_faces * 3 * sizeof(*kept));
            if (item->levels[item->level_count].corners) {
                memcpy(item->levels[item->level_count].corners, kept, kept_faces * 3 * sizeof(*kept));
                item->levels[item->level_count].faces = kept_faces;
                item->levels[item->level_count++].error = error;
            }
        }
        free(old);
        faces = kept_faces;
        used_count = 0;
        for (uint32_t i = 0; i < count; ++i) next[i] = 0;
        for (uint32_t i = 0; i < faces * 3; ++i)
            if (!next[corners[i]]) {
                next[corners[i]] = 1;
                used[used_count++] = corners[i];
            }
    }
    free(original);
done:
    free(to); free(used); free(cluster_of); free(next); free(normals); free(grid); free(clusters); free(corners);
}

static void *eng_simplify_thread(void *context)
{
    (void)context;
    for (size_t i = 0; i < eng_simplify_job.count; ++i) {
        eng_simplify_item *item = &eng_simplify_job.items[i];
        atomic_store(&item->state, 1);
        if (!atomic_load(&item->cancelled)) eng_build_levels(item);
        atomic_store(&item->state, 2);
    }
    atomic_store(&eng_simplify_job.over, true);
    return NULL;
}

// After this the thread no longer reads the tables of the mesh.
static void eng_cancel_levels(uint64_t id)
{
    if (!eng_simplify_job.running) return;
    for (size_t i = 0; i < eng_simplify_job.count; ++i) {
        eng_simplify_item *item = &eng_simplify_job.items[i];
        if (item->id != id) continue;
        atomic_store(&item->cancelled, 1);
        while (atomic_load(&item->state) == 1) sched_yield();
    }
}

static void eng_start_levels(eng_simplify_item *items, size_t count)
{
    eng_simplify_job.items = items;
    eng_simplify_job.count = count;
    eng_simplify_job.age = 0;
    atomic_store(&eng_simplify_job.over, false);
    if (pthread_create(&eng_simplify_job.thread, NULL, eng_simplify_thread, NULL)) {
        free(items);
        eng_simplify_job.items = NULL;
        eng_simplify_job.count = 0;
        return;
    }
    eng_simplify_job.running = true;
}

static void eng_close_levels(void)
{
    if (!eng_simplify_job.running) return;
    pthread_join(eng_simplify_job.thread, NULL);
    for (size_t i = 0; i < eng_simplify_job.count; ++i)
        for (uint32_t k = 0; k < eng_simplify_job.items[i].level_count; ++k)
            free(eng_simplify_job.items[i].levels[k].corners);
    free(eng_simplify_job.items);
    eng_simplify_job.items = NULL;
    eng_simplify_job.count = 0;
    eng_simplify_job.running = false;
}
