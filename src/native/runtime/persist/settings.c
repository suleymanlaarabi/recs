// TOML is only used for scalar installation settings.
static const char *variant(const char *type, unsigned index, size_t *len)
{
    const char *p = type + 2;
    while (index--) {
        p = strchr(p, ',');
        if (!p)
            return NULL;
        p++;
    }
    *len = strcspn(p, ",)");
    return p;
}
static void quoted(FILE *out, const char *s, size_t n)
{
    fputc('"', out);
    for (size_t i = 0; i < n; i++) {
        unsigned char c = s[i];
        if (c < 32 || c == 127)
            fprintf(out, "\\u%04x", c);
        else {
            if (c == '"' || c == '\\')
                fputc('\\', out);
            fputc(c, out);
        }
    }
    fputc('"', out);
}
static uint64_t integer(const void *p, size_t size)
{
    uint64_t n = 0;
    memcpy(&n, p, size);
    return n;
}
static void write_settings(FILE *out, Bytes *values)
{
    const char *last = NULL;
    for (unsigned i = 0; i < count; i++) {
        Field *f = fields + i;
        if (f->scope != SETTINGS)
            continue;
        const char *dot = strchr(f->key, '.');
        int len = dot - f->key;
        if (!last || strncmp(last, f->key, len + 1))
            fprintf(out, "[%.*s]\n", len, f->key);
        last = f->key;
        fprintf(out, "%s = ", dot + 1);
        Bytes value = values[i];
        const void *p = value.data;
        switch (*f->type) {
        case 's':
            quoted(out, p, value.size);
            break;
        case 'e': {
            size_t n;
            const char *name = variant(f->type, *(const uint8_t *)p, &n);
            if (name)
                quoted(out, name, n);
            break;
        }
        case 'b':
            fputs(*(const bool *)p ? "true" : "false", out);
            break;
        case 'f':
            fprintf(out, "%.17g", f->stride == 4 ? *(const float *)p : *(const double *)p);
            break;
        case 'i': {
            unsigned shift = 64 - 8 * f->stride;
            fprintf(out, "%lld", (long long)(integer(p, f->stride) << shift) >> shift);
            break;
        }
        default: {
            unsigned long long n = integer(p, f->stride);
            fprintf(out, n > INT64_MAX ? "\"%llu\"" : "%llu", n);
        }
        }
        fputc('\n', out);
    }
}
static bool read_setting(toml_table_t *table, Field *f, const char *key)
{
    char t = *f->type;
    if (t == 's' || t == 'e') {
        toml_datum_t value = toml_string_in(table, key);
        if (!value.ok)
            return false;
        bool ok = false;
        if (t == 's') {
            string_set(f->address, value.u.s, strlen(value.u.s));
            ok = true;
        } else
            for (unsigned j = 0; j < 256; j++) {
                size_t n;
                const char *name = variant(f->type, j, &n);
                if (!name)
                    break;
                if (strlen(value.u.s) == n && !memcmp(name, value.u.s, n)) {
                    *(uint8_t *)f->address = j;
                    ok = true;
                    break;
                }
            }
        free(value.u.s);
        return ok;
    }
    if (t == 'b') {
        toml_datum_t v = toml_bool_in(table, key);
        if (v.ok)
            *(bool *)f->address = v.u.b;
        return v.ok;
    }
    if (t == 'f') {
        toml_datum_t v = toml_double_in(table, key);
        if (!v.ok)
            return false;
        double n = v.u.d;
        if (f->stride == 4)
            n = (float)n;
        if (!isfinite(n) || n < f->lo || n > f->hi)
            return false;
        if (f->stride == 4)
            *(float *)f->address = n;
        else
            *(double *)f->address = n;
        return true;
    }
    toml_datum_t v = toml_int_in(table, key);
    if (!v.ok && t != 'i' && f->stride == 8) {
        v = toml_string_in(table, key);
        if (!v.ok)
            return false;
        char *end;
        errno = 0;
        uint64_t n = strtoull(v.u.s, &end, 10);
        bool valid = !errno && isdigit((unsigned char)*v.u.s) && !*end && n >= f->lo && n <= f->hi;
        free(v.u.s);
        if (valid)
            memcpy(f->address, &n, 8);
        return valid;
    }
    if (!v.ok || v.u.i < f->lo || v.u.i > f->hi)
        return false;
    int64_t n = v.u.i;
    if (t != 'i' && n < 0)
        return false;
    if (f->stride < 8) {
        int64_t limit = INT64_C(1) << (8 * f->stride - (t == 'i'));
        if (n >= limit || n < -limit)
            return false;
    }
    memcpy(f->address, &n, f->stride);
    return true;
}
static bool read_settings(const char *path)
{
    FILE *in = fopen(path, "rb");
    if (!in)
        return false;
    char err[256] = {0};
    toml_table_t *doc = toml_parse_file(in, err, sizeof err);
    fclose(in);
    if (!doc) {
        fprintf(stderr, "persist: %s: %s\n", path, err);
        return false;
    }
    for (unsigned i = 0; i < count; i++) {
        Field *f = fields + i;
        if (f->scope != SETTINGS)
            continue;
        const char *dot = strchr(f->key, '.');
        char *group = strndup(f->key, dot - f->key);
        toml_table_t *table = toml_table_in(doc, group);
        free(group);
        if (table && toml_raw_in(table, dot + 1) && !read_setting(table, f, dot + 1))
            fprintf(stderr, "persist: invalid %s, using default\n", f->key);
    }
    toml_free(doc);
    return true;
}
