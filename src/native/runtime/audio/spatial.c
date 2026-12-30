// Sounds placed in the world, heard from the listener.
#include "audio.h"
#include <math.h>
#include <stddef.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "engine/math.c"

static void eng_error(const char *message)
{
    fprintf(stderr, "RECS audio: %s\n", message);
    exit(EXIT_FAILURE);
}

#include "engine/pose.h"

typedef struct { uint32_t clip; bool loop; float gain_db; } spatial_sound;
typedef struct {
    eng_pose local;
    spatial_sound sound;
    uint64_t parent;
    bool posed, source, listener;
} spatial_input;

typedef struct {
    uint64_t id;
    uint32_t parent, child, next, prev;
    uint32_t emitter, audible, listener;
    bool dirty, queued;
    spatial_input input;
    eng_pose world;
    audio_target target;
    float score;
} spatial_node;

typedef struct { uint32_t *items; size_t count, capacity; } spatial_list;
typedef struct { uint64_t id; bool discover, restart; } spatial_notice;

static spatial_node *nodes;
static size_t node_capacity;
static spatial_list emitters, audible, listeners, roots, changed;
static spatial_notice *notices;
static size_t notice_count, notice_capacity;
static pthread_mutex_t notice_lock = PTHREAD_MUTEX_INITIALIZER;
static uint64_t selected_listener, expires = UINT64_MAX;
static audio_target published[AUDIO_VOICES];
static unsigned published_count;
static bool requested;
static uint64_t revision;

static void *spatial_reserve(void *old, size_t *capacity, size_t needed, size_t stride)
{
    if (needed <= *capacity) return old;
    size_t size = *capacity ? *capacity * 2 : 32;
    if (size < needed) size = needed;
    if (size > SIZE_MAX / stride) eng_error("audio scene is too large");
    void *result = realloc(old, size * stride);
    if (!result) eng_error("cannot allocate audio scene");
    *capacity = size;
    return result;
}

static void push(spatial_list *list, uint32_t slot)
{
    list->items = spatial_reserve(list->items, &list->capacity, list->count + 1, sizeof(slot));
    list->items[list->count++] = slot;
}

static void membership(spatial_list *list, size_t offset, uint32_t slot, bool present)
{
    uint32_t *index = (uint32_t *)((char *)&nodes[slot] + offset);
    if (present && !*index) {
        push(list, slot);
        *index = list->count;
    } else if (!present && *index) {
        const uint32_t replacement = list->items[--list->count];
        list->items[*index - 1] = replacement;
        *(uint32_t *)((char *)&nodes[replacement] + offset) = *index;
        *index = 0;
    }
}

#define MEMBERSHIP(list, field, slot, present) membership(&(list), offsetof(spatial_node, field), slot, present)

static spatial_node *node_at(uint32_t slot)
{
    size_t before = node_capacity;
    nodes = spatial_reserve(nodes, &node_capacity, (size_t)slot + 1, sizeof(*nodes));
    if (node_capacity != before)
        memset(nodes + before, 0, (node_capacity - before) * sizeof(*nodes));
    return &nodes[slot];
}

static bool known(uint64_t id)
{
    uint32_t slot = id;
    return slot < node_capacity && nodes[slot].id == id;
}

void recs_spatial_touch(uint64_t id, bool discover, bool restart)
{
    if (!id || (!discover && !known(id))) return;
    pthread_mutex_lock(&notice_lock);
    notices = spatial_reserve(notices, &notice_capacity, notice_count + 1, sizeof(*notices));
    notices[notice_count++] = (spatial_notice){id, discover, restart};
    pthread_mutex_unlock(&notice_lock);
}

void recs_spatial_read(spatial_input *out, const eng_pose *pose, const spatial_sound *sound,
                       bool listener, uint64_t parent)
{
    *out = (spatial_input){.parent = parent, .posed = pose != NULL,
                           .source = sound != NULL, .listener = listener};
    if (pose) out->local = *pose;
    if (sound) out->sound = *sound;
}

static void relink(uint32_t slot, uint32_t parent)
{
    spatial_node *node = &nodes[slot];
    if (node->parent == parent) return;
    if (node->prev) nodes[node->prev - 1].next = node->next;
    else if (node->parent) nodes[node->parent - 1].child = node->next;
    if (node->next) nodes[node->next - 1].prev = node->prev;
    node->prev = node->next = 0;
    node->parent = parent;
    if (parent) {
        spatial_node *owner = &nodes[parent - 1];
        node->next = owner->child;
        if (node->next) nodes[node->next - 1].prev = slot + 1;
        owner->child = slot + 1;
    }
}

