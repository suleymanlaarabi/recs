// Changes of the shape of a MeshData: cut, refine, relax, join, tubes and baking.
//
// A tool that makes a point fills every table that holds one value per point.
// Faces stay oriented. The same input gives the same bytes, for any number of
// threads. No engine is needed.
#include <math.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define RECS_API __attribute__((visibility("hidden")))
extern __attribute__((cold, noreturn)) void recs_fail(const char *code, const char *location, const char *message);
#define eng_error(message) recs_fail("R030", "engine", message)
#include "engine/math.c"
#include "engine/pose.h"

extern void recs_parallel_range(void (*body)(uint32_t, uint32_t, void *), uint32_t first, uint32_t end,
                                uint32_t grain, void *context);

enum { NONE = UINT32_MAX, EVERY_TABLE = 0x1ff01ff, ROUND = 8, GRAIN = 512 };
enum { POINTS, FACES, COLORS, NORMALS, BONES, JOINTS, WEIGHTS, MOVES, UVS, TABLES };
typedef struct { void *data; uint32_t count, capacity; } table;
typedef struct {
    table tables[TABLES];
    uint32_t changes;
    table index;
} mesh_data;
typedef struct { uint32_t slider, point; eng_vec move; } slider_move;
typedef struct { uint32_t parent; eng_pose rest; } mesh_bone;
typedef struct { uint8_t r, g, b; } rgb;
typedef struct { uint16_t at[4]; } four_joints;
typedef struct { float at[4]; } four_weights;
typedef struct { float u, v; } mesh_uv;
typedef struct {
    eng_vec position, normal;
    rgb color;
    mesh_uv uv;
    four_joints joints;
    four_weights weights;
} mesh_point;
typedef struct { eng_vec position, normal; float height; } mesh_floor;
typedef struct { mesh_point on; float width, thick; } tube_stop;
_Static_assert(offsetof(mesh_data, changes) == 144 && offsetof(mesh_data, index) == 152, "MeshData layout");
_Static_assert(sizeof(mesh_point) == 60 && sizeof(mesh_floor) == 28 && sizeof(tube_stop) == 68, "tool layouts");

static const uint8_t stride[TABLES] = {12, 12, 3, 12, 44, 8, 16, 20, 8};
static const char *const table_names[TABLES] = {"points", "faces", "colors", "normals", "bones", "joints", "weights", "moves", "uvs"};
static const uint8_t per_point[] = {COLORS, NORMALS, JOINTS, WEIGHTS, UVS};
enum { PER_POINT = sizeof(per_point) };

static eng_vec add(eng_vec a, eng_vec b) { return (eng_vec){a.x + b.x, a.y + b.y, a.z + b.z}; }
static eng_vec sub(eng_vec a, eng_vec b) { return (eng_vec){a.x - b.x, a.y - b.y, a.z - b.z}; }
static eng_vec scaled(eng_vec a, float s) { return (eng_vec){a.x * s, a.y * s, a.z * s}; }
static float dot(eng_vec a, eng_vec b) { return a.x * b.x + a.y * b.y + a.z * b.z; }
static eng_vec mix(eng_vec a, eng_vec b, float t) { return add(scaled(a, 1 - t), scaled(b, t)); }
static bool finite_vec(eng_vec a) { return isfinite(a.x) && isfinite(a.y) && isfinite(a.z); }
static eng_vec unit(eng_vec v, eng_vec other) { return eng_normalize(&v) ? v : other; }

static _Noreturn void wrong(const char *message) { recs_fail("R030", "engine", message); }

static void *work(size_t count, size_t size)
{
    void *data = calloc(count ? count : 1, size);
    if (!data) recs_fail("N107", "mesh tool", "world storage capacity exhausted");
    return data;
}

static void reserve(table *buffer, uint64_t needed, size_t size)
{
    if (needed <= buffer->capacity) return;
    const uint64_t twice = (uint64_t)buffer->capacity * 2, capacity = needed > twice ? needed : twice;
    void *data = capacity > UINT32_MAX ? NULL : realloc(buffer->data, capacity * size);
    if (!data) recs_fail("N107", "mesh tool", "world storage capacity exhausted");
    buffer->data = data;
    buffer->capacity = (uint32_t)capacity;
}

// Room for `more` items at the end of a table.
static void *extend(mesh_data *mesh, int kind, uint32_t more)
{
    table *to = &mesh->tables[kind];
    reserve(to, (uint64_t)to->count + more, stride[kind]);
    void *at = (char *)to->data + (size_t)to->count * stride[kind];
    to->count += more;
    return at;
}

static void check(const mesh_data *mesh)
{
    const uint32_t points = mesh->tables[POINTS].count, *corner = mesh->tables[FACES].data;
    char message[128];
    for (int i = 0; i < PER_POINT; ++i) {
        const uint32_t count = mesh->tables[per_point[i]].count;
        if (!count || count == points) continue;
        snprintf(message, sizeof(message), "MeshData has %u points and %u %s", points, count, table_names[per_point[i]]);
        wrong(message);
    }
    if (mesh->tables[JOINTS].count != mesh->tables[WEIGHTS].count) wrong("MeshData needs both joints and weights, or none");
    uint32_t top = 0;
    for (size_t i = 0; i < (size_t)mesh->tables[FACES].count * 3; ++i) top = corner[i] > top ? corner[i] : top;
    if (mesh->tables[FACES].count && top >= points) {
        snprintf(message, sizeof(message), "a MeshData face names point %u of %u", top, points);
        wrong(message);
    }
    const slider_move *moves = mesh->tables[MOVES].data;
    for (uint32_t i = 0; i < mesh->tables[MOVES].count; ++i)
        if (moves[i].point >= points) wrong("a MeshData slider moves a missing point");
}

