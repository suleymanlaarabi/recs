// Unit of the saved values: slots, pages and the writer thread.
#define _GNU_SOURCE
#include "toml.h"
#include <ctype.h>
#include <errno.h>
#include <dirent.h>
#include <fcntl.h>
#include <math.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

enum { SETTINGS, PROFILE, SAVE };
enum { CREATED = 1, LOADED, COMPLETED, CLOSED, UNSAVED, INVALID, IO_ERROR, EXISTS, MISSING, RESTORED = 12, COPIED };
enum { LIMIT = 16 * 1024 * 1024, PATH_SIZE = 4096 };
typedef struct {
    const char *data;
    size_t length;
    size_t *refs;
} String;
typedef struct {
    void *base;
    uint32_t count, capacity;
} Buffer;
typedef struct {
    void *data;
    size_t size;
} Bytes;
typedef struct {
    unsigned scope;
    const char *key, *type;
    void *address;
    size_t stride;
    bool buffer;
    double lo, hi;
    Bytes initial;
} Field;
typedef struct {
    uint32_t *op;
    String *arg, *slot;
    bool *active, *dirty;
    uint64_t *interval;
    uint32_t *result;
    String *profile;
    uint32_t *profile_op;
    String *profile_arg;
    uint32_t *profile_result, *settings_op;
    bool *editing;
    unsigned *save_count, *profile_count;
    bool *saving;
    float *progress;
    bool *ready, *profile_dirty, *settings_dirty;
    uint32_t *step;
    unsigned *undo_count, *redo_count;
} API;

static API api;
static Field *fields;
static Field **world;
static unsigned world_count;
static int address_order(const void *a, const void *b)
{
    uintptr_t x = (uintptr_t)(*(Field *const *)a)->address;
    uintptr_t y = (uintptr_t)(*(Field *const *)b)->address;
    return (x > y) - (x < y);
}
static unsigned count;
static unsigned scopes;
static _Atomic unsigned changes;
static uint64_t due[3];
static char config[PATH_SIZE], root[PATH_SIZE], profile[129] = "default", slot[129];
static int lock = -1;
static bool writable;

static uint64_t now(void)
{
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts.tv_sec * UINT64_C(1000000000) + ts.tv_nsec;
}
static void *alloc(size_t n)
{
    void *p = calloc(n ? n : 1, 1);
    if (!p) {
        perror("persist");
        abort();
    }
    return p;
}
static uint64_t integer(const void *p, size_t size);
#include "pages.c"
static Bytes copy_bytes(Bytes b)
{
    void *p = alloc(b.size);
    if (b.size)
        memcpy(p, b.data, b.size);
    return (Bytes){p, b.size};
}
static void string_set(String *s, const void *data, size_t size)
{
    size_t *p = alloc(sizeof(size_t) + size);
    *p = 1;
    if (size)
        memcpy(p + 1, data, size);
    if (s->refs && !--*s->refs)
        free(s->refs);
    *s = (String){(const char *)(p + 1), size, p};
}
// A saved prefab keeps the text of its components as bytes.
uint32_t recs_text_length(const String *s)
{
    return s->length;
}
uint8_t recs_text_byte(const String *s, uint32_t at)
{
    return s->data[at];
}
void recs_text_read(const Buffer *bytes, uint32_t from, uint32_t to, String *out)
{
    string_set(out, (const char *)bytes->base + from, to - from);
}
static Bytes view(Field *f)
{
    // The entity of a world field is gone.
    if (!f->address)
        return f->initial;
    if (f->buffer) {
        Buffer *b = f->address;
        return (Bytes){b->base, b->count * f->stride};
    }
    if (*f->type == 's') {
        String *s = f->address;
        return (Bytes){(void *)s->data, s->length};
    }
    return (Bytes){f->address, f->stride};
}
static const char *transfer(const char *type, const uint8_t *src, uint8_t *dst);
static void install(Field *f, Bytes b)
{
    if (!f->address)
        return;
    if (f->buffer) {
        Buffer *buf = f->address;
        free(buf->base);
        uint32_t n = b.size / f->stride;
        *buf = (Buffer){n ? copy_bytes(b).data : NULL, n, n};
    } else if (*f->type == 's')
        string_set(f->address, b.data, b.size);
    else if (*f->type == '{')
        // Leave the text and the buffers in the record: they are other fields.
        transfer(f->type, b.data, f->address);
    else
        memcpy(f->address, b.data, b.size);
}
static void reset(unsigned scope)
{
    forget_scope(scope);
    for (unsigned i = 0; i < count; i++)
        if (fields[i].scope == scope)
            install(fields + i, fields[i].initial);
}

