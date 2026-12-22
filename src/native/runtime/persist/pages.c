// Large fields use a directory of immutable extents in a per-slot append log.
// The current and backup manifests can share any number of extents.
#define PAGED (UINT64_C(1) << 63)
#define LARGE_FIELD (64 * 1024)
typedef struct {
    uint64_t offset, hash;
} Extent;
typedef struct {
    size_t size, chunk, pages;
    Extent *extents;
    atomic_uchar *modified;
} Image;
static Image *images;

static void forget(Image *image)
{
    free(image->extents);
    free(image->modified);
    *image = (Image){0};
}
static void forget_scope(unsigned scope)
{
    for (unsigned i = 0; i < count; i++)
        if (fields[i].scope == scope)
            forget(images + i);
}
static void changed_pages(unsigned i, size_t offset, size_t length)
{
    Image *im = images + i;
    if (!length || offset >= im->size)
        return;
    size_t end = length >= im->size - offset ? im->size : offset + length;
    for (size_t p = offset / im->chunk; p <= (end - 1) / im->chunk; p++) {
        if (!atomic_load_explicit(im->modified + p, memory_order_relaxed))
            atomic_store_explicit(im->modified + p, 1, memory_order_relaxed);
    }
}
static int page_file(const char *path, int flags)
{
    char file[PATH_SIZE + 16];
    size_t n = strlen(path);
    if (n >= 4 && !strcmp(path + n - 4, ".bak"))
        n -= 4;
    snprintf(file, sizeof file, "%.*s.pages", (int)n, path);
    return open(file, flags | O_NOFOLLOW, 0600);
}
static uint64_t checksum(const void *p, size_t n);
static bool read_pages(const char *path, const uint8_t *directory, size_t bytes, size_t length,
                       Bytes *result, Image *image)
{
    if (bytes < 8 || !length || length > UINT32_MAX)
        return false;
    size_t chunk = integer(directory, 8);
    if (!chunk || chunk > LIMIT)
        return false;
    size_t pages = (length + chunk - 1) / chunk;
    if (bytes != 8 + sizeof(Extent) * pages)
        return false;
    int fd = page_file(path, O_RDONLY);
    if (fd < 0)
        return false;
    struct stat stats;
    bool ok = !fstat(fd, &stats) && stats.st_size >= (off_t)length;
    uint8_t *data = ok ? alloc(length) : NULL;
    for (size_t p = 0; ok && p < pages; p++) {
        Extent ext;
        memcpy(&ext, directory + 8 + p * sizeof(Extent), sizeof ext);
        size_t start = p * chunk, size = length - start < chunk ? length - start : chunk;
        ok = ext.offset <= (size_t)stats.st_size - size &&
             pread(fd, data + start, size, ext.offset) == (ssize_t)size &&
             checksum(data + start, size) == ext.hash;
    }
    close(fd);
    if (!ok) {
        free(data);
        return false;
    }
    // Only publish the index together with a fully validated load.
    if (pages <= LIMIT / sizeof(void *)) {
        *image =
            (Image){length, chunk, pages, alloc(bytes - 8), alloc(pages * sizeof(atomic_uchar))};
        memcpy(image->extents, directory + 8, bytes - 8);
    }
    *result = (Bytes){data, length};
    return true;
}