// The normal of each point: the faces around it, by area.
static void face_normals(const mesh_data *mesh, const eng_vec *points, eng_vec *out)
{
    const uint32_t *face = mesh->tables[FACES].data, count = mesh->tables[POINTS].count;
    memset(out, 0, (size_t)count * sizeof(*out));
    for (uint32_t i = 0; i < mesh->tables[FACES].count; ++i, face += 3) {
        const eng_vec a = points[face[0]], n = eng_cross(sub(points[face[1]], a), sub(points[face[2]], a));
        for (int k = 0; k < 3; ++k) out[face[k]] = add(out[face[k]], n);
    }
    for (uint32_t i = 0; i < count; ++i) out[i] = unit(out[i], (eng_vec){0, 1, 0});
}

// Give a table that holds nothing one plain value per point.
static void fill(mesh_data *mesh, int kind)
{
    const uint32_t points = mesh->tables[POINTS].count;
    if (mesh->tables[kind].count || !points) return;
    void *at = extend(mesh, kind, points);
    memset(at, kind == COLORS ? 255 : 0, (size_t)points * stride[kind]);
    if (kind == NORMALS) face_normals(mesh, mesh->tables[POINTS].data, at);
    if (kind == WEIGHTS)
        for (uint32_t i = 0; i < points; ++i) ((four_weights *)at)[i].at[0] = 1;
}

/* Sides. */

// The sides that leave each point, in the order of the faces.
typedef struct { uint32_t *first, *to; } side_list;

static side_list list_sides(const mesh_data *mesh)
{
    const uint32_t points = mesh->tables[POINTS].count, faces = mesh->tables[FACES].count, *face = mesh->tables[FACES].data;
    side_list sides = {work((size_t)points + 2, sizeof(uint32_t)), work((size_t)faces * 3, sizeof(uint32_t))};
    // Counts two places further, then starts one place further, then starts.
    for (size_t i = 0; i < (size_t)faces * 3; ++i) ++sides.first[face[i] + 2];
    for (uint32_t i = 2; i < points + 2; ++i) sides.first[i] += sides.first[i - 1];
    for (uint32_t i = 0; i < faces; ++i, face += 3)
        for (int k = 0; k < 3; ++k) sides.to[sides.first[face[k] + 1]++] = face[(k + 1) % 3];
    return sides;
}

static bool has_side(const side_list *sides, uint32_t from, uint32_t to)
{
    for (uint32_t i = sides->first[from]; i < sides->first[from + 1]; ++i)
        if (sides->to[i] == to) return true;
    return false;
}

static void free_sides(side_list sides)
{
    free(sides.first);
    free(sides.to);
}

/* Cut. */

typedef struct { uint32_t kept, dropped, made; } crossing;
typedef struct {
    mesh_data *mesh;
    const float *keep;
    crossing *crossings; // a table of hashes, a power of two
    uint32_t mask;
    uint32_t *move_first, *move_next; // the moves of each point, when there are some
    uint32_t moves;
} cut_job;

static four_joints blend_bones(const mesh_data *mesh, uint32_t a, uint32_t b, float t, four_weights *out)
{
    const four_joints *joints = mesh->tables[JOINTS].data;
    const four_weights *weights = mesh->tables[WEIGHTS].data;
    uint16_t names[8];
    float shares[8];
    int count = 0;
    for (int i = 0; i < 8; ++i) {
        const uint32_t point = i < 4 ? a : b;
        const uint16_t name = joints[point].at[i % 4];
        const float share = weights[point].at[i % 4] * (i < 4 ? 1 - t : t);
        if (!(share > 0)) continue;
        int known = 0;
        while (known < count && names[known] != name) ++known;
        if (known == count) {
            names[count] = name;
            shares[count++] = 0;
        }
        shares[known] += share;
    }
    four_joints best = {0};
    *out = (four_weights){0};
    float before = 0, after = 0;
    for (int i = 0; i < count; ++i) before += shares[i];
    for (int k = 0; k < 4 && k < count; ++k) {
        int top = 0;
        for (int i = 1; i < count; ++i) top = shares[i] > shares[top] ? i : top;
        best.at[k] = names[top];
        out->at[k] = shares[top];
        after += shares[top];
        shares[top] = -1;
    }
    for (int k = 0; k < 4 && after > 0; ++k) out->at[k] *= before / after;
    return best;
}

static void blend_moves(cut_job *job, uint32_t a, uint32_t b, float t, uint32_t made)
{
    mesh_data *mesh = job->mesh;
    for (int end = 0; end < 2; ++end) {
        const float share = end ? t : 1 - t;
        for (uint32_t i = job->move_first[end ? b : a]; i != NONE; i = job->move_next[i]) {
            slider_move move = ((const slider_move *)mesh->tables[MOVES].data)[i];
            move.point = made;
            move.move = scaled(move.move, share);
            // Moves of one slider on one point add up.
            *(slider_move *)extend(mesh, MOVES, 1) = move;
        }
    }
}