void recs_persist_init(const char *game, unsigned n)
{
    fields = alloc(sizeof(Field) * n);
    images = alloc(sizeof(Image) * n);
    world = alloc(sizeof(Field *) * n);
    count = n;
    const char *home = getenv("HOME"), *cfg = getenv("XDG_CONFIG_HOME"),
               *data = getenv("XDG_DATA_HOME");
    if (!home)
        home = "";
    bool c = cfg && *cfg == '/', d = data && *data == '/';
    if ((!c || !d) && *home != '/')
        return;
    if (snprintf(root, sizeof root, "%s%s/%s", d ? data : home, d ? "" : "/.local/share", game) >=
        PATH_SIZE)
        return;
    if (snprintf(config, sizeof config, "%s%s/%s/settings.toml", c ? cfg : home,
                 c ? "" : "/.config", game) >= PATH_SIZE)
        return;
    writable = strlen(root) < PATH_SIZE - 350 && strlen(config) < PATH_SIZE - 16;
}
void recs_persist_field(unsigned index, unsigned scope, const char *key, void *address,
                        const char *type, uint64_t size, unsigned buffer, double lo, double hi)
{
    Field *f = fields + index;
    *f = (Field){scope, key, type, address, size, buffer, lo, hi, {0}};
    if (scope == SAVE && strchr(key, '@'))
        world[world_count++] = f;
    f->initial = copy_bytes(view(f));
    scopes |= 1u << scope;
}
static void protect(unsigned index, size_t offset, size_t length);
static void touch_step(unsigned index, size_t from, size_t length);
void recs_persist_mark(unsigned index, void *address, size_t length)
{
    if (index == UINT32_MAX) {
        uintptr_t a = (uintptr_t)address;
        unsigned lo = 0, hi = world_count;
        while (lo < hi) {
            unsigned mid = lo + (hi - lo) / 2;
            if ((uintptr_t)world[mid]->address + world[mid]->stride <= a)
                lo = mid + 1;
            else
                hi = mid;
        }
        for (unsigned i = lo; i < world_count && (uintptr_t)world[i]->address < a + length; i++)
            recs_persist_mark(world[i] - fields, NULL, SIZE_MAX);
        return;
    }
    Field *field = fields + index;
    size_t offset = 0;
    if (address && field->address) {
        void *base = field->buffer ? ((Buffer *)field->address)->base : field->address;
        offset = (uintptr_t)address - (uintptr_t)base;
        size_t size = field->buffer ? view(field).size : field->stride;
        if (offset >= size)
            return;
    }
    touch_step(index, offset, length);
    if (length) {
        changed_pages(index, offset, length);
        protect(index, offset, length);
    }
    unsigned mask = 1u << fields[index].scope;
    if (!(atomic_load_explicit(&changes, memory_order_relaxed) & mask))
        atomic_fetch_or_explicit(&changes, mask, memory_order_relaxed);
}

// Rows of world entities that structural commands can move. A row is a run of
// fields of one component.
typedef struct {
    uint64_t entity;
    void *(*find)(uint64_t);
    char *base;
    unsigned first, count;
    // A command can replace the component. Its content is compared then.
    bool replaced;
} Row;
static Row *rows;
static unsigned row_count;
static size_t *offsets;
static uint64_t *sums;
static uint64_t checksum(const void *p, size_t n);
static void settle(void);
static uint64_t field_sum(unsigned i)
{
    Bytes b = view(fields + i);
    return checksum(b.data, b.size);
}
void recs_persist_row(unsigned first, unsigned n, uint64_t entity, void *find, unsigned replaced)
{
    if (!rows) {
        rows = alloc(count * sizeof(Row));
        offsets = alloc(count * sizeof(size_t));
        sums = alloc(count * sizeof(uint64_t));
    }
    Row *row = rows + row_count++;
    *row = (Row){entity, (void *(*)(uint64_t))find, NULL, first, n, replaced};
    row->base = row->find(entity);
    for (unsigned i = first; i < first + n; i++) {
        offsets[i] = (uintptr_t)fields[i].address - (uintptr_t)row->base;
        if (replaced)
            sums[i] = field_sum(i);
    }
}
// Before structural commands: a snapshot in progress keeps the values of the
// rows that are about to move.
void recs_persist_settle(void) { settle(); }
// After them: find the rows again. A value that a command replaced or erased is
// a change, a row that only moved is not.
void recs_persist_moved(void)
{
    bool sorted = true;
    for (unsigned r = 0; r < row_count; r++) {
        Row *row = rows + r;
        char *base = row->find(row->entity);
        if (base == row->base)
            continue;
        bool present = row->base && base;
        row->base = base;
        sorted = false;
        for (unsigned i = row->first; i < row->first + row->count; i++) {
            fields[i].address = base ? base + offsets[i] : NULL;
            if (!present)
                recs_persist_mark(i, NULL, SIZE_MAX);
        }
    }
    if (!sorted)
        qsort(world, world_count, sizeof(Field *), address_order);
    for (unsigned r = 0; r < row_count; r++)
        for (unsigned i = rows[r].first; rows[r].replaced && i < rows[r].first + rows[r].count;
             i++) {
            uint64_t sum = field_sum(i);
            if (sum == sums[i])
                continue;
            sums[i] = sum;
            recs_persist_mark(i, NULL, SIZE_MAX);
        }
}

