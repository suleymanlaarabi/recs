// Text in the world, one instance row per glyph.

static eng_pose eng_glyph_pose(eng_pose text, eng_glyph_row glyph)
{
    const eng_pose local = {glyph.position, {0, 0, 0, 1}, glyph.scale};
    return eng_compose(text, local);
}

// Invalid bytes and characters outside the program's set are skipped.
static const eng_glyph *eng_next_glyph(const unsigned char **cursor, const unsigned char *end, bool *newline)
{
    const unsigned char *p = *cursor;
    uint32_t code = *p++;
    unsigned more = code < 0xc0 ? 0 : code < 0xe0 ? 1 : code < 0xf0 ? 2 : 3;
    if (more) code &= 0x3fu >> more;
    while (more && p < end) { code = code << 6 | (*p++ & 0x3f); --more; }
    *cursor = p;
    *newline = code == '\n';
    uint32_t lo = 0, hi = eng_scene.glyph_count;
    while (lo < hi) {
        const uint32_t mid = lo + (hi - lo) / 2;
        if (eng_scene.glyphs[mid].code < code) lo = mid + 1;
        else hi = mid;
    }
    return lo < eng_scene.glyph_count && eng_scene.glyphs[lo].code == code ? &eng_scene.glyphs[lo] : NULL;
}

static void eng_place_text(uint64_t id, const eng_pose *transform, const char *text, size_t length, float size,
                          float depth, eng_color color, uint8_t align, float spacing, uint64_t layers,
                          eng_bloom bloom, bool casts)
{
    if (!(size > 0 && depth > 0) || !isfinite(size) || !isfinite(depth) || !isfinite(spacing))
        eng_error("Text3d needs a finite positive size and depth");
    if (!layers)
        return;
    eng_pose pose = *transform;
    if (eng_hidden(id)) pose.scale = (eng_vec){0, 0, 0};
    const unsigned char *begin = (const unsigned char *)text, *end = begin + length;
    bool newline;
    unsigned lines = 1;
    for (const unsigned char *p = begin; p < end;) lines += *p++ == '\n';
    const size_t first = eng_glyph_row_count;
    // Capitals of one line are centred on the origin.
    const float cap = 0.729f, leading = 1.2f;
    float y = 0.5f * leading * (float)(lines - 1) - 0.5f * cap;
    for (const unsigned char *line = begin; line < end; y -= leading) {
        const unsigned char *p = line;
        float width = 0;
        unsigned count = 0;
        for (newline = false; p < end && !newline;) {
            const eng_glyph *glyph = eng_next_glyph(&p, end, &newline);
            if (glyph) { width += glyph->advance; ++count; }
        }
        if (count) width += spacing * (float)(count - 1);
        float x = align == 0 ? 0 : align == 1 ? -0.5f * width : -width;
        for (p = line, newline = false; p < end && !newline;) {
            const eng_glyph *glyph = eng_next_glyph(&p, end, &newline);
            if (!glyph) continue;
            if (glyph->mesh) {
                eng_glyph_rows = eng_reserve(eng_glyph_rows, &eng_glyph_row_capacity,
                                             eng_glyph_row_count + 1, sizeof(*eng_glyph_rows));
                eng_glyph_rows[eng_glyph_row_count++] = (eng_glyph_row){
                    {(x + glyph->x) * size, (y + glyph->y) * size, (float)glyph->mesh},
                    {glyph->width * size, glyph->height * size, depth}};
            }
            x += glyph->advance + spacing;
        }
        line = p;
    }
    const size_t count = eng_glyph_row_count - first;
    if (ENG_HIERARCHY) {
        const uint32_t slot = (uint32_t)id;
        if (slot < eng_ref_capacity && eng_refs[slot].pass == eng_mesh_pass)
            eng_error("an entity cannot combine Text3d with a mesh");
        eng_instance_ref *ref = eng_bind_rows(id, casts);
        ref->glyphs = (uint32_t)first + 1;
        ref->count = (uint32_t)count;
    }
    eng_glide_span span;
    const bool moving = eng_read_span((uint32_t)id, &span);
    for (size_t i = first; i < first + count; ++i) {
        eng_glyph_row *row = &eng_glyph_rows[i];
        const uint16_t mesh = (uint16_t)row->position.z;
        row->position.z = 0;
        eng_glide_span glyph = span;
        if (moving) glyph.from = eng_glyph_pose(span.from, *row);
        eng_add_row(eng_glyph_pose(pose, *row), moving ? &glyph : NULL, color, eng_material_of(id), layers, mesh, bloom, casts);
    }
}