static void start_job(cut_job *job, uint32_t crossed)
{
    const mesh_data *mesh = job->mesh;
    const uint32_t points = mesh->tables[POINTS].count;
    uint32_t slots = 16;
    while (slots < (uint64_t)crossed * 4) slots *= 2;
    job->mask = slots - 1;
    job->crossings = work(slots, sizeof(*job->crossings));
    job->moves = mesh->tables[MOVES].count;
    if (!job->moves) return;
    const slider_move *moves = mesh->tables[MOVES].data;
    job->move_first = work(points, sizeof(uint32_t));
    job->move_next = work(job->moves, sizeof(uint32_t));
    memset(job->move_first, 255, points * sizeof(uint32_t));
    for (uint32_t i = job->moves; i-- > 0;) {
        job->move_next[i] = job->move_first[moves[i].point];
        job->move_first[moves[i].point] = i;
    }
}

static void end_job(cut_job *job)
{
    free(job->crossings);
    free(job->move_first);
    free(job->move_next);
}

// The new point of the side from `kept` to `dropped`, always the same one.
static uint32_t point_on_side(cut_job *job, uint32_t kept, uint32_t dropped, float t)
{
    uint32_t slot = (uint32_t)(((uint64_t)kept << 32 | dropped) * 0x9e3779b97f4a7c15u >> 32) & job->mask;
    for (; job->crossings[slot].made; slot = (slot + 1) & job->mask)
        if (job->crossings[slot].kept == kept && job->crossings[slot].dropped == dropped) return job->crossings[slot].made;
    mesh_data *mesh = job->mesh;
    const uint32_t made = mesh->tables[POINTS].count;
    eng_vec *point = extend(mesh, POINTS, 1);
    const eng_vec *points = mesh->tables[POINTS].data;
    *point = mix(points[kept], points[dropped], t);
    if (mesh->tables[NORMALS].count) {
        eng_vec *out = extend(mesh, NORMALS, 1);
        const eng_vec *from = mesh->tables[NORMALS].data;
        *out = unit(mix(from[kept], from[dropped], t), from[kept]);
    }
    if (mesh->tables[COLORS].count) {
        uint8_t *out = extend(mesh, COLORS, 1);
        const uint8_t *from = mesh->tables[COLORS].data;
        for (int k = 0; k < 3; ++k)
            out[k] = (uint8_t)(from[(size_t)kept * 3 + k] * (1 - t) + from[(size_t)dropped * 3 + k] * t + 0.5f);
    }
    if (mesh->tables[UVS].count) {
        mesh_uv *out = extend(mesh, UVS, 1);
        const mesh_uv *from = mesh->tables[UVS].data;
        *out = (mesh_uv){from[kept].u * (1 - t) + from[dropped].u * t, from[kept].v * (1 - t) + from[dropped].v * t};
    }
    if (mesh->tables[JOINTS].count) {
        four_weights weights;
        const four_joints joints = blend_bones(mesh, kept, dropped, t, &weights);
        *(four_joints *)extend(mesh, JOINTS, 1) = joints;
        *(four_weights *)extend(mesh, WEIGHTS, 1) = weights;
    }
    if (job->moves) blend_moves(job, kept, dropped, t, made);
    job->crossings[slot] = (crossing){kept, dropped, made};
    return made;
}

static uint32_t cross_side(cut_job *job, uint32_t kept, uint32_t dropped)
{
    // A point almost on an end would make a face without a direction.
    const float t = job->keep[kept] / (job->keep[kept] - job->keep[dropped]);
    return point_on_side(job, kept, dropped, t < 0.001f ? 0.001f : t > 0.999f ? 0.999f : t);
}

// Leave out the points that no face uses, and keep the order of the others.
static void drop_unused(mesh_data *mesh)
{
    const uint32_t points = mesh->tables[POINTS].count;
    uint32_t *names = work(points, sizeof(*names)), *corner = mesh->tables[FACES].data, used = 0;
    const size_t corners = (size_t)mesh->tables[FACES].count * 3;
    for (size_t i = 0; i < corners; ++i) names[corner[i]] = 1;
    for (uint32_t i = 0; i < points; ++i) names[i] = names[i] ? used++ : NONE;
    for (size_t i = 0; i < corners; ++i) corner[i] = names[corner[i]];
    const uint8_t kinds[] = {POINTS, COLORS, NORMALS, JOINTS, WEIGHTS, UVS};
    for (size_t k = 0; k < sizeof(kinds); ++k) {
        table *rows = &mesh->tables[kinds[k]];
        if (!rows->count) continue;
        const size_t size = stride[kinds[k]];
        char *data = rows->data;
        // Runs of kept points move together.
        for (uint32_t i = 0; i < points;) {
            if (names[i] == NONE) {
                ++i;
                continue;
            }
            uint32_t end = i + 1;
            while (end < points && names[end] != NONE) ++end;
            if (names[i] != i) memmove(data + names[i] * size, data + i * size, (end - i) * size);
            i = end;
        }
        rows->count = used;
    }
    slider_move *moves = mesh->tables[MOVES].data;
    uint32_t left = 0;
    for (uint32_t i = 0; i < mesh->tables[MOVES].count; ++i) {
        if (names[moves[i].point] == NONE) continue;
        moves[left] = moves[i];
        moves[left++].point = names[moves[i].point];
    }
    mesh->tables[MOVES].count = left;
    free(names);
}