static bool identifier(String id, char *out)
{
    if (!id.length || id.length > 128 || id.data[0] == '.')
        return false;
    for (size_t i = 0; i < id.length; i++) {
        unsigned char c = id.data[i];
        if (!isalnum(c) && c != '_' && c != '-' && c != '.')
            return false;
    }
    memcpy(out, id.data, id.length);
    out[id.length] = 0;
    return true;
}
static void path_for(char *path, unsigned scope, const char *id)
{
    if (scope == SETTINGS)
        strcpy(path, config);
    if (scope == PROFILE)
        snprintf(path, PATH_SIZE, "%s/profiles/%s/profile.recs", root, id);
    if (scope == SAVE)
        snprintf(path, PATH_SIZE, "%s/profiles/%s/saves/%s.recs", root, profile, id);
}
static bool parents(const char *path)
{
    char dir[PATH_SIZE];
    strcpy(dir, path);
    for (char *p = dir + 1; *p; p++)
        if (*p == '/') {
            *p = 0;
            if (mkdir(dir, 0700) && errno != EEXIST)
                return false;
            *p = '/';
        }
    return true;
}
static bool install_file(const char *path, char *temp, int fd, bool ok)
{
    char backup[PATH_SIZE + 16];
    ok = ok && !fsync(fd);
    if (close(fd))
        ok = false;
    snprintf(backup, sizeof backup, "%s.bak", path);
    if (ok && !access(path, F_OK)) {
        if (unlink(backup) && errno != ENOENT)
            ok = false;
        if (ok && link(path, backup))
            ok = false;
    }
    if (!ok || rename(temp, path)) {
        unlink(temp);
        return false;
    }
    *strrchr(temp, '/') = 0;
    fd = open(temp, O_DIRECTORY | O_RDONLY);
    if (fd < 0)
        return false;
    ok = !fsync(fd);
    close(fd);
    return ok;
}

static bool publish(const char *path, Bytes bytes)
{
    char temp[PATH_SIZE + 16];
    if (!parents(path))
        return false;
    snprintf(temp, sizeof temp, "%s.tmp.XXXXXX", path);
    int fd = mkstemp(temp);
    if (fd < 0)
        return false;
    size_t offset = 0;
    while (offset < bytes.size) {
        ssize_t n = write(fd, (char *)bytes.data + offset, bytes.size - offset);
        if (n < 0 && errno == EINTR)
            continue;
        if (n <= 0)
            break;
        offset += n;
    }
    return install_file(path, temp, fd, offset == bytes.size);
}

#include "settings.c"
#include "binary.c"
#include "worker.c"
#include "catalog.c"
#include "steps.c"

