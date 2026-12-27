// Fields are frozen at a publication boundary. A page is copied either by
// the main loop, or by the first writer that would overwrite it.
enum { BLOCK = 4096, SLICE_NS = 250000 };
typedef struct {
    size_t bytes, chunk, pages;
    void **frozen;
    Extent *extents;
    Image previous;
} Snapshot;
static char consumed;
static bool reuse(const Snapshot *s, size_t p)
{
    const Image *prev = &s->previous;
    return s->extents && p < prev->pages && prev->chunk == s->chunk &&
           (s->bytes == prev->size ||
            ((p + 1) * s->chunk <= s->bytes && (p + 1) * s->chunk <= prev->size)) &&
           !atomic_load_explicit(prev->modified + p, memory_order_relaxed);
}
static struct {
    unsigned scope, cursor;
    size_t page, used;
    Snapshot *snapshots;
    char path[PATH_SIZE];
    Bytes *settings;
    bool ok, abort;
} job;
static pthread_t worker;
static pthread_mutex_t mutex = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t available = PTHREAD_COND_INITIALIZER;
static bool catalog_changed;
static bool running, pending_commit, dirty[3];
static atomic_bool finished;

static size_t block_size(const Snapshot *s, size_t page)
{
    size_t left = s->bytes - page * s->chunk;
    return left < s->chunk ? left : s->chunk;
}
// Called with mutex held. Live addresses are consulted only by gameplay threads.
static bool freeze(unsigned i, size_t page)
{
    Snapshot *s = job.snapshots + i;
    if (s->frozen[page] || reuse(s, page))
        return true;
    size_t size = block_size(s, page);
    if (size > LIMIT - job.used)
        return false;
    Bytes b = view(fields + i);
    size_t off = s->chunk * page;
    if (off > b.size || size > b.size - off)
        return false;
    s->frozen[page] = copy_bytes((Bytes){(char *)b.data + off, size}).data;
    job.used += size;
    return true;
}

static void protect(unsigned i, size_t offset, size_t length)
{
    if (!running || !job.snapshots || job.scope != fields[i].scope)
        return;
    Snapshot *s = job.snapshots + i;
    if (offset >= s->bytes)
        return;
    size_t end = length >= s->bytes - offset ? s->bytes : offset + length;
    pthread_mutex_lock(&mutex);
    for (size_t p = offset / s->chunk; p <= (end - 1) / s->chunk && !job.abort; p++) {
        if (!reuse(s, p) && !s->frozen[p] &&
            (job.used + block_size(s, p) > LIMIT / 2 || !freeze(i, p)))
            job.abort = true;
    }
    pthread_cond_signal(&available);
    pthread_mutex_unlock(&mutex);
}

// Copy the world fields the snapshot has not copied yet.
static void settle(void)
{
    if (!running || !job.snapshots || job.scope != SAVE || atomic_load(&finished))
        return;
    for (unsigned i = 0; i < world_count; i++)
        protect(world[i] - fields, 0, SIZE_MAX);
}

static void pump(bool drain)
{
    if (!job.snapshots || job.cursor == count)
        return;
    uint64_t deadline = now() + SLICE_NS;
    pthread_mutex_lock(&mutex);
    while (job.cursor < count && !job.abort && !atomic_load(&finished)) {
        Snapshot *s = job.snapshots + job.cursor;
        if (job.page == s->pages) {
            job.cursor++;
            job.page = 0;
            continue;
        }
        if (!freeze(job.cursor, job.page)) {
            if (!drain)
                break;
            // Only shutdown or an explicit blocking transition may wait.
            pthread_cond_broadcast(&available);
            pthread_cond_wait(&available, &mutex);
            continue;
        }
        job.page++;
        if (!drain && now() >= deadline)
            break;
    }
    pthread_cond_broadcast(&available);
    pthread_mutex_unlock(&mutex);
}