RECS_API void recs_mesh_cut(mesh_data *mesh, const table *keep)
{
    check(mesh);
    const uint32_t points = mesh->tables[POINTS].count, faces = mesh->tables[FACES].count;
    if (keep->count != points) {
        char message[128];
        snprintf(message, sizeof(message), "mesh_cut needs one value per point: %u values for %u points", keep->count, points);
        wrong(message);
    }
    if (!points) return;
    cut_job job = {.mesh = mesh, .keep = keep->data};
    for (uint32_t i = 0; i < points; ++i)
        if (!isfinite(job.keep[i])) wrong("mesh_cut values must be finite");
    const uint32_t *face = mesh->tables[FACES].data;
    uint32_t crossed = 0;
    for (uint32_t i = 0; i < faces; ++i) {
        const int count = (job.keep[face[i * 3]] > 0) + (job.keep[face[i * 3 + 1]] > 0) + (job.keep[face[i * 3 + 2]] > 0);
        crossed += count == 1 || count == 2;
    }
    start_job(&job, crossed);
    // Faces are written over those already read: two new ones wait aside.
    uint32_t *corner = mesh->tables[FACES].data, written = 0, waiting = 0;
    uint32_t (*extra)[3] = work(crossed, sizeof(*extra));
    for (uint32_t i = 0; i < faces; ++i) {
        const uint32_t f[3] = {corner[i * 3], corner[i * 3 + 1], corner[i * 3 + 2]};
        const bool kept[3] = {job.keep[f[0]] > 0, job.keep[f[1]] > 0, job.keep[f[2]] > 0};
        const int count = kept[0] + kept[1] + kept[2];
        if (!count) continue;
        uint32_t *to = corner + (size_t)written++ * 3;
        if (count == 3) {
            memmove(to, f, sizeof(f));
            continue;
        }
        // The corner that is alone on its side comes first.
        const int alone = kept[0] != kept[1] && kept[0] != kept[2] ? 0 : kept[1] != kept[0] && kept[1] != kept[2] ? 1 : 2;
        const uint32_t a = f[alone], b = f[(alone + 1) % 3], c = f[(alone + 2) % 3];
        if (count == 1) {
            const uint32_t ab = cross_side(&job, a, b), ac = cross_side(&job, a, c);
            memcpy(to, (uint32_t[3]){a, ab, ac}, sizeof(f));
        } else {
            const uint32_t ba = cross_side(&job, b, a), ca = cross_side(&job, c, a);
            memcpy(to, (uint32_t[3]){ba, b, c}, sizeof(f));
            memcpy(extra[waiting++], (uint32_t[3]){ba, c, ca}, sizeof(f));
        }
    }
    mesh->tables[FACES].count = written;
    if (waiting) memcpy(extend(mesh, FACES, waiting), extra, (size_t)waiting * sizeof(*extra));
    free(extra);
    end_job(&job);
    drop_unused(mesh);
    mesh->changes |= EVERY_TABLE;
}

/* Refine. */

// Halves the sides that have an end in `near`. A face becomes three or four, so
// that neighbors always agree on the points of a side.
RECS_API void recs_mesh_refine(mesh_data *mesh, const table *near)
{
    check(mesh);
    const uint32_t points = mesh->tables[POINTS].count, faces = mesh->tables[FACES].count;
    if (near->count != points) {
        char message[128];
        snprintf(message, sizeof(message), "mesh_refine needs one value per point: %u values for %u points", near->count, points);
        wrong(message);
    }
    const uint8_t *close = near->data;
    const uint32_t *face = mesh->tables[FACES].data;
    uint32_t touched = 0;
    for (uint32_t i = 0; i < faces; ++i) touched += close[face[i * 3]] || close[face[i * 3 + 1]] || close[face[i * 3 + 2]];
    if (!touched) return;
    cut_job job = {.mesh = mesh};
    start_job(&job, touched);
    // The parts of a face stay together: neighbors in the table are neighbors in space.
    table made = {0};
    reserve(&made, (uint64_t)faces + (uint64_t)touched * 3, stride[FACES]);
    uint32_t(*to)[3] = made.data;
    for (uint32_t i = 0; i < faces; ++i) {
        const uint32_t *f = (const uint32_t *)mesh->tables[FACES].data + (size_t)i * 3;
        uint32_t middle[3];
        int count = 0, whole = 0;
        for (int k = 0; k < 3; ++k) {
            const uint32_t a = f[k], b = f[(k + 1) % 3];
            middle[k] = !close[a] && !close[b] ? NONE : a < b ? point_on_side(&job, a, b, 0.5f) : point_on_side(&job, b, a, 0.5f);
            if (middle[k] == NONE) whole = k;
            else ++count;
        }
        if (!count) {
            memcpy(to++, f, sizeof(*to));
        } else if (count == 3) {
            memcpy(to, (uint32_t[4][3]){{middle[0], middle[1], middle[2]}, {f[0], middle[0], middle[2]},
                                        {middle[0], f[1], middle[1]}, {middle[2], middle[1], f[2]}}, sizeof(*to) * 4);
            to += 4;
        } else {
            // One end is near: both sides that meet there are halved.
            const uint32_t a = f[(whole + 1) % 3], b = f[(whole + 2) % 3], c = f[whole];
            const uint32_t ab = middle[(whole + 1) % 3], bc = middle[(whole + 2) % 3];
            memcpy(to, (uint32_t[3][3]){{ab, b, bc}, {a, ab, bc}, {a, bc, c}}, sizeof(*to) * 3);
            to += 3;
        }
    }
    made.count = (uint32_t)(to - (uint32_t(*)[3])made.data);
    free(mesh->tables[FACES].data);
    mesh->tables[FACES] = made;
    end_job(&job);
    mesh->changes |= EVERY_TABLE;
}