static void catalog_path(char *path) { snprintf(path, PATH_SIZE, "%s/current", root); }
void recs_persist_start(uint32_t *op, String *arg, String *current, bool *active, bool *modified,
                        uint64_t *interval, uint32_t *result, String *player, uint32_t *profile_op,
                        String *profile_arg, uint32_t *profile_result, uint32_t *settings_op,
                        bool *editing, unsigned *save_count, unsigned *profile_count, bool *saving,
                        float *progress, bool *ready, bool *profile_dirty, bool *settings_dirty,
                        uint32_t *step, unsigned *undo_count, unsigned *redo_count)
{
    by_key = alloc(count * sizeof(Field *));
    for (unsigned i = 0; i < count; i++)
        by_key[i] = fields + i;
    qsort(by_key, count, sizeof(Field *), key_order);
    qsort(world, world_count, sizeof(Field *), address_order);
    api = (API){op,         arg,         current,        active,
                modified,   interval,    result,         player,
                profile_op, profile_arg, profile_result, settings_op,
                editing,    save_count,  profile_count,  saving,
                progress,   ready,       profile_dirty,  settings_dirty,
                step,       undo_count,  redo_count};
    forget_steps();
    char path[PATH_SIZE];
    snprintf(path, sizeof path, "%s/.lock", root);
    if (writable && parents(path))
        lock = open(path, O_CREAT | O_RDWR, 0600);
    if (lock < 0 || flock(lock, LOCK_EX | LOCK_NB)) {
        writable = false;
        fprintf(stderr, "persist: storage unavailable or already locked\n");
        return;
    }
    due[SETTINGS] = now() + 500000000;
    due[PROFILE] = now() + 2000000000;
    if (scopes & 1) {
        if (!restore(config, SETTINGS))
            dirty[SETTINGS] = true;
    }
    catalog_path(path);
    FILE *in = fopen(path, "rb");
    if (in) {
        char id[129];
        size_t n = fread(id, 1, sizeof id, in);
        fclose(in);
        identifier((String){id, n, NULL}, profile);
    }
    string_set(player, profile, strlen(profile));
    path_for(path, PROFILE, profile);
    if (!restore(path, PROFILE)) {
        if (!access(path, F_OK)) {
            fprintf(stderr, "persist: invalid profile %s\n", path);
            writable = false;
            *profile_result = 2;
        } else
            dirty[PROFILE] = (scopes & 6) != 0;
    }
    refresh_catalog();
    *ready = writable;
}

static void close_slot(void)
{
    reset(SAVE);
    slot[0] = 0;
    string_set(api.slot, "", 0);
    *api.active = false;
    dirty[SAVE] = false;
    forget_steps();
}
static unsigned change_profile(unsigned op)
{
    *api.profile_result = 2;
    if (!writable || (op != 4 && *api.active && dirty[SAVE]) || !flush(PROFILE))
        return 0;
    if (op == 4) {
        *api.profile_result = 0;
        return 0;
    }
    char id[129], path[PATH_SIZE];
    if (!identifier(*api.profile_arg, id))
        return 0;
    path_for(path, PROFILE, id);
    if (op == 3) {
        if (!strcmp(id, profile))
            return 0;
        char from[PATH_SIZE], to[PATH_SIZE];
        snprintf(from, sizeof from, "%s/profiles/%s", root, id);
        snprintf(to, sizeof to, "%s/.deleted-%llu", root, (unsigned long long)now());
        if (!rename(from, to))
            *api.profile_result = 0;
        return 0;
    }
    if (op == 1) {
        if (!access(path, F_OK))
            return 0;
        reset(PROFILE);
        dirty[PROFILE] = true;
    } else if (!restore(path, PROFILE))
        return 0;
    close_slot();
    strcpy(profile, id);
    string_set(api.profile, id, strlen(id));
    *api.profile_result = 1;
    catalog_path(path);
    if (!flush(PROFILE) || !publish(path, (Bytes){id, strlen(id)}))
        *api.profile_result = 2;
    return 6;
}
static unsigned change_slot(unsigned op)
{
    if (!writable) {
        *api.result = IO_ERROR;
        return 0;
    }
    if (op == 3) {
        if (running)
            *api.result = 11;
        else if (*api.active)
            pending_commit = true;
        else
            *api.result = MISSING;
        return 0;
    }
    if (running && job.scope == SAVE)
        finish();
    if (op != 5 && op != 6 && op != 7 && dirty[SAVE] && *api.active) {
        *api.result = UNSAVED;
        return 0;
    }
    if (op == 4 || op == 5) {
        close_slot();
        *api.result = CLOSED;
        return 4;
    }
    char id[129], path[PATH_SIZE];
    if (!identifier(*api.arg, id)) {
        *api.result = INVALID;
        return 0;
    }
    path_for(path, SAVE, id);
    if (op == 6) {
        if (!strcmp(slot, id)) {
            *api.result = UNSAVED;
            return 0;
        }
        char bak[PATH_SIZE + 16];
        snprintf(bak, sizeof bak, "%s.bak", path);
        if (unlink(path))
            *api.result = MISSING;
        else {
            unlink(bak);
            snprintf(bak, sizeof bak, "%s.pages", path);
            unlink(bak);
        }
        return 0;
    }
    if (op == 7) {
        *api.result = !*api.active ? MISSING : !access(path, F_OK) || !strcmp(slot, id) ? EXISTS : COPIED;
        if (*api.result != COPIED)
            return 0;
        // The pages written so far belong to the file of the other slot.
        forget_scope(SAVE);
        dirty[SAVE] = true;
        strcpy(slot, id);
        string_set(api.slot, id, strlen(id));
        return 0;
    }
    if (op == 1) {
        if (!access(path, F_OK)) {
            *api.result = EXISTS;
            return 0;
        }
        reset(SAVE);
        *api.result = CREATED;
        dirty[SAVE] = true;
    } else {
        if (!restore(path, SAVE)) {
            *api.result = access(path, F_OK) ? MISSING : INVALID;
            return 0;
        }
        dirty[SAVE] = false;
        *api.result = LOADED;
    }
    strcpy(slot, id);
    string_set(api.slot, id, strlen(id));
    *api.active = true;
    due[SAVE] = now() + *api.interval;
    forget_steps();
    return 4;
}

