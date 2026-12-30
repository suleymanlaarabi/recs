// Packed colors and the shared rows of materials.

static uint32_t eng_half(float value)
{
    if (value < 0x1p-14f)
        return (uint32_t)lrintf(value * 0x1p24f);
    uint32_t bits;
    memcpy(&bits, &value, sizeof(bits));
    return bits ? (bits + 0x1000 - (UINT32_C(112) << 23)) >> 13 : 0;
}

static void eng_item_color(eng_item *item, eng_color color)
{
    item->color_rg = eng_half(eng_linear(color.r)) | eng_half(eng_linear(color.g)) << 16;
    // The high half names the material.
    item->color_ba = eng_half(eng_linear(color.b)) | (item->color_ba & UINT32_C(0xffff0000));
}

// Materials. Entities with the same values share one row, so a million equal
// ones upload a single row. A free row keeps its values until another needs
// it: the next full pass finds most rows as the last one left them.
typedef struct { uint32_t uses, hash, next; bool listed; } eng_material;
typedef struct { uint64_t id; uint32_t row; } eng_painted;
static uint32_t *eng_material_words;
static eng_material *eng_material_rows;
static uint32_t eng_material_count, *eng_material_free, eng_material_heads[4096];
static size_t eng_material_words_capacity, eng_material_capacity, eng_material_free_capacity, eng_material_free_count;
static eng_painted *eng_paints; // by entity slot
static size_t eng_paint_capacity;
static gpu_mirror eng_material_mirror;
static gpu_slice eng_materials_gpu;
static float eng_paint_time;

static uint32_t eng_material_of(uint64_t id)
{
    const uint32_t slot = (uint32_t)id;
    return slot < eng_paint_capacity && eng_paints[slot].row && eng_paints[slot].id == id ? eng_paints[slot].row : 0;
}

static void eng_item_material(eng_item *item, uint32_t row)
{
    item->color_ba = (item->color_ba & 0xffff) | row << 16;
}

static uint32_t eng_add_material(void)
{
    const uint32_t row = eng_material_count++;
    if (row > UINT16_MAX) eng_error("more than 65535 different surfaces are shown at once");
    const size_t stride = eng_scene.material_stride;
    eng_material_words = eng_reserve(eng_material_words, &eng_material_words_capacity, (row + 1) * stride, sizeof(uint32_t));
    eng_material_rows = eng_reserve(eng_material_rows, &eng_material_capacity, row + 1, sizeof(*eng_material_rows));
    eng_material_rows[row] = (eng_material){0};
    gpu_touch(&eng_material_mirror, row);
    return row;
}

static void eng_begin_materials(void)
{
    if (eng_material_count || !eng_scene.surface_count) return;
    const size_t stride = eng_scene.material_stride;
    // The constant rows are in no list: nothing shares or frees them.
    for (uint32_t i = 0; i <= eng_scene.material_count; ++i) eng_add_material();
    memset(eng_material_words, 0, stride * sizeof(uint32_t));
    if (eng_scene.material_count)
        memcpy(eng_material_words + stride, eng_scene.materials, eng_scene.material_count * stride * sizeof(uint32_t));
}

static void eng_release_material(uint32_t row)
{
    eng_material *material = &eng_material_rows[row];
    if (--material->uses || material->listed) return;
    material->listed = true;
    eng_material_free = eng_reserve(eng_material_free, &eng_material_free_capacity, eng_material_free_count + 1, sizeof(uint32_t));
    eng_material_free[eng_material_free_count++] = row;
}

static uint32_t eng_use_material(const uint32_t *words)
{
    const size_t stride = eng_scene.material_stride;
    uint32_t hash = 0;
    for (size_t i = 0; i < stride; ++i) hash = (hash ^ words[i]) * 0x9e3779b1u, hash ^= hash >> 15;
    uint32_t *head = &eng_material_heads[hash % SDL_arraysize(eng_material_heads)];
    for (uint32_t row = *head; row; row = eng_material_rows[row].next)
        if (eng_material_rows[row].hash == hash && !memcmp(eng_material_words + row * stride, words, stride * sizeof(uint32_t))) {
            ++eng_material_rows[row].uses;
            return row;
        }
    uint32_t row = 0;
    while (!row && eng_material_free_count) {
        const uint32_t old = eng_material_free[--eng_material_free_count];
        eng_material_rows[old].listed = false;
        if (eng_material_rows[old].uses) continue;
        uint32_t *link = &eng_material_heads[eng_material_rows[old].hash % SDL_arraysize(eng_material_heads)];
        while (*link != old) link = &eng_material_rows[*link].next;
        *link = eng_material_rows[old].next;
        row = old;
    }
    if (!row) row = eng_add_material();
    head = &eng_material_heads[hash % SDL_arraysize(eng_material_heads)];
    eng_material_rows[row] = (eng_material){.uses = 1, .hash = hash, .next = *head};
    *head = row;
    memcpy(eng_material_words + row * stride, words, stride * sizeof(uint32_t));
    gpu_touch(&eng_material_mirror, row);
    return row;
}

static void eng_drop_paints(void)
{
    for (size_t i = 0; i < eng_paint_capacity; ++i) {
        if (eng_paints[i].row) eng_release_material(eng_paints[i].row);
        eng_paints[i].row = 0;
    }
}

static eng_item *eng_styled_item(uint64_t id);
static eng_item *eng_style_dynamic(uint64_t id);
static uint32_t eng_styled_rows(uint64_t id);

static void eng_paint_entity(uint64_t id, const uint32_t *words)
{
    eng_begin_materials();
    const uint32_t slot = (uint32_t)id;
    if (slot >= eng_paint_capacity) {
        const size_t old = eng_paint_capacity;
        eng_paints = eng_reserve(eng_paints, &eng_paint_capacity, (size_t)slot + 1, sizeof(*eng_paints));
        memset(eng_paints + old, 0, (eng_paint_capacity - old) * sizeof(*eng_paints));
    }
    // Take the new row first: equal values keep their row.
    const uint32_t row = eng_use_material(words), old = eng_paints[slot].row;
    if (old) eng_release_material(old);
    const bool same = old == row && eng_paints[slot].id == id;
    eng_paints[slot] = (eng_painted){id, row};
    if (same) return;
    eng_item *item = eng_styled_item(id);
    for (uint32_t i = 0; item && i < eng_styled_rows(id); ++i) eng_item_material(&item[i], row);
    item = eng_style_dynamic(id);
    if (item) eng_item_material(item, row);
}