/* Rims. */

// Each loop follows the sides that have one face only, in their direction.
RECS_API void recs_mesh_rims(const mesh_data *mesh, table *points, table *ends)
{
    check(mesh);
    points->count = ends->count = 0;
    const uint32_t count = mesh->tables[POINTS].count;
    if (!count) return;
    side_list sides = list_sides(mesh);
    bool *left = work(sides.first[count], sizeof(*left)); // open sides not walked yet
    for (uint32_t from = 0; from < count; ++from)
        for (uint32_t i = sides.first[from]; i < sides.first[from + 1]; ++i) left[i] = !has_side(&sides, sides.to[i], from);
    for (uint32_t from = 0; from < count; ++from)
        for (uint32_t i = sides.first[from]; i < sides.first[from + 1]; ++i) {
            uint32_t at = from, side = i;
            const uint32_t start = points->count;
            while (side != NONE && left[side]) {
                left[side] = false;
                reserve(points, (uint64_t)points->count + 1, sizeof(uint32_t));
                ((uint32_t *)points->data)[points->count++] = at;
                at = sides.to[side];
                side = NONE;
                for (uint32_t k = sides.first[at]; k < sides.first[at + 1] && at != from; ++k)
                    if (left[k]) {
                        side = k;
                        break;
                    }
            }
            if (points->count == start) continue;
            reserve(ends, (uint64_t)ends->count + 1, sizeof(uint32_t));
            ((uint32_t *)ends->data)[ends->count++] = points->count;
        }
    free(left);
    free_sides(sides);
}

/* Relax. */

typedef struct {
    const uint32_t *first, *near;
    const mesh_floor *floor;
    const eng_vec *from;
    eng_vec *to;
} relax_job;

static void relax_points(uint32_t begin, uint32_t end, void *context)
{
    const relax_job *job = context;
    for (uint32_t i = begin; i < end; ++i) {
        const uint32_t first = job->first[i], last = job->first[i + 1];
        eng_vec p = job->from[i];
        if (first != last) {
            eng_vec sum = {0, 0, 0};
            for (uint32_t k = first; k < last; ++k) sum = add(sum, job->from[job->near[k]]);
            p = mix(p, scaled(sum, 1 / (float)(last - first)), 0.6f);
        }
        if (job->floor) {
            const mesh_floor *floor = &job->floor[i];
            const float depth = dot(sub(p, floor->position), floor->normal);
            if (depth < floor->height) p = add(p, scaled(floor->normal, floor->height - depth));
        }
        job->to[i] = p;
    }
}

RECS_API void recs_mesh_relax(mesh_data *mesh, const table *floor, uint32_t rounds)
{
    check(mesh);
    const uint32_t points = mesh->tables[POINTS].count;
    if (floor->count && floor->count != points) {
        char message[128];
        snprintf(message, sizeof(message), "mesh_relax needs one floor per point, or none: %u for %u points", floor->count, points);
        wrong(message);
    }
    const mesh_floor *floors = floor->count ? floor->data : NULL;
    for (uint32_t i = 0; i < floor->count; ++i)
        if (!finite_vec(floors[i].position) || !finite_vec(floors[i].normal) || !isfinite(floors[i].height))
            wrong("mesh_relax floors must be finite");
    if (!points || !rounds) return;
    side_list sides = list_sides(mesh);
    // An inner point has one side to each neighbor. A rim follows itself only.
    uint32_t *open = work(points, sizeof(uint32_t)), *first = work((size_t)points + 1, sizeof(uint32_t));
    for (uint32_t from = 0; from < points; ++from)
        for (uint32_t i = sides.first[from]; i < sides.first[from + 1]; ++i)
            if (!has_side(&sides, sides.to[i], from)) {
                ++open[from];
                ++open[sides.to[i]];
            }
    for (uint32_t i = 0; i < points; ++i) first[i + 1] = first[i] + (open[i] ? open[i] : sides.first[i + 1] - sides.first[i]);
    uint32_t *near = work(first[points], sizeof(uint32_t)), *filled = work(points, sizeof(uint32_t));
    for (uint32_t from = 0; from < points; ++from)
        for (uint32_t i = sides.first[from]; i < sides.first[from + 1]; ++i) {
            const uint32_t to = sides.to[i];
            if (!open[from]) near[first[from] + filled[from]++] = to;
            if (!open[from] || !open[to] || has_side(&sides, to, from)) continue;
            near[first[from] + filled[from]++] = to;
            near[first[to] + filled[to]++] = from;
        }
    eng_vec *spare = work(points, sizeof(*spare)), *own = mesh->tables[POINTS].data;
    relax_job job = {first, near, floors, own, spare};
    for (uint32_t round = 0; round < rounds; ++round) {
        recs_parallel_range(relax_points, 0, points, GRAIN, &job);
        eng_vec *last = job.to;
        job.to = (eng_vec *)job.from;
        job.from = last;
    }
    if (job.from != own) memcpy(own, job.from, (size_t)points * sizeof(*own));
    if (mesh->tables[NORMALS].count) face_normals(mesh, own, mesh->tables[NORMALS].data);
    free(spare);
    free(filled);
    free(near);
    free(first);
    free(open);
    free_sides(sides);
    mesh->changes |= EVERY_TABLE;
}