static bool append(FILE *out, const void *data, size_t size, uint64_t *sum)
{
    const uint8_t *p = data;
    for (size_t i = 0; i < size; i++)
        *sum = (*sum ^ p[i]) * UINT64_C(1099511628211);
    return fwrite(data, 1, size, out) == size;
}
static bool stream_binary(FILE *out, FILE *pages)
{
    uint64_t sum = UINT64_C(14695981039346656037);
    uint8_t header[] = {'R', 'E', 'C', 'S', 1, job.scope};
    if (!append(out, header, sizeof header, &sum))
        return false;
    for (unsigned i = 0; i < count; i++) {
        Field *f = fields + i;
        if (f->scope != job.scope)
            continue;
        Snapshot *s = job.snapshots + i;
        uint64_t meta[] = {strlen(f->key), strlen(f->type) + 1,
                           s->bytes | (s->extents ? PAGED : 0)};
        if (!append(out, meta, sizeof meta, &sum) || !append(out, f->key, meta[0], &sum) ||
            !append(out, f->buffer ? "*" : "=", 1, &sum) ||
            !append(out, f->type, meta[1] - 1, &sum))
            return false;
        for (size_t p = 0; p < s->pages; p++) {
            if (reuse(s, p)) {
                s->extents[p] = s->previous.extents[p];
                continue;
            }
            pthread_mutex_lock(&mutex);
            while (!job.abort && !s->frozen[p])
                pthread_cond_wait(&available, &mutex);
            if (job.abort) {
                pthread_mutex_unlock(&mutex);
                return false;
            }
            void *data = s->frozen[p];
            s->frozen[p] = &consumed;
            pthread_mutex_unlock(&mutex);
            size_t size = block_size(s, p);
            bool ok = true;
            if (*f->type == '{' || *f->type == '[') {
                uint8_t *packed = alloc(size);
                for (size_t off = 0; off < size; off += f->stride)
                    if (!transfer(f->type, (uint8_t *)data + off, packed + off)) {
                        ok = false;
                        break;
                    }
                free(data);
                data = packed;
            }
            if (s->extents) {
                off_t position = ftello(pages);
                s->extents[p] = (Extent){position, checksum(data, size)};
                ok = ok && position >= 0 && fwrite(data, 1, size, pages) == size;
            } else
                ok = ok && append(out, data, size, &sum);
            free(data);
            pthread_mutex_lock(&mutex);
            job.used -= size;
            pthread_cond_broadcast(&available);
            pthread_mutex_unlock(&mutex);
            if (!ok)
                return false;
        }
        if (s->extents && (!append(out, &s->chunk, 8, &sum) ||
                           !append(out, s->extents, s->pages * sizeof(Extent), &sum)))
            return false;
    }
    return fwrite(&sum, 1, 8, out) == 8;
}
static bool write_binary(void)
{
    if (!parents(job.path))
        return false;
    char temp[PATH_SIZE + 16];
    snprintf(temp, sizeof temp, "%s.tmp.XXXXXX", job.path);
    int fd = mkstemp(temp);
    if (fd < 0)
        return false;
    int copy = dup(fd);
    FILE *out = copy < 0 ? NULL : fdopen(copy, "wb");
    if (!out && copy >= 0)
        close(copy);
    FILE *pages = NULL;
    for (unsigned i = 0; i < count; i++)
        if (job.snapshots[i].extents) {
            int file = page_file(job.path, O_WRONLY | O_CREAT | O_APPEND);
            if (file >= 0) {
                pages = fdopen(file, "ab");
                if (!pages)
                    close(file);
            }
            if (!pages || fseeko(pages, 0, SEEK_END)) {
                if (pages)
                    fclose(pages);
                if (out)
                    fclose(out);
                close(fd);
                unlink(temp);
                return false;
            }
            break;
        }
    bool ok = out && stream_binary(out, pages);
    if (pages) {
        if (fflush(pages) || fsync(fileno(pages)))
            ok = false;
        if (fclose(pages))
            ok = false;
    }
    if (out && fclose(out))
        ok = false;
    return install_file(job.path, temp, fd, ok);
}
static void *write_job(void *unused)
{
    (void)unused;
    if (job.scope == SETTINGS) {
        char *data = NULL;
        size_t size = 0;
        FILE *stream = open_memstream(&data, &size);
        if (stream) {
            write_settings(stream, job.settings);
            bool ok = !ferror(stream);
            if (fclose(stream))
                ok = false;
            job.ok = ok && publish(job.path, (Bytes){data, size});
            free(data);
        }
    } else
        job.ok = write_binary();
    pthread_mutex_lock(&mutex);
    atomic_store(&finished, true);
    pthread_cond_broadcast(&available);
    pthread_mutex_unlock(&mutex);
    return NULL;
}
static void dispose(void)
{
    if (job.settings)
        release(job.settings);
    if (job.snapshots) {
        for (unsigned i = 0; i < count; i++) {
            Snapshot *s = job.snapshots + i;
            if (!job.ok)
                for (size_t p = 0; p < s->pages; p++)
                    if (s->frozen[p] != &consumed)
                        free(s->frozen[p]);
            free(s->frozen);
            forget(&s->previous);
            if (s->extents) {
                if (job.ok)
                    images[i].extents = s->extents;
                else {
                    forget(images + i);
                    free(s->extents);
                }
            }
        }
        free(job.snapshots);
    }
}
static bool finish(void)
{
    if (!running)
        return true;
    pump(true);
    pthread_join(worker, NULL);
    running = false;
    dispose();
    if (!job.ok) {
        fprintf(stderr, "persist: cannot write %s\n", job.path);
        dirty[job.scope] = true;
        due[job.scope] = now() + 2000000000;
    }
    if (job.scope == SAVE)
        *api.result = job.ok ? COMPLETED : job.abort ? 10 : IO_ERROR;
    return job.ok;
}
static bool schedule(unsigned scope)
{
    if (!writable || running)
        return false;
    memset(&job, 0, sizeof job);
    job.scope = scope;
    path_for(job.path, scope, scope == PROFILE ? profile : slot);
    if (scope == SETTINGS)
        job.settings = alloc(sizeof(Bytes) * count);
    else
        job.snapshots = alloc(sizeof(Snapshot) * count);
    size_t remaining = LIMIT;
    for (unsigned i = 0; i < count; i++) {
        Field *f = fields + i;
        if (f->scope != scope)
            continue;
        Bytes b = view(f);
        if (scope == SETTINGS) {
            if (b.size > remaining) {
                dispose();
                return false;
            }
            remaining -= b.size;
            job.settings[i] = copy_bytes(b);
        } else {
            Snapshot *s = job.snapshots + i;
            if (b.size > UINT32_MAX) {
                dispose();
                return false;
            }
            s->bytes = b.size;
            size_t stride = *f->type == 's' ? 1 : f->stride;
            if (!stride || stride > LIMIT / 2) {
                dispose();
                return false;
            }
            s->chunk = stride > BLOCK ? stride : BLOCK / stride * stride;
            size_t pages = (s->bytes + s->chunk - 1) / s->chunk;
            if (pages > remaining / sizeof(void *)) {
                dispose();
                return false;
            }
            remaining -= pages * sizeof(void *);
            s->pages = pages;
            s->frozen = alloc(pages * sizeof(void *));
            s->previous = images[i];
            images[i] = (Image){0};
            if (s->bytes >= LARGE_FIELD) {
                s->extents = alloc(sizeof(Extent) * pages);
                images[i] =
                    (Image){s->bytes, s->chunk, pages, NULL, alloc(sizeof(atomic_uchar) * pages)};
            }
        }
    }
    atomic_store(&finished, false);
    if (pthread_create(&worker, NULL, write_job, NULL)) {
        dispose();
        return false;
    }
    running = true;
    dirty[scope] = false;
    return true;
}
static bool flush(unsigned scope)
{
    if (!finish())
        return false;
    return !dirty[scope] || (schedule(scope) && finish());
}