unsigned recs_persist_tick(unsigned shutdown)
{
    if (running && atomic_load(&finished))
        finish();
    unsigned restored = 0;
    if (*api.step) {
        if (change_step(*api.step)) {
            *api.result = RESTORED;
            restored = 1u << SAVE;
        }
        *api.step = 0;
    }
    unsigned changed = atomic_exchange(&changes, 0);
    uint64_t t = now();
    for (unsigned s = 0; s < 3; s++)
        if (changed & (1u << s)) {
            if (s == SAVE && !*api.active)
                continue;
            if (s == SETTINGS)
                due[s] = t + 500000000;
            if (s == PROFILE)
                due[s] = t + 2000000000;
            if (s == SAVE && !dirty[s])
                due[s] = t + *api.interval;
            dirty[s] = true;
        }
    if (*api.settings_op) {
        due[SETTINGS] = 0;
        *api.settings_op = 0;
    }
    if (*api.profile_op) {
        catalog_changed = true;
        restored |= change_profile(*api.profile_op);
        *api.profile_op = 0;
    }
    if (*api.op) {
        if (*api.op != 3)
            catalog_changed = true;
        restored |= change_slot(*api.op);
        *api.op = 0;
    }
    static uint64_t previous_interval;
    if (*api.interval != previous_interval) {
        previous_interval = *api.interval;
        due[SAVE] = t + previous_interval;
    }
    if (!running && *api.active && *api.interval && dirty[SAVE] && t >= due[SAVE])
        pending_commit = true;
    if (shutdown)
        finish();
    if (!running && pending_commit) {
        pending_commit = false;
        if (!*api.active || !schedule(SAVE)) {
            *api.result = IO_ERROR;
            due[SAVE] = t + 2000000000;
        }
    }
    if (running)
        pump(false);
    if (catalog_changed) {
        refresh_catalog();
        catalog_changed = false;
    }
    *api.saving = running && job.scope == SAVE;
    *api.progress = *api.saving ? capture_progress() : *api.active ? 1.0f : 0.0f;
    *api.profile_dirty = dirty[PROFILE] || (running && job.scope == PROFILE);
    *api.settings_dirty = dirty[SETTINGS] || (running && job.scope == SETTINGS);
    *api.undo_count = step_at;
    *api.redo_count = step_count - step_at;
    *api.dirty = dirty[SAVE] || (running && job.scope == SAVE);
    if (!shutdown && writable && !running) {
        for (unsigned s = SETTINGS; s <= PROFILE; s++)
            if (dirty[s] && t >= due[s] && (s != SETTINGS || !*api.editing)) {
                if (!schedule(s))
                    due[s] = t + 2000000000;
                break;
            }
    }
    if (shutdown) {
        finish();
        if (writable) {
            if (!flush(SETTINGS))
                fprintf(stderr, "persist: settings flush failed\n");
            if (!flush(PROFILE))
                fprintf(stderr, "persist: profile flush failed\n");
        }
        if (lock >= 0)
            close(lock);
        for (unsigned i = 0; i < count; i++)
            free(fields[i].initial.data);
        for (unsigned i = 0; i < count; i++)
            forget(images + i);
        free(images);
        close_steps();
        catalog_drop();
        free(by_key);
        free(world);
        free(rows);
        free(offsets);
        free(sums);
        free(fields);
    }
    return restored;
}