/* Join. */

RECS_API void recs_mesh_append(mesh_data *mesh, const mesh_data *other)
{
    check(mesh);
    check(other);
    const uint32_t before = mesh->tables[POINTS].count, more = other->tables[POINTS].count;
    if (!more) return;
    if ((uint64_t)before + more > UINT32_MAX) wrong("a MeshData has too many points");
    for (int i = 0; i < PER_POINT; ++i)
        if (other->tables[per_point[i]].count) fill(mesh, per_point[i]);
    mesh_data rest = *other;
    // The tables that only the first shape has: made aside, then copied.
    bool made[TABLES] = {0};
    for (int i = 0; i < PER_POINT; ++i) {
        const int kind = per_point[i];
        if (!mesh->tables[kind].count || rest.tables[kind].count) continue;
        rest.tables[kind] = (table){0};
        fill(&rest, kind);
        made[kind] = true;
    }
    for (int kind = 0; kind < TABLES; ++kind) {
        const uint32_t count = rest.tables[kind].count;
        // Both shapes follow the bones of the first one that has some.
        if (!count || (kind == BONES && mesh->tables[BONES].count)) continue;
        void *to = extend(mesh, kind, count);
        memcpy(to, rest.tables[kind].data, (size_t)count * stride[kind]);
        if (kind == FACES)
            for (size_t i = 0; i < (size_t)count * 3; ++i) ((uint32_t *)to)[i] += before;
        if (kind == MOVES)
            for (uint32_t i = 0; i < count; ++i) ((slider_move *)to)[i].point += before;
        if (made[kind]) free(rest.tables[kind].data);
    }
    mesh->changes |= EVERY_TABLE;
}

/* Tubes. */

RECS_API void recs_mesh_tube(mesh_data *mesh, const table *path, bool closed)
{
    check(mesh);
    const tube_stop *stops = path->data;
    const uint32_t count = path->count;
    if (count < 2) return;
    bool follows = mesh->tables[JOINTS].count;
    for (uint32_t i = 0; i < count; ++i) {
        const tube_stop *s = &stops[i];
        if (!finite_vec(s->on.position) || !finite_vec(s->on.normal) || !isfinite(s->width) || !isfinite(s->thick))
            wrong("mesh_tube stops must be finite");
        for (int k = 0; k < 4; ++k) follows |= s->on.weights.at[k] > 0;
    }
    if ((uint64_t)mesh->tables[POINTS].count + (uint64_t)count * ROUND > UINT32_MAX) wrong("a MeshData has too many points");
    fill(mesh, COLORS);
    fill(mesh, UVS);
    if (follows) {
        fill(mesh, JOINTS);
        fill(mesh, WEIGHTS);
    }
    const bool normals = mesh->tables[NORMALS].count;
    const uint32_t base = mesh->tables[POINTS].count, points = count * ROUND;
    eng_vec *at = extend(mesh, POINTS, points), *out = normals ? extend(mesh, NORMALS, points) : NULL;
    rgb *colors = extend(mesh, COLORS, points);
    mesh_uv *uvs = extend(mesh, UVS, points);
    four_joints *joints = follows ? extend(mesh, JOINTS, points) : NULL;
    four_weights *weights = joints ? extend(mesh, WEIGHTS, points) : NULL;
    static const float turns[ROUND][2] = {{1, 0}, {0.70710678f, 0.70710678f}, {0, 1}, {-0.70710678f, 0.70710678f},
        {-1, 0}, {-0.70710678f, -0.70710678f}, {0, -1}, {0.70710678f, -0.70710678f}};
    eng_vec across = {1, 0, 0};
    for (uint32_t i = 0; i < count; ++i) {
        const tube_stop *s = &stops[i];
        const uint32_t a = i ? i - 1 : closed ? count - 1 : 0, b = i + 1 < count ? i + 1 : closed ? 0 : i;
        across = unit(eng_cross(s->on.normal, sub(stops[b].on.position, stops[a].on.position)), across);
        for (uint32_t k = 0; k < ROUND; ++k) {
            const uint32_t to = i * ROUND + k;
            at[to] = add(s->on.position, add(scaled(across, s->width * turns[k][0]), scaled(s->on.normal, s->thick * turns[k][1])));
            if (out)
                out[to] = unit(add(scaled(across, s->thick * turns[k][0]), scaled(s->on.normal, s->width * turns[k][1])), s->on.normal);
            colors[to] = s->on.color;
            uvs[to] = s->on.uv;
            if (joints) {
                joints[to] = s->on.joints;
                weights[to] = s->on.weights;
            }
        }
    }
    const uint32_t rings = closed ? count : count - 1;
    if ((uint64_t)mesh->tables[FACES].count + (uint64_t)rings * ROUND * 2 + ROUND * 2 > UINT32_MAX)
        wrong("a MeshData has too many faces");
    uint32_t *face = extend(mesh, FACES, rings * ROUND * 2 + (closed ? 0 : (ROUND - 2) * 2));
    for (uint32_t i = 0; i < rings; ++i) {
        const uint32_t here = base + i * ROUND, there = base + (i + 1) % count * ROUND;
        for (uint32_t k = 0; k < ROUND; ++k, face += 6) {
            const uint32_t l = (k + 1) % ROUND;
            memcpy(face, (uint32_t[6]){here + k, here + l, there + k, here + l, there + l, there + k}, 6 * sizeof(uint32_t));
        }
    }
    if (!closed)
        for (uint32_t k = 1; k + 1 < ROUND; ++k, face += 6) {
            const uint32_t last = base + (count - 1) * ROUND;
            memcpy(face, (uint32_t[6]){base, base + k + 1, base + k, last, last + k, last + k + 1}, 6 * sizeof(uint32_t));
        }
    mesh->changes |= EVERY_TABLE;
}

