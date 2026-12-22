// The compiler supplies the layout of fixed-width values. Copy only initialized
// members and validate discriminants before publishing any loaded record.
static const char *transfer(const char *type, const uint8_t *src, uint8_t *dst)
{
    char *end;
    size_t size = 1;
    switch (*type++) {
    case '{':
        while (*type != '}') {
            size_t offset = strtoull(strchr(type, ':') + 1, &end, 10);
            type = transfer(end + 1, src + offset, dst + offset);
            if (!type)
                return NULL;
            type++;
        }
        return type + 1;
    case '[': {
        unsigned n = strtoul(type, &end, 10);
        size_t stride = strtoull(end + 1, &end, 10);
        for (unsigned i = 0; i < n; i++) {
            type = transfer(end + 1, src + stride * i, dst + stride * i);
            if (!type)
                return NULL;
        }
        return type + 1;
    }
    case 'e': {
        size_t len;
        if (!variant(type - 1, *src, &len))
            return NULL;
        type = strchr(type, ')') + 1;
        break;
    }
    case 'b':
        if (*src > 1)
            return NULL;
        break;
    case 'd':
        size = 8;
        break;
    default:
        size = strtoul(type, &end, 10) / 8;
        type = end;
    }
    if (dst != src)
        memcpy(dst, src, size);
    return type;
}
static uint64_t checksum(const void *p, size_t n)
{
    const uint8_t *data = p;
    uint64_t sum = UINT64_C(14695981039346656037);
    for (size_t i = 0; i < n; i++)
        sum = (sum ^ data[i]) * UINT64_C(1099511628211);
    return sum;
}
static bool compatible(Field *f, const uint8_t *type, size_t len)
{
    return len == strlen(f->type) + 1 && type[0] == (f->buffer ? '*' : '=') &&
           !memcmp(type + 1, f->type, len - 1);
}
// Historical descriptors are untrusted bytes. Only the compiled layout may
// drive memory offsets. Convert scalar enums by spelling and integers by width.
static bool migrate_scalar(Field *f, const uint8_t *type, size_t len, uint8_t *data, size_t n,
                           Bytes *out)
{
    if (f->buffer || len < 3 || type[0] != '=')
        return false;
    if (type[1] == 'e' && *f->type == 'e' && n == 1 && len > 4 && type[2] == '(' &&
        type[len - 1] == ')') {
        const uint8_t *p = type + 3, *end = type + len - 1;
        for (unsigned j = 0; j < *data; j++) {
            p = memchr(p, ',', end - p);
            if (!p)
                return false;
            p++;
        }
        const uint8_t *comma = memchr(p, ',', end - p);
        size_t size = (comma ? comma : end) - p;
        for (unsigned j = 0; j < 256; j++) {
            size_t bytes;
            const char *name = variant(f->type, j, &bytes);
            if (!name)
                return false;
            if (bytes == size && !memcmp(name, p, size)) {
                uint8_t index = j;
                *out = copy_bytes((Bytes){&index, 1});
                return true;
            }
        }
    }
    if ((type[1] == 'u' || type[1] == 'i') && type[1] == *f->type && n < f->stride &&
        (n == 1 || n == 2 || n == 4)) {
        char expected[8];
        int bytes = snprintf(expected, sizeof expected, "=%c%u", type[1], (unsigned)n * 8);
        if (len != (size_t)bytes || memcmp(expected, type, len))
            return false;
        uint64_t v = integer(data, n);
        if (type[1] == 'i' && (data[n - 1] & 128))
            v |= UINT64_MAX << (8 * n);
        *out = copy_bytes((Bytes){&v, f->stride});
        return true;
    }
    return false;
}
static bool utf8(const uint8_t *p, size_t n)
{
    for (size_t i = 0; i < n;) {
        unsigned c = p[i++];
        if (c < 128)
            continue;
        if (c < 194 || c > 244)
            return false;
        unsigned rest = c < 224 ? 1 : c < 240 ? 2 : 3;
        if (rest > n - i || (c == 224 && p[i] < 160) || (c == 237 && p[i] >= 160) ||
            (c == 240 && p[i] < 144) || (c == 244 && p[i] >= 144))
            return false;
        while (rest--)
            if ((p[i++] & 192) != 128)
                return false;
    }
    return true;
}
// Index compiled names once so a load with N selected world fields needs
// O(N log N) comparisons. Manifest keys are length-delimited.
static Field **by_key;
static int key_order(const void *a, const void *b)
{
    Field *left = *(Field *const *)a, *right = *(Field *const *)b;
    return strcmp(left->key, right->key);
}
static Field *lookup(const uint8_t *key, size_t size)
{
    unsigned lo = 0, hi = count;
    while (lo < hi) {
        unsigned mid = lo + (hi - lo) / 2;
        Field *field = by_key[mid];
        size_t n = strlen(field->key);
        int order = memcmp(field->key, key, n < size ? n : size);
        if (!order && n == size)
            return field;
        if (order < 0 || (!order && n < size))
            lo = mid + 1;
        else
            hi = mid;
    }
    return NULL;
}
static bool decode(const char *path, unsigned scope, Bytes bytes, Bytes *out, Image *loaded)
{
    if (bytes.size < 14)
        return false;
    uint8_t *p = bytes.data, *end = p + bytes.size - 8;
    if (memcmp(p, "RECS\001", 5) || p[5] != scope || integer(end, 8) != checksum(p, bytes.size - 8))
        return false;
    p += 6;
    while (p < end) {
        uint64_t meta[3];
        if ((size_t)(end - p) < sizeof meta)
            return false;
        memcpy(meta, p, sizeof meta);
        p += sizeof meta;
        if (meta[0] > (size_t)(end - p))
            return false;
        uint8_t *key = p;
        p += meta[0];
        size_t length = meta[1];
        if (length > (size_t)(end - p))
            return false;
        const uint8_t *type = p;
        p += length;
        bool paged = meta[2] & PAGED;
        size_t n = meta[2] & ~PAGED;
        size_t stored = n;
        if (paged) {
            if (end - p < 8)
                return false;
            uint64_t chunk = integer(p, 8);
            if (!chunk || chunk > LIMIT || !n || n > UINT32_MAX)
                return false;
            stored = 8 + sizeof(Extent) * ((n + chunk - 1) / chunk);
        }
        if (stored > (size_t)(end - p))
            return false;
        Field *f = lookup(key, meta[0]);
        if (f && f->scope == scope) {
            unsigned i = f - fields;
            if (out[i].data)
                return false;
            if (!compatible(f, type, length)) {
                if (paged || !migrate_scalar(f, type, length, p, n, out + i))
                    return false;
                p += stored;
                continue;
            }
            if (paged) {
                if (!read_pages(path, p, stored, n, out + i, loaded + i))
                    return false;
            } else
                out[i] = copy_bytes((Bytes){p, n});
            uint8_t *data = out[i].data;
            if (*f->type == 's') {
                if (!utf8(data, n))
                    return false;
            } else {
                if (!f->stride ||
                    (f->buffer ? (n % f->stride || n / f->stride > UINT32_MAX) : n != f->stride))
                    return false;
                for (size_t off = 0; off < n; off += f->stride)
                    if (!transfer(f->type, data + off, data + off))
                        return false;
            }
        }
        p += stored;
    }
    return true;
}
static void release(Bytes *values)
{
    for (unsigned i = 0; i < count; i++)
        free(values[i].data);
    free(values);
}
static bool read_binary(const char *path, unsigned scope)
{
    FILE *in = fopen(path, "rb");
    if (!in)
        return false;
    struct stat st;
    if (fstat(fileno(in), &st) || st.st_size < 14 || st.st_size > INT64_C(4294967296)) {
        fclose(in);
        return false;
    }
    Bytes bytes = {alloc(st.st_size), st.st_size};
    Bytes *values = alloc(count * sizeof(Bytes));
    Image *loaded = alloc(count * sizeof(Image));
    bool ok = fread(bytes.data, 1, bytes.size, in) == bytes.size &&
              decode(path, scope, bytes, values, loaded);
    fclose(in);
    free(bytes.data);
    for (unsigned i = 0; i < count; i++) {
        Field *f = fields + i;
        if (ok && f->scope == scope) {
            forget(images + i);
            images[i] = loaded[i];
            if (f->buffer && values[i].size) {
                // Transfer validated storage directly to the live buffer.
                Buffer *buf = f->address;
                free(buf->base);
                uint32_t n = values[i].size / f->stride;
                *buf = (Buffer){values[i].data, n, n};
                values[i].data = NULL;
            } else
                install(f, values[i].data ? values[i] : f->initial);
        } else
            forget(loaded + i);
    }
    free(loaded);
    release(values);
    return ok;
}
static bool restore(const char *path, unsigned scope)
{
    if (scope == SETTINGS ? read_settings(path) : read_binary(path, scope))
        return true;
    char backup[PATH_SIZE + 16];
    snprintf(backup, sizeof backup, "%s.bak", path);
    if (scope == SETTINGS ? read_settings(backup) : read_binary(backup, scope)) {
        fprintf(stderr, "persist: recovered %s\n", backup);
        if (writable) {
            char bad[PATH_SIZE + 16];
            snprintf(bad, sizeof bad, "%s.invalid", path);
            if ((rename(path, bad) && errno != ENOENT) || link(backup, path))
                writable = false;
        }
        return true;
    }
    return false;
}
