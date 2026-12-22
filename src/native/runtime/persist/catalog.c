// Directory reads are confined to startup and catalog changes.
typedef struct {
    char **ids;
    unsigned count, capacity;
} Catalog;
static Catalog catalogs[2];
static void catalog_drop(void)
{
    for (int k = 0; k < 2; k++) {
        Catalog *c = catalogs + k;
        for (unsigned i = 0; i < c->count; i++)
            free(c->ids[i]);
        free(c->ids);
        *c = (Catalog){0};
    }
}
static int compare_id(const void *a, const void *b)
{
    return strcmp(*(const char *const *)a, *(const char *const *)b);
}
static void add_id(Catalog *c, const char *id)
{
    if (c->count == c->capacity) {
        unsigned n = c->capacity ? c->capacity * 2 : 8;
        char **ids = realloc(c->ids, n * sizeof(char *));
        if (!ids)
            abort();
        c->capacity = n;
        c->ids = ids;
    }
    c->ids[c->count++] = strdup(id);
}
static void refresh_catalog(void)
{
    catalog_drop();
    for (unsigned k = 0; k < 2; k++) {
        Catalog *c = catalogs + k;
        char path[PATH_SIZE];
        if (k)
            snprintf(path, sizeof path, "%s/profiles", root);
        else
            snprintf(path, sizeof path, "%s/profiles/%s/saves", root, profile);
        DIR *dir = opendir(path);
        const char *current = k ? profile : slot;
        bool included = false;
        if (dir) {
            struct dirent *entry;
            while ((entry = readdir(dir))) {
                char *name = entry->d_name;
                size_t n = strlen(name);
                if (!k) {
                    if (n <= 5 || strcmp(name + n - 5, ".recs"))
                        continue;
                    n -= 5;
                }
                char id[129];
                if (!identifier((String){name, n, NULL}, id))
                    continue;
                struct stat st;
                if (fstatat(dirfd(dir), name, &st, AT_SYMLINK_NOFOLLOW))
                    continue;
                if (k ? !S_ISDIR(st.st_mode) : !S_ISREG(st.st_mode))
                    continue;
                add_id(c, id);
                if (!strcmp(id, current))
                    included = true;
            }
            closedir(dir);
        }
        if (!included && *current)
            add_id(c, current);
        if (c->count)
            qsort(c->ids, c->count, sizeof(char *), compare_id);
    }
    *api.save_count = catalogs[0].count;
    *api.profile_count = catalogs[1].count;
}
void recs_persist_at(unsigned k, unsigned index, String *out)
{
    Catalog *c = catalogs + k;
    const char *id = index < c->count ? c->ids[index] : "";
    string_set(out, id, strlen(id));
}
static float capture_progress(void)
{
    if (job.cursor == count || !job.snapshots)
        return 1;
    Snapshot *s = job.snapshots + job.cursor;
    return (job.cursor + (s->pages ? (float)job.page / s->pages : 0)) / count;
}