/* Points. */

RECS_API void recs_mesh_point(const mesh_data *mesh, uint32_t point, mesh_point *out)
{
    if (point >= mesh->tables[POINTS].count) {
        char message[96];
        snprintf(message, sizeof(message), "mesh_point asks for point %u of %u", point, mesh->tables[POINTS].count);
        wrong(message);
    }
    *out = (mesh_point){.color = {255, 255, 255}, .weights = {{0}}};
    out->position = ((const eng_vec *)mesh->tables[POINTS].data)[point];
    if (point < mesh->tables[NORMALS].count) out->normal = ((const eng_vec *)mesh->tables[NORMALS].data)[point];
    if (point < mesh->tables[COLORS].count) out->color = ((const rgb *)mesh->tables[COLORS].data)[point];
    if (point < mesh->tables[UVS].count) out->uv = ((const mesh_uv *)mesh->tables[UVS].data)[point];
    if (point < mesh->tables[JOINTS].count) out->joints = ((const four_joints *)mesh->tables[JOINTS].data)[point];
    if (point < mesh->tables[WEIGHTS].count) out->weights = ((const four_weights *)mesh->tables[WEIGHTS].data)[point];
}

// A place of a face, given in the axes of the mesh. The nearest corner gives
// the bones.
RECS_API void recs_mesh_at(const mesh_data *mesh, uint32_t face, float x, float y, float z, mesh_point *out)
{
    if (face >= mesh->tables[FACES].count) wrong("mesh_at asks for a missing face");
    const uint32_t *corner = (const uint32_t *)mesh->tables[FACES].data + (size_t)face * 3;
    mesh_point ends[3];
    for (int k = 0; k < 3; ++k) recs_mesh_point(mesh, corner[k], &ends[k]);
    const eng_vec p = {x, y, z}, u = sub(ends[1].position, ends[0].position), v = sub(ends[2].position, ends[0].position);
    const eng_vec n = eng_cross(u, v), w = sub(p, ends[0].position);
    const float area = dot(n, n);
    float shares[3] = {1, 0, 0};
    if (area > 0) {
        shares[1] = dot(eng_cross(w, v), n) / area;
        shares[2] = dot(eng_cross(u, w), n) / area;
        shares[0] = 1 - shares[1] - shares[2];
    }
    int near = 0;
    for (int k = 1; k < 3; ++k) near = shares[k] > shares[near] ? k : near;
    *out = ends[near];
    out->position = p;
    eng_vec normal = {0, 0, 0};
    float color[3] = {0}, uv[2] = {0};
    for (int k = 0; k < 3; ++k) {
        normal = add(normal, scaled(ends[k].normal, shares[k]));
        color[0] += ends[k].color.r * shares[k];
        color[1] += ends[k].color.g * shares[k];
        color[2] += ends[k].color.b * shares[k];
        uv[0] += ends[k].uv.u * shares[k];
        uv[1] += ends[k].uv.v * shares[k];
    }
    for (int k = 0; k < 3; ++k) color[k] = color[k] < 0 ? 0 : color[k] > 255 ? 255 : color[k];
    out->normal = unit(normal, unit(n, (eng_vec){0, 1, 0}));
    out->color = (rgb){(uint8_t)(color[0] + 0.5f), (uint8_t)(color[1] + 0.5f), (uint8_t)(color[2] + 0.5f)};
    out->uv = (mesh_uv){uv[0], uv[1]};
}

/* Bake. */

typedef struct { float at[12]; } matrix;

static matrix pose_matrix(eng_pose pose)
{
    float r[16];
    eng_rotation_matrix(pose.rotation, r);
    const eng_vec k = pose.scale, p = pose.position;
    return (matrix){{r[0]*k.x, r[4]*k.y, r[8]*k.z, p.x, r[1]*k.x, r[5]*k.y, r[9]*k.z, p.y,
                     r[2]*k.x, r[6]*k.y, r[10]*k.z, p.z}};
}

static eng_vec apply(const matrix *m, eng_vec p)
{
    const float *a = m->at;
    return (eng_vec){a[0]*p.x + a[1]*p.y + a[2]*p.z + a[3], a[4]*p.x + a[5]*p.y + a[6]*p.z + a[7],
                     a[8]*p.x + a[9]*p.y + a[10]*p.z + a[11]};
}