static void dirty_pose(uint32_t slot)
{
    if (nodes[slot].dirty) return;
    nodes[slot].dirty = true;
    push(&roots, slot);
}

static void dirty_gain(uint32_t slot)
{
    if (nodes[slot].queued) return;
    nodes[slot].queued = true;
    push(&changed, slot);
}

typedef void (*spatial_read)(uint64_t, spatial_input *);

static void refresh(spatial_read read, uint64_t id, bool restart, uint64_t now)
{
    const uint32_t slot = id;
    spatial_node *node = node_at(slot);
    const bool reused = node->id != id;
    if (reused) {
        relink(slot, 0);
        while (nodes[slot].child) {
            uint32_t child = nodes[slot].child - 1;
            relink(child, 0);
            dirty_pose(child);
        }
        node->id = id;
    }

    spatial_input next;
    read(id, &next);
    if (next.parent && !known(next.parent)) {
        refresh(read, next.parent, false, now);
        node = &nodes[slot];
    }
    const uint32_t parent = next.parent ? (uint32_t)next.parent + 1 : 0;
    const spatial_input before = node->input;
    const bool source = next.posed && next.source;
    const bool listener = next.posed && next.listener;
    const bool new_playback = restart || reused || !node->emitter ||
        next.sound.clip != before.sound.clip || next.sound.loop != before.sound.loop;
    if (source && new_playback)
        node->target = (audio_target){.entity = id, .start = now, .clip = next.sound.clip,
                                      .loop = next.sound.loop, .revision = ++revision};
    if (node->emitter || source) {
        if (source != (node->emitter != 0) || new_playback || next.sound.gain_db != before.sound.gain_db)
            dirty_gain(slot);
        MEMBERSHIP(emitters, emitter, slot, source);
    }
    MEMBERSHIP(listeners, listener, slot, listener);
    if (reused || node->parent != parent || before.posed != next.posed ||
        (next.posed && memcmp(&before.local, &next.local, sizeof(eng_pose))))
        dirty_pose(slot);
    relink(slot, parent);
    node->input = next;

    // Unlinking a destroyed entity removes its ChildOf edges. Refresh the
    // old children even when the new ECS graph cannot enumerate those edges.
    if (!next.posed && restart) {
        uint32_t child = node->child;
        while (child) {
            uint32_t following = nodes[child - 1].next;
            refresh(read, nodes[child - 1].id, false, now);
            child = following;
        }
    }
}

static void propagate(void)
{
    for (size_t i = 0; i < roots.count; ++i) {
        const uint32_t root = roots.items[i];
        if (!nodes[root].dirty) continue;
        uint32_t parent = nodes[root].parent;
        while (parent && !nodes[parent - 1].dirty) parent = nodes[parent - 1].parent;
        if (parent) continue;

        uint32_t slot = root;
        for (;;) {
            spatial_node *node = &nodes[slot];
            const eng_pose identity = {{0, 0, 0}, {0, 0, 0, 1}, {1, 1, 1}};
            const eng_pose local = node->input.posed ? node->input.local : identity;
            const eng_pose world = node->parent ? eng_compose(nodes[node->parent - 1].world, local) : local;
            if (node->emitter && memcmp(&node->world, &world, sizeof(world)))
                dirty_gain(slot);
            node->world = world;
            node->dirty = false;
            if (node->child) {
                slot = node->child - 1;
                continue;
            }
            while (slot != root && !nodes[slot].next) slot = nodes[slot].parent - 1;
            if (slot == root) break;
            slot = nodes[slot].next - 1;
        }
    }
    roots.count = 0;
}