// From the axes of the rest shape to those of a bone, then to its new place.
static matrix bend_matrix(eng_pose rest, eng_pose pose)
{
    const matrix a = pose_matrix(rest), b = pose_matrix(pose);
    double c[9];
    for (int i = 0; i < 3; ++i)
        for (int j = 0; j < 3; ++j) {
            const int p = (j + 1) % 3, q = (j + 2) % 3, r = (i + 1) % 3, s = (i + 2) % 3;
            c[i*3 + j] = (double)a.at[p*4 + r] * a.at[q*4 + s] - (double)a.at[p*4 + s] * a.at[q*4 + r];
        }
    const double det = a.at[0]*c[0] + a.at[1]*c[3] + a.at[2]*c[6];
    if (!isnormal(det)) wrong("a MeshData bone has no size at rest");
    matrix back, out;
    for (int i = 0; i < 3; ++i) {
        for (int j = 0; j < 3; ++j) back.at[i*4 + j] = (float)(c[i*3 + j] / det);
        back.at[i*4 + 3] = (float)(-(c[i*3]*a.at[3] + c[i*3 + 1]*a.at[7] + c[i*3 + 2]*a.at[11]) / det);
    }
    for (int row = 0; row < 3; ++row)
        for (int k = 0; k < 4; ++k)
            out.at[row*4 + k] = b.at[row*4]*back.at[k] + b.at[row*4 + 1]*back.at[4 + k] + b.at[row*4 + 2]*back.at[8 + k]
                + (k == 3 ? b.at[row*4 + 3] : 0);
    return out;
}

typedef struct {
    eng_vec *points, *normals;
    const four_joints *joints;
    const four_weights *weights;
    const matrix *matrices;
} bake_job;

static void bake_points(uint32_t begin, uint32_t end, void *context)
{
    const bake_job *job = context;
    for (uint32_t i = begin; i < end; ++i) {
        matrix m = {{0}};
        float total = 0;
        for (int k = 0; k < 4; ++k) {
            const float weight = job->weights[i].at[k];
            if (!(weight > 0)) continue;
            for (int e = 0; e < 12; ++e) m.at[e] += weight * job->matrices[job->joints[i].at[k]].at[e];
            total += weight;
        }
        if (!(total > 0)) continue;
        job->points[i] = scaled(apply(&m, job->points[i]), 1 / total);
        if (!job->normals) continue;
        const float *a = m.at;
        const eng_vec x = {a[0], a[1], a[2]}, y = {a[4], a[5], a[6]}, z = {a[8], a[9], a[10]}, n = job->normals[i];
        job->normals[i] = unit((eng_vec){dot(eng_cross(y, z), n), dot(eng_cross(z, x), n), dot(eng_cross(x, y), n)}, n);
    }
}

// The same formula as `shaders/deform.comp`. The bones rest where the pose puts
// them, and the sliders are part of the shape.
RECS_API void recs_mesh_bake(mesh_data *mesh, const table *bones, const table *sliders)
{
    check(mesh);
    const uint32_t points = mesh->tables[POINTS].count, count = mesh->tables[BONES].count;
    eng_vec *at = mesh->tables[POINTS].data, *normals = mesh->tables[NORMALS].count ? mesh->tables[NORMALS].data : NULL;
    const float *slider = sliders->data;
    for (uint32_t i = 0; i < sliders->count; ++i)
        if (!isfinite(slider[i])) wrong("MeshPose sliders must be finite");
    if (sliders->count && mesh->tables[MOVES].count) {
        const slider_move *moves = mesh->tables[MOVES].data;
        eng_vec *before = normals ? work(points, sizeof(*before)) : NULL, *after = normals ? work(points, sizeof(*after)) : NULL;
        if (normals) face_normals(mesh, at, before);
        for (uint32_t i = 0; i < mesh->tables[MOVES].count; ++i)
            if (moves[i].slider < sliders->count)
                at[moves[i].point] = add(at[moves[i].point], scaled(moves[i].move, slider[moves[i].slider]));
        if (normals) {
            face_normals(mesh, at, after);
            for (uint32_t i = 0; i < points; ++i) normals[i] = unit(add(normals[i], sub(after[i], before[i])), after[i]);
        }
        free(before);
        free(after);
        mesh->tables[MOVES].count = 0;
    }
    if (bones->count && count && mesh->tables[JOINTS].count) {
        if (bones->count != count) {
            char message[96];
            snprintf(message, sizeof(message), "a MeshPose has %u bones for %u in its MeshData", bones->count, count);
            wrong(message);
        }
        const eng_pose *pose = bones->data;
        mesh_bone *bone = mesh->tables[BONES].data;
        eng_pose *rests = work(count, sizeof(*rests)), *poses = work(count, sizeof(*poses));
        matrix *matrices = work(count, sizeof(*matrices));
        for (uint32_t i = 0; i < count; ++i) {
            const uint32_t parent = bone[i].parent;
            if (parent != NONE && parent >= i) wrong("a MeshData bone comes before its parent");
            rests[i] = parent == NONE ? bone[i].rest : eng_compose(rests[parent], bone[i].rest);
            poses[i] = parent == NONE ? pose[i] : eng_compose(poses[parent], pose[i]);
            matrices[i] = bend_matrix(rests[i], poses[i]);
        }
        for (uint32_t i = 0; i < count; ++i) bone[i].rest = pose[i];
        const four_joints *joints = mesh->tables[JOINTS].data;
        const four_weights *weights = mesh->tables[WEIGHTS].data;
        for (uint32_t i = 0; i < points; ++i)
            for (int k = 0; k < 4; ++k)
                if (weights[i].at[k] > 0 && joints[i].at[k] >= count) wrong("a MeshData joint names a missing bone");
        bake_job job = {at, normals, joints, weights, matrices};
        recs_parallel_range(bake_points, 0, points, GRAIN, &job);
        free(matrices);
        free(poses);
        free(rests);
    }
    mesh->changes |= EVERY_TABLE;
}