static bool gains(uint32_t slot, const eng_pose *listener, eng_vec right)
{
    spatial_node *node = &nodes[slot];
    float volume = 0, pan = 0;
    if (node->emitter && listener) {
        const eng_vec p = node->world.position, l = listener->position;
        const eng_vec delta = {p.x - l.x, p.y - l.y, p.z - l.z};
        const float distance = sqrtf(delta.x * delta.x + delta.y * delta.y + delta.z * delta.z);
        if (distance < 30) {
            const float db = node->input.sound.gain_db;
            const float gain = isfinite(db) ? powf(10, fminf(db, 120) * 0.05f) : 0;
            volume = gain * fminf(1, (30 - distance) / 29);
            if (distance > 0) {
                const float along = (delta.x * right.x + delta.y * right.y + delta.z * right.z) / distance;
                pan = fminf(1, fmaxf(-1, along));
            }
        }
    }
    node->score = volume;
    node->target.left = volume * sqrtf(0.5f * (1 - pan));
    node->target.right = volume * sqrtf(0.5f * (1 + pan));
    MEMBERSHIP(audible, audible, slot, volume > 0);
    return node->emitter != 0;
}

static bool louder(uint32_t a, uint32_t b)
{
    return nodes[a].score > nodes[b].score ||
          (nodes[a].score == nodes[b].score && nodes[a].id < nodes[b].id);
}

static void select_voices(uint64_t now)
{
    uint32_t best[AUDIO_VOICES];
    unsigned count = 0;
    for (size_t i = 0; i < audible.count; ++i) {
        const uint32_t slot = audible.items[i];
        const audio_target *target = &nodes[slot].target;
        if (!target->loop && now - target->start >= recs_audio_clips[target->clip].frames) continue;
        unsigned rank = count;
        if (rank == AUDIO_VOICES) {
            if (!louder(slot, best[rank - 1])) continue;
            --rank;
        } else {
            ++count;
        }
        while (rank && louder(slot, best[rank - 1])) {
            best[rank] = best[rank - 1];
            --rank;
        }
        best[rank] = slot;
    }
    audio_target targets[AUDIO_VOICES];
    bool difference = count != published_count;
    expires = UINT64_MAX;
    for (unsigned i = 0; i < count; ++i) {
        const audio_target target = nodes[best[i]].target;
        targets[i] = target;
        const audio_target previous = published[i];
        difference |= target.entity != previous.entity || target.start != previous.start ||
            target.revision != previous.revision ||
            target.left != previous.left || target.right != previous.right;
        if (!target.loop) {
            const uint64_t end = target.start + recs_audio_clips[target.clip].frames;
            if (end < expires) expires = end;
        }
    }
    if (difference || (!requested && emitters.count)) {
        recs_audio_snapshot(targets, count);
        memcpy(published, targets, count * sizeof(*targets));
        published_count = count;
        requested = true;
    }
}

uint64_t recs_spatial_sync(spatial_read read)
{
    const uint64_t now = recs_audio_clock();
    if (!notice_count && now < expires) return 0;
    const bool dirty = notice_count != 0;
    static eng_pose listener_pose;
    for (size_t i = 0; i < notice_count; ++i) {
        const spatial_notice event = notices[i];
        if (event.discover || known(event.id))
            refresh(read, event.id, event.restart, now);
    }
    notice_count = 0;
    propagate();
    uint64_t chosen = 0;
    if (dirty) {
        for (size_t i = 0; i < listeners.count; ++i) {
            uint64_t id = nodes[listeners.items[i]].id;
            if (!chosen || id < chosen) chosen = id;
        }
    } else {
        chosen = selected_listener;
    }
    const eng_pose *pose = chosen ? &nodes[(uint32_t)chosen].world : NULL;
    const bool moved = chosen != selected_listener || (pose && memcmp(pose, &listener_pose, sizeof(*pose)));
    selected_listener = chosen;
    eng_vec right = {1, 0, 0};
    if (pose && (moved || changed.count)) {
        float matrix[16];
        eng_rotation_matrix(pose->rotation, matrix);
        right = (eng_vec){matrix[0], matrix[1], matrix[2]};
        listener_pose = *pose;
    }
    const spatial_list *updates = moved ? &emitters : &changed;
    uint64_t updates_count = 0;
    for (size_t i = 0; i < updates->count; ++i)
        updates_count += gains(updates->items[i], pose, right);
    for (size_t i = 0; i < changed.count; ++i) {
        const uint32_t slot = changed.items[i];
        nodes[slot].queued = false;
        if (moved && !nodes[slot].emitter) gains(slot, pose, right);
    }
    if (moved || changed.count || now >= expires)
        select_voices(now);
    changed.count = 0;
    return updates_count;
}

void recs_spatial_shutdown(void)
{
    free(nodes);
    free(notices);
    free(emitters.items);
    free(audible.items);
    free(listeners.items);
    free(roots.items);
    free(changed.items);
}
