// Instances and clip records share a storage buffer. A batch never crosses
// a texture switch or an opacity group. The idle path only replays batches.
typedef struct {
    float rect[4], radius[4], border[4], fill[4], stroke[4], uv[4];
    uint32_t clip, texture;
    float blur;
    uint32_t encode;
} ui_quad;
typedef struct {
    uint32_t first, count, page, depth;
    bool clear;
    SDL_Rect scissor;
} ui_batch;
// The packer's side of an atlas page. The renderer keeps its pixels.
typedef struct { unsigned w, h, x, y, row; } ui_page;
typedef struct {
    uint32_t page, x, y, w, h;
    int left, top;
} ui_region;
typedef struct {
    cairo_scaled_font_t *font;
    uint32_t glyph;
    float scale;
} ui_key;
static void ui_drop_key(void *key)
{
    cairo_scaled_font_destroy(((ui_key *)key)->font);
    free(key);
}
static unsigned ui_hash(const void *p)
{
    const ui_key *k = p;
    return (unsigned)((uintptr_t)k->font >> 4) ^ k->glyph * 2654435761u;
}
static int ui_equal(const void *a, const void *b)
{
    const ui_key *x = a, *y = b;
    return x->font == y->font && x->glyph == y->glyph && x->scale == y->scale;
}
typedef struct {
    uint32_t page;
    uint32_t depth;
    bool draw;
    SDL_Rect scissor;
} ui_draw_slot;

// The painted UI of one window, kept to patch it and to send only changes.
struct ui_view {
    uint64_t id;
    ui_quad *items, *patch;
    ui_draw_slot *slots;
    ui_slice editing;
    size_t slot_capacity, patch_capacity;
    uint64_t revision;
    bool patching, patch_failed;
    ui_batch *batches;
    ui_page *pages;
    size_t count, capacity, retained_count, batch_count, batch_capacity, page_count, page_capacity,
        depth, levels;
    unsigned w, h;
    float scale;
    bool encode, clear;
    GHashTable *glyphs;
    GHashTable *images;
    GHashTable *icons;
};
enum { UI_OP_QUADS, UI_OP_PAGE, UI_OP_REGION, UI_OP_DROP_PAGES, UI_OP_VIEW, UI_OP_RELEASE };
typedef struct { uint8_t op; uint32_t first, count; uint64_t id; ui_quad quads[]; } ui_quads_op;
typedef struct { uint8_t op; uint32_t w, h; uint64_t id; } ui_page_op;
typedef struct { uint8_t op; ui_region region; uint64_t id; uint8_t pixels[]; } ui_region_op;
typedef struct { uint8_t op; uint64_t id; } ui_simple_op;
typedef struct { uint8_t op; uint32_t w, h; uint64_t id; size_t count, levels, batch_count; ui_batch batches[]; } ui_view_op;

// Send one quad, in the record of its predecessor when nothing came between.
static void ui_send(const ui_view *v, size_t index)
{
    const eng_stream *stream = &eng_recording->sections[ENG_OVERLAY];
    if (eng_recording->quads) {
        ui_quads_op *last = (void *)(stream->data + eng_recording->quads - 1);
        if ((char *)(last->quads + last->count) == stream->data + stream->count && last->id == v->id &&
            last->first + last->count == index) {
            ++last->count;
            memcpy(eng_append(ENG_OVERLAY, sizeof(ui_quad)), v->items + index, sizeof(ui_quad));
            return;
        }
    }
    eng_recording->quads = stream->count + 1;
    ui_quads_op *op = eng_append(ENG_OVERLAY, sizeof(*op) + sizeof(ui_quad));
    op->op = UI_OP_QUADS;
    op->first = (uint32_t)index;
    op->count = 1;
    op->id = v->id;
    memcpy(op->quads, v->items + index, sizeof(ui_quad));
}

static void ui_drop_pages(ui_view *v)
{
    if (v->page_count)
        ENG_RECORD(ENG_OVERLAY, ui_simple_op, UI_OP_DROP_PAGES, v->id);
    v->page_count = 0;
    if (UI_TEXT) {
    if (v->glyphs)
        g_hash_table_remove_all(v->glyphs);
    }
    if (UI_IMAGE) {
    if (v->images)
        g_hash_table_remove_all(v->images);
    }
    if (UI_ICON) {
    if (v->icons)
        g_hash_table_remove_all(v->icons);
    }
}
static void ui_release(ui_view *v)
{
    if (!v)
        return;
    ui_drop_pages(v);
    ENG_RECORD(ENG_OVERLAY, ui_simple_op, UI_OP_RELEASE, v->id);
    if (UI_TEXT) {
    if (v->glyphs)
        g_hash_table_destroy(v->glyphs);
    }
    if (UI_IMAGE) {
    if (v->images)
        g_hash_table_destroy(v->images);
    }
    if (UI_ICON) {
    if (v->icons)
        g_hash_table_destroy(v->icons);
    }
    free(v->items);
    free(v->patch);
    free(v->slots);
    free(v->batches);
    free(v->pages);
    free(v);
}
static ui_page *ui_page_new(ui_view *v, unsigned w, unsigned h)
{
    v->pages = eng_reserve(v->pages, &v->page_capacity, v->page_count + 1, sizeof(ui_page));
    ui_page *p = v->pages + v->page_count++;
    *p = (ui_page){.w = w, .h = h};
    ENG_RECORD(ENG_OVERLAY, ui_page_op, UI_OP_PAGE, w, h, v->id);
    return p;
}
static ui_region *ui_pack(ui_view *v, unsigned w, unsigned h)
{
    ui_page *p = v->page_count ? v->pages + v->page_count - 1 : NULL;
    if (p && p->x + w + 2 > p->w) {
        p->y += p->row;
        p->x = p->row = 0;
    }
    if (!p || w + 2 > p->w || p->y + h + 2 > p->h)
        p = ui_page_new(v, w + 2 > 1024 ? w + 2 : 1024, h + 2 > 1024 ? h + 2 : 1024);
    ui_region *r = malloc(sizeof(*r));
    if (!r)
        eng_error("UI region allocation failed");
    *r = (ui_region){v->page_count - 1, p->x + 1, p->y + 1, w, h, 0, 0};
    p->x += w + 2;
    if (p->row < h + 2)
        p->row = h + 2;
    return r;
}
// Transparent pixels of a new region, to fill before the next record.
static uint8_t *ui_raster(const ui_view *v, const ui_region *r)
{
    const size_t bytes = 4 * r->w * (size_t)r->h;
    ui_region_op *op = eng_append(ENG_OVERLAY, sizeof(*op) + bytes);
    op->op = UI_OP_REGION;
    op->region = *r;
    op->id = v->id;
    return memset(op->pixels, 0, bytes);
}
static void ui_rgba(float *out, ui_paint c)
{
    out[3] = c.a / 255.f;
    out[0] = eng_linear(c.r) * out[3];
    out[1] = eng_linear(c.g) * out[3];
    out[2] = eng_linear(c.b) * out[3];
}
static ui_quad *ui_emit_clip(ui_view *v, uint32_t link)
{
    size_t i = link - 1;
    if (v->patching && i >= v->editing.first && i < v->count && i < v->editing.end)
        return v->patch + i - v->editing.first;
    return v->items + i;
}

static uint32_t ui_emit(ui_view *v, ui_quad q, uint32_t page, bool draw)
{
    q.encode = v->encode && !v->depth;
    ui_draw_slot slot = {.page = page, .depth = v->depth};
    if (draw) {
        float x = 0, y = 0, right = v->w, bottom = v->h;
        for (uint32_t link = q.clip; link;) {
            ui_quad *parent = ui_emit_clip(v, link);
            x = fmaxf(x, parent->rect[0] + parent->border[3]);
            y = fmaxf(y, parent->rect[1] + parent->border[0]);
            right = fminf(right, parent->rect[0] + parent->rect[2] - parent->border[1]);
            bottom = fminf(bottom, parent->rect[1] + parent->rect[3] - parent->border[2]);
            link = parent->clip;
        }
        float extra = q.blur * 2;
        draw = right > x && bottom > y && q.rect[0] - extra < right && q.rect[1] - extra < bottom &&
               q.rect[0] + q.rect[2] + extra > x && q.rect[1] + q.rect[3] + extra > y;
        if (!draw && (q.texture || q.blur))
            return 0;
        slot.scissor = (SDL_Rect){(int)x, (int)y, (int)ceilf(right) - (int)x, (int)ceilf(bottom) - (int)y};
    }
    slot.draw = draw;
    size_t index = v->count++;
    if (v->patching) {
        if (index >= v->editing.end) {
            v->patch_failed = true;
            return 0;
        }
        ui_draw_slot prior = v->slots[index];
        v->patch_failed |= prior.draw != draw || (draw && (prior.page != page || prior.depth != slot.depth ||
                           memcmp(&prior.scissor, &slot.scissor, sizeof(SDL_Rect))));
        v->patch[index - v->editing.first] = q;
        return index + 1;
    }
    v->items = eng_reserve(v->items, &v->capacity, v->count, sizeof(ui_quad));
    v->slots = eng_reserve(v->slots, &v->slot_capacity, v->count, sizeof(*v->slots));
    if (index >= v->retained_count || memcmp(v->items + index, &q, sizeof(q))) {
        v->items[index] = q;
        ui_send(v, index);
    }
    v->slots[index] = slot;
    if (draw) {
        ui_batch *last = v->batch_count ? v->batches + v->batch_count - 1 : NULL;
        if (!v->clear && last && last->page == page && last->depth == v->depth &&
            !memcmp(&last->scissor, &slot.scissor, sizeof(SDL_Rect)) && last->first + last->count == index)
            last->count++;
        else {
            v->batches = eng_reserve(v->batches, &v->batch_capacity, v->batch_count + 1, sizeof(ui_batch));
            v->batches[v->batch_count++] = (ui_batch){index, 1, page, v->depth, v->clear, slot.scissor};
            v->clear = false;
        }
    }
    return index + 1;
}
static void ui_sprite(ui_view *v, ui_region *r, float x, float y, float w, float h, ui_paint tint,
                      uint32_t clip)
{
    ui_page *p = v->pages + r->page;
    ui_quad q = {.rect = {x, y, w, h},
                 .uv = {r->x / (float)p->w, r->y / (float)p->h, r->w / (float)p->w, r->h / (float)p->h},
                 .texture = 1,
                 .clip = clip};
    ui_rgba(q.fill, tint);
    ui_emit(v, q, r->page, true);
}
static ui_region *ui_icon_region(ui_view *v, uint8_t name, unsigned pixels)
{
    if (!v->icons)
        v->icons = g_hash_table_new_full(g_direct_hash, g_direct_equal, NULL, free);
    gpointer key = GUINT_TO_POINTER((pixels << 8) | name);
    ui_region *r = g_hash_table_lookup(v->icons, key);
    if (r)
        return r;

    r = ui_pack(v, pixels, pixels);
    uint8_t *data = ui_raster(v, r);
    cairo_surface_t *surface =
        cairo_image_surface_create_for_data(data, CAIRO_FORMAT_ARGB32, pixels, pixels, pixels * 4);
    cairo_t *cr = cairo_create(surface);
    cairo_scale(cr, pixels / 24.0, pixels / 24.0);
    cairo_set_source_rgba(cr, 1, 1, 1, 1);
    cairo_set_line_width(cr, 2);
    cairo_set_line_cap(cr, CAIRO_LINE_CAP_ROUND);
    cairo_set_line_join(cr, CAIRO_LINE_JOIN_ROUND);
    ui_icon_path(cr, name);
    cairo_stroke(cr);
    if (cairo_status(cr) != CAIRO_STATUS_SUCCESS)
        eng_error("UI icon rasterization failed");
    cairo_destroy(cr);
    cairo_surface_flush(surface);
    cairo_surface_destroy(surface);
    g_hash_table_insert(v->icons, key, r);
    return r;
}

static void ui_icon(ui_view *v, ui_node *n, float x, float y, uint32_t clip)
{
    ui_layout b = n->box;
    float width = b.cw * v->scale, height = b.ch * v->scale;
    bool leading = ui_leading_icon(n);
    float size = roundf(fminf(ui_icon_size(&n->style) * v->scale, leading ? height : fminf(width, height)));
    if (size < 1)
        return;
    // Keep masks within a standard atlas page, even for oversized UI nodes.
    unsigned pixels = (unsigned)fminf(size, 1022);
    ui_region *r = ui_icon_region(v, n->style.icon, pixels);
    float at = (width - size) / 2;
    if (leading) {
        // Against the text, wherever it is aligned.
        float text = b.ew * v->scale, gap = UI_LEADING_GAP * v->scale;
        bool rtl = n->font.direction == 2;
        unsigned align = n->style.align;
        float left = align == 2 ? (width - text) / 2 : (align == 1) != rtl ? width - text : 0;
        at = rtl ? left + text + gap : left - gap - size;
    }
    ui_sprite(v, r, roundf(x + at), roundf(y + (height - size) / 2), size, size,
              n->color, clip);
}
static ui_region *ui_glyph(ui_view *v, PangoFont *font, uint32_t glyph)
{
    cairo_scaled_font_t *face = pango_cairo_font_get_scaled_font(PANGO_CAIRO_FONT(font));
    ui_key key = {face, glyph, v->scale};
    if (!v->glyphs)
        v->glyphs = g_hash_table_new_full(ui_hash, ui_equal, ui_drop_key, free);
    ui_region *r = g_hash_table_lookup(v->glyphs, &key);
    if (r)
        return r;
    PangoRectangle ink;
    pango_font_get_glyph_extents(font, glyph, &ink, NULL);
    float scale = v->scale / PANGO_SCALE;
    int x = floorf(ink.x * scale) - 1, y = floorf(ink.y * scale) - 1;
    int w = ceilf((ink.x + ink.width) * scale) - x + 1, h = ceilf((ink.y + ink.height) * scale) - y + 1;
    if (w < 1 || h < 1 || w > 8192 || h > 8192)
        return NULL;
    r = ui_pack(v, w, h);
    r->left = x;
    r->top = y;
    cairo_surface_t *surface =
        cairo_image_surface_create_for_data(ui_raster(v, r), CAIRO_FORMAT_ARGB32, w, h, w * 4);
    cairo_t *cr = cairo_create(surface);
    cairo_set_source_rgba(cr, 1, 1, 1, 1);
    cairo_translate(cr, -x, -y);
    cairo_scale(cr, v->scale, v->scale);
    PangoGlyphInfo info = {.glyph = glyph};
    int cluster = 0;
    PangoGlyphString single = {.num_glyphs = 1, .glyphs = &info, .log_clusters = &cluster};
    pango_cairo_show_glyph_string(cr, font, &single);
    cairo_destroy(cr);
    cairo_surface_flush(surface);
    cairo_surface_destroy(surface);
    ui_key *saved = malloc(sizeof(*saved));
    if (!saved)
        eng_error("UI glyph allocation failed");
    *saved = key;
    cairo_scaled_font_reference(face);
    g_hash_table_insert(v->glyphs, saved, r);
    return r;
}
static void ui_label(ui_view *v, ui_node *n, float x, float y, uint32_t clip)
{
    PangoLayoutIter *it = pango_layout_get_iter(UI_EDIT ? ui_display_layout(n) : n->paragraph);
    float scale = v->scale / PANGO_SCALE;
    unsigned line = 0;
    do {
        PangoLayoutRun *run = pango_layout_iter_get_run_readonly(it);
        if (!run) {
            if (n->style.lines && ++line >= n->style.lines)
                break;
            continue;
        }
        PangoRectangle logical;
        pango_layout_iter_get_run_extents(it, NULL, &logical);
        float pen = x + logical.x * scale, base = y + pango_layout_iter_get_run_baseline(it) * scale;
        if (n->line_width < 0)
            pen += (n->box.cw - n->box.ew) * v->scale *
                   (n->style.align == 2   ? .5f
                    : n->style.align == 1 ? 1
                                          : 0);
        for (int i = 0; i < run->glyphs->num_glyphs; i++) {
            PangoGlyphInfo g = run->glyphs->glyphs[i];
            if (g.glyph != PANGO_GLYPH_EMPTY) {
                ui_region *r = ui_glyph(v, run->item->analysis.font, g.glyph);
                if (r)
                    ui_sprite(v, r, roundf(pen + g.geometry.x_offset * scale) + r->left,
                              roundf(base + g.geometry.y_offset * scale) + r->top, r->w, r->h, n->color,
                              clip);
            }
            pen += g.geometry.width * scale;
        }
    } while (pango_layout_iter_next_run(it));
    pango_layout_iter_free(it);
}
static void ui_image(ui_view *v, ui_node *n, float x, float y, uint32_t clip)
{
    if (!n->bitmap)
        return;
    if (!v->images)
        v->images = g_hash_table_new_full(g_str_hash, g_str_equal, g_free, free);
    char *key = g_strdup_printf("%lld:%s", (long long)n->stamp, n->strings[0]);
    ui_region *r = g_hash_table_lookup(v->images, key);
    if (!r) {
        unsigned w = gdk_pixbuf_get_width(n->bitmap), h = gdk_pixbuf_get_height(n->bitmap);
        if (w > 8192 || h > 8192) {
            g_free(key);
            return;
        }
        r = ui_pack(v, w, h);
        g_hash_table_insert(v->images, key, r);
        uint8_t *pixels = ui_raster(v, r);
        int channels = gdk_pixbuf_get_n_channels(n->bitmap);
        for (unsigned j = 0; j < h; j++) {
            const uint8_t *src = gdk_pixbuf_read_pixels(n->bitmap) + j * gdk_pixbuf_get_rowstride(n->bitmap);
            uint8_t *dst = pixels + 4 * (j * (size_t)w);
            for (unsigned i = 0; i < w; i++, src += channels, dst += 4) {
                dst[3] = channels == 4 ? src[3] : 255;
                for (int k = 0; k < 3; k++)
                    dst[k] = roundf(eng_linear(src[k]) * dst[3]);
            }
        }
    } else
        g_free(key);
    float cw = n->box.cw * v->scale, ch = n->box.ch * v->scale;
    float sx = cw / r->w, sy = ch / r->h;
    if (n->style.fit != 2)
        sx = sy = n->style.fit == 3 ? v->scale : n->style.fit == 1 ? fmaxf(sx, sy) : fminf(sx, sy);
    float w = sx * r->w, h = sy * r->h;
    if (w > cw || h > ch)
        clip = ui_emit(v, (ui_quad){.rect = {x, y, cw, ch}, .clip = clip}, 0, false);
    ui_sprite(v, r, x + (cw - w) / 2, y + (ch - h) / 2, w, h, n->style.tint, clip);
}
static void ui_paint_switch(ui_view *v, const ui_node *n, ui_quad box, uint32_t clip)
{
    const ui_control c = n->style.control;
    const float k = v->scale, width = box.rect[2], height = box.rect[3];
    const float inset = 10 * k;
    const float size = fminf(16 * k, fminf(height, (width - 2 * inset) / 2));
    if (size <= 6 * k)
        return;
    const float length = size * 2;
    ui_quad track = {.rect = {box.rect[0] + width - inset - length,
                             box.rect[1] + (height - size) / 2, length, size}, .clip = clip};
    const float gap = 2 * k, diameter = size - 2 * gap;
    ui_quad thumb = {.rect = {track.rect[0] + gap + (c.checked ? length - size : 0),
                             track.rect[1] + gap, diameter, diameter}, .clip = clip};
    for (int i = 0; i < 4; i++) {
        track.radius[i] = size / 2;
        thumb.radius[i] = diameter / 2;
    }
    ui_paint muted = n->color;
    muted.a /= 3;
    ui_rgba(track.fill, c.checked ? c.accent : muted);
    ui_rgba(thumb.fill, n->color);
    ui_emit(v, track, 0, true);
    ui_emit(v, thumb, 0, true);
}

static void ui_paint_slider(ui_view *v, const ui_node *n, ui_quad box, uint32_t clip)
{
    const ui_control c = n->style.control;
    const float k = v->scale, width = box.rect[2], height = box.rect[3];
    const float thumb_size = ui_slider_thumb(n->box.w, n->box.h) * k;
    const float travel = fmaxf(0, width - thumb_size);
    const float fraction = ui_slider_fraction(c);
    const float track_height = fminf(5 * k, thumb_size);
    const float start = box.rect[0] + thumb_size / 2;
    const float center = box.rect[1] + height / 2;
    ui_quad track = {.rect = {start, center - track_height / 2, travel, track_height}, .clip = clip};
    ui_quad thumb = {.rect = {box.rect[0] + travel * fraction, center - thumb_size / 2,
                             thumb_size, thumb_size}, .clip = clip};
    for (int i = 0; i < 4; i++) {
        track.radius[i] = track_height / 2;
        thumb.radius[i] = thumb_size / 2;
        thumb.border[i] = fminf(2 * k, thumb_size / 4);
    }
    const ui_palette *palette = &(n->style.theme ? n->theme : n->inherited.theme)->palette;
    ui_rgba(track.fill, palette->border);
    if (travel > 0) {
        ui_emit(v, track, 0, true);
        track.rect[2] *= fraction;
        if (track.rect[2] > 0) {
            for (int i = 0; i < 4; i++)
                track.radius[i] = fminf(track.radius[i], track.rect[2] / 2);
            ui_rgba(track.fill, n->color);
            ui_emit(v, track, 0, true);
        }
    }
    ui_rgba(thumb.fill, palette->surface);
    ui_rgba(thumb.stroke, n->hover || n->pressed ? palette->focus : n->color);
    if (n->pressed)
        ui_rgba(thumb.fill, n->color);
    ui_emit(v, thumb, 0, true);
}

static uint32_t ui_paint_parts(ui_view *v, ui_node *n, float px, float py, uint32_t clip)
{
    ui_style *s = &n->style;
    ui_layout b = n->box;
    float k = v->scale, x = px + b.x * k, y = py + b.y * k;
    float w = roundf(x + b.w * k) - roundf(x), h = roundf(y + b.h * k) - roundf(y);
    ui_quad q = {.rect = {roundf(x), roundf(y), w, h}, .clip = clip};
    if (UI_WIDGETS && s->widget.kind == UI_WIDGET_SPLIT_HANDLE) {
        // A thin line in the middle of what the pointer can hold.
        const ui_node *pane = ui_parent(n);
        const int axis = pane && pane->style.widget.axis == 1;
        const float whole = q.rect[2 + axis];
        const float line = fminf(whole, fmaxf(1, roundf((n->hover || n->pressed ? 3 : 1) * k)));
        q.rect[axis] += floorf((whole - line) / 2);
        q.rect[2 + axis] = axis ? (h = line) : (w = line);
    }
    float factor = 1;
    for (int i = 0; i < 4; i++) {
        float sum = (s->radius.v[i] + s->radius.v[(i + 1) % 4]) * k;
        if (sum > 0)
            factor = fminf(factor, (i % 2 ? h : w) / sum);
        q.border[i] = s->border.width.v[i] * k;
    }
    for (int i = 0; i < 4; i++)
        q.radius[i] = s->radius.v[i] * k * factor;
    if (s->shadow.color.a) {
        ui_quad shadow = q;
        shadow.rect[0] += s->shadow.x * k;
        shadow.rect[1] += s->shadow.y * k;
        shadow.blur = s->shadow.blur * k;
        ui_rgba(shadow.fill, s->shadow.color);
        ui_rgba(shadow.stroke, s->shadow.color);
        ui_emit(v, shadow, 0, true);
    }
    if (n->outline.a && n->focus_width > 0) {
        ui_quad ring = q;
        float extent = (n->focus_width + n->focus_offset) * k;
        for (int i = 0; i < 4; i++) {
            ring.rect[i] += i < 2 ? -extent : 2 * extent;
            ring.radius[i] += extent;
            ring.border[i] = n->focus_width * k;
        }
        ui_rgba(ring.stroke, n->outline);
        ui_emit(v, ring, 0, true);
    }
    ui_rgba(q.fill, s->bg);
    ui_rgba(q.stroke, s->border.color);
    const bool ring = s->control.role == 5 && s->control.check_style == 2;
    bool visible = !ring && w > 0 && h > 0 && (s->bg.a || s->border.color.a);
    if (visible || s->appearance.overflow || s->image) {
        uint32_t idx = ui_emit(v, q, 0, visible);
        if (s->appearance.overflow || s->image)
            clip = idx;
    }
    if (UI_WIDGETS && s->widget.kind == UI_WIDGET_TABS) {
        const ui_recipe_base *band = ui_tabs_band(n);
        ui_quad quad = {.rect = {roundf(x + b.cx * k), roundf(y + b.cy * k), roundf(n->tab_width * k),
                                 roundf(n->tab_height * k)}, .clip = clip};
        for (int i = 0; i < 4; i++) {
            quad.radius[i] = band->radius * k;
            quad.border[i] = band->border.width.v[i] * k;
        }
        ui_rgba(quad.fill, band->background);
        ui_rgba(quad.stroke, band->border.color);
        ui_emit(v, quad, 0, true);
    }
    if (ring) {
        // The border gives the width of the band, a seventh of the size without one.
        if (w > 0 && h > 0) {
            float band = s->border.width.v[0] > 0 ? s->border.width.v[0] * k : fminf(w, h) / 7;
            ui_quad dial = {.rect = {q.rect[0], q.rect[1], w, h}, .clip = clip, .uv = {0, band}};
            dial.uv[0] = s->control.max > 0 ? fminf(1, fmaxf(0, s->control.value / s->control.max)) : 0;
            ui_rgba(dial.fill, n->color);
            ui_rgba(dial.stroke, s->bg);
            ui_emit(v, dial, 0, true);
        }
    } else if (s->control.role == 5 && w > 0 && h > 0 && s->control.max > 0) {
        float width = w * fminf(1, fmaxf(0, s->control.value / s->control.max));
        if (width > 0) {
            ui_quad progress = q;
            progress.rect[2] = width;
            for (int i = 0; i < 4; i++)
                progress.radius[i] = fminf(progress.radius[i], fminf(width, h) / 2);
            ui_rgba(progress.fill, n->color);
            ui_emit(v, progress, 0, true);
        }
    } else if (s->control.role == 2 && s->control.check_style == 1) {
        ui_paint_switch(v, n, q, clip);
    } else if (s->control.role == 3 && w > 0 && h > 0) {
        ui_paint_slider(v, n, q, clip);
    } else if (s->control.role == 2) {
        ui_control c = s->control;
        float size = fminf(18 * k, h);
        ui_quad knob = {.rect = {x + 14 * k, y + (h - size) / 2, size, size}, .clip = clip};
        for (int i = 0; i < 4; i++) {
            knob.radius[i] = 4 * k;
            knob.border[i] = 2 * k;
        }
        ui_rgba(knob.stroke, n->color);
        ui_emit(v, knob, 0, true);
        if (c.checked && size > 9 * k) {
            for (int i = 0; i < 4; i++) {
                knob.rect[i] += (i < 2 ? 4 : -8) * k;
                knob.radius[i] = 2 * k;
            }
            ui_rgba(knob.fill, n->color);
            ui_emit(v, knob, 0, true);
        }
    }
    if (UI_TEXT) {
    if (ui_text_content(n)) {
        float tx = x + b.cx * k, ty = y + (b.cy + ui_label_offset(&n->style,b.ch,b.eh)) * k;
        if (UI_EDIT) {
        ui_editor *e = n->editor;
        if (e && e->active) {
            tx -= e->pan * k;
            PangoRectangle pos = ui_caret(n);
            float scale = k / PANGO_SCALE;
            int lo = MIN(e->cursor, e->anchor), hi = MAX(e->cursor, e->anchor);
            if (e->preedit)
                hi = lo + strlen(e->preedit);
            if (lo < hi) {
                int *ranges, count;
                PangoLayoutLine *line = pango_layout_get_line_readonly(ui_display_layout(n), 0);
                pango_layout_line_get_x_ranges(line, lo, hi, &ranges, &count);
                for (int i = 0; i < count; i++) {
                    float top = ty + pos.y * scale, height = pos.height * scale;
                    ui_quad sel = {.rect = {tx + ranges[2*i] * scale,
                        e->preedit ? top + height - k : top,
                        (ranges[2*i+1] - ranges[2*i]) * scale, e->preedit ? k : height}, .clip = clip};
                    ui_rgba(sel.fill, e->preedit ? n->color : (ui_paint){62, 120, 224, 180});
                    ui_emit(v, sel, 0, true);
                }
                g_free(ranges);
            }
            ui_quad caret = {.rect = {tx + pos.x * scale, ty + pos.y * scale,
                                     fmaxf(1, k), pos.height * scale}, .clip = clip};
            ui_rgba(caret.fill, n->color);
            ui_emit(v, caret, 0, true);
        }
        }
        ui_label(v, n, tx, ty, clip);
    }
    }
    if (UI_IMAGE) {
    if (s->image)
        ui_image(v, n, x + b.cx * k, y + b.cy * k, clip);
    }
    if (UI_ICON) {
    if (s->icon)
        ui_icon(v, n, x + b.cx * k, y + b.cy * k, clip);
    }
    return clip;
}

static void ui_paint_node(ui_view *v, ui_node *n, float px, float py, uint32_t clip)
{
    ui_style *s = &n->style;
    ui_layout b = n->box;
    if (s->appearance.visibility || !s->appearance.opacity)
        return;
    n->paint_order = ++ui_paint_order;
    float k = v->scale, x = px + b.x * k, y = py + b.y * k;
    bool group = s->appearance.opacity < 1, prior = v->clear;
    size_t start = v->batch_count;
    if (group) {
        if (++v->depth > v->levels)
            v->levels = v->depth;
        v->clear = true;
    }
    n->paint = (ui_slice){group ? 0 : v->revision, v->count, 0, v->depth, px, py, clip};
    clip = ui_paint_parts(v, n, px, py, clip);
    n->paint.end = v->count;
    // A stacking change must never affect later flex line formation.
    bool sort = false;
    for (unsigned i = 1; i < n->count; i++)
        if (ui_child(n, i)->style.pos.z < ui_child(n, i - 1)->style.pos.z) {
            sort = true;
            break;
        }
    uint32_t *order = NULL;
    if (sort) {
        order = malloc(n->count * sizeof(*order));
        if (!order)
            eng_error("UI stacking allocation failed");
        memcpy(order, ui_children + n->first, n->count * sizeof(*order));
        qsort(order, n->count, sizeof(*order), ui_z);
    }
    for (unsigned i = 0; i < n->count; i++) {
        ui_node *child = sort ? ui_nodes + order[i] : ui_child(n, i);
        if (!child->style.control.overlay)
            ui_paint_node(v, child, x - n->offset[0] * k, y - ui_translation(n, 1) * k, clip);
    }
    free(order);
    if (group) {
        v->depth--;
        v->clear = prior;
        if (v->batch_count > start) {
            float a = s->appearance.opacity;
            ui_emit(
                v,
                (ui_quad){.rect = {0, 0, v->w, v->h}, .fill = {a, a, a, a}, .uv = {0, 0, 1, 1}, .texture = 1},
                UINT32_MAX, true);
        }
    }
}
static bool ui_patch_view(eng_window *window)
{
    ui_view *v = window->ui;
    if (!v || !ui_paint_count || v->scale != window->ui_scale)
        return false;
    for (size_t i = 0; i < ui_paint_count; i++) {
        ui_node *n = ui_lookup(ui_paints[i]);
        if (!n || n->window != window->id)
            continue;
        ui_slice part = n->paint;
        if (part.revision != v->revision || n->style.appearance.visibility || n->style.appearance.opacity != 1)
            return false;
        v->patch = eng_reserve(v->patch, &v->patch_capacity, part.end - part.first, sizeof(*v->patch));
        v->editing = part;
        v->patching = true;
        v->patch_failed = false;
        size_t count = v->count;
        v->count = part.first;
        v->depth = part.depth;
        ui_paint_parts(v, n, part.x, part.y, part.clip);
        bool failed = v->patch_failed || v->count != part.end;
        v->patching = false;
        v->count = count;
        v->depth = 0;
        if (failed)
            return false;
        for (size_t j = part.first; j < part.end; j++) {
            ui_quad *item = v->patch + j - part.first;
            if (memcmp(v->items + j, item, sizeof(*item))) {
                v->items[j] = *item;
                ui_send(v, j);
            }
        }
        window->invalidated = true;
    }
    return true;
}

static void ui_rebuild(eng_window *window, uint32_t *roots, size_t count)
{
    window->invalidated = true;
    if (!count) {
        ui_release(window->ui);
        window->ui = NULL;
        return;
    }
    if (!window->size.width || !window->size.pixel_width || !window->size.pixel_height)
        return;
    ui_view *v = window->ui;
    if (!v) {
        window->ui = v = calloc(1, sizeof(*v));
        if (!v)
            eng_error("UI view allocation failed");
        v->id = window->id;
    }
    v->encode = gpu_surface_encodes();
    v->w = window->size.pixel_width;
    v->h = window->size.pixel_height;
    float scale = window->ui_scale;
    if (scale != v->scale || v->page_count > 16)
        ui_drop_pages(v);
    v->scale = scale;
    ++v->revision;
    v->retained_count = v->count;
    v->count = v->batch_count = 0;
    for (size_t i = 0; i < count; i++)
        ui_paint_node(v, ui_nodes + roots[i], 0, 0, 0);
    ui_input *input = window->routing;
    if (input)
        for (size_t i = 0; i < input->overlay_count; i++) {
            ui_node *n = ui_nodes + input->overlays[i];
            ui_paint_node(v, n, (n->screen_x - n->box.x) * scale, (n->screen_y - n->box.y) * scale, 0);
        }
    if (v->batch_count && !v->page_count)
        ui_page_new(v, 1, 1);
    const size_t bytes = v->batch_count * sizeof(ui_batch);
    ui_view_op *op = eng_append(ENG_OVERLAY, sizeof(*op) + bytes);
    *op = (ui_view_op){UI_OP_VIEW, v->w, v->h, v->id, v->count, v->levels, v->batch_count};
    if (bytes) memcpy(op->batches, v->batches, bytes);
}

/* The renderer's side. */

typedef struct {
    gpu_image *gpu;
    unsigned w, h, top, bottom; // rows to upload
    uint8_t *pixels;
} ui_atlas;
typedef struct ui_layer {
    ui_quad *items;
    ui_batch *batches;
    ui_atlas *pages;
    gpu_image **groups;
    size_t count, capacity, batch_count, batch_capacity, page_count, page_capacity, levels, group_count, group_capacity;
    unsigned w, h;
    gpu_mirror mirror;
} ui_layer;

static void ui_drop_groups(ui_layer *layer)
{
    while (layer->group_count)
        gpu_retire_image(&layer->groups[--layer->group_count]);
}
static void ui_drop_atlas(ui_layer *layer)
{
    for (; layer->page_count; --layer->page_count) {
        ui_atlas *page = &layer->pages[layer->page_count - 1];
        if (page->gpu) gpu_retire_image(&page->gpu);
        free(page->pixels);
    }
}
// Drop the copies on the device. The next draw makes them again.
static void ui_unload_layer(ui_layer *layer)
{
    if (!layer)
        return;
    ui_drop_groups(layer);
    for (size_t i = 0; i < layer->page_count; i++) {
        ui_atlas *page = &layer->pages[i];
        if (page->gpu) gpu_retire_image(&page->gpu);
        page->top = 0;
        page->bottom = page->h;
    }
    gpu_release_mirror(&layer->mirror);
}
static void ui_release_layer(ui_layer *layer)
{
    if (!layer)
        return;
    if (gpu.device)
        ui_unload_layer(layer);
    ui_drop_atlas(layer);
    for (unsigned i = 0; i < GPU_FRAMES; ++i)
        free(layer->mirror.frames[i].dirty);
    free(layer->items);
    free(layer->batches);
    free(layer->pages);
    free(layer->groups);
    free(layer);
}

static eng_target *ui_target(uint64_t id)
{
    for (size_t i = 0; i < eng_screen_count; i++)
        if (eng_screens[i].id == id)
            return &eng_screens[i];
    return eng_find_target(id);
}

static void ui_replay(const eng_stream *stream)
{
    for (const char *at = stream->data, *end = at + stream->count; at < end;) {
        // Every record starts with its kind. Its target can be gone.
        const uint8_t kind = *(const uint8_t *)at;
        size_t bytes;
        uint64_t id;
        switch (kind) {
        case UI_OP_QUADS: {
            const ui_quads_op *op = (const void *)at;
            bytes = sizeof(*op) + op->count * sizeof(ui_quad);
            id = op->id;
            break;
        }
        case UI_OP_PAGE:
            bytes = sizeof(ui_page_op);
            id = ((const ui_page_op *)(const void *)at)->id;
            break;
        case UI_OP_REGION: {
            const ui_region_op *op = (const void *)at;
            bytes = sizeof(*op) + 4 * op->region.w * (size_t)op->region.h;
            id = op->id;
            break;
        }
        case UI_OP_VIEW: {
            const ui_view_op *op = (const void *)at;
            bytes = sizeof(*op) + op->batch_count * sizeof(ui_batch);
            id = op->id;
            break;
        }
        default:
            bytes = sizeof(ui_simple_op);
            id = ((const ui_simple_op *)(const void *)at)->id;
        }
        const void *record = at;
        at += eng_align(bytes);
        eng_target *target = ui_target(id);
        if (!target)
            continue;
        ui_layer *layer = target->ui;
        if (kind == UI_OP_RELEASE) {
            ui_release_layer(layer);
            target->ui = NULL;
            continue;
        }
        if (!layer && !(layer = target->ui = calloc(1, sizeof(*layer))))
            eng_error("UI layer allocation failed");
        switch (kind) {
        case UI_OP_QUADS: {
            const ui_quads_op *op = record;
            layer->items = eng_reserve(layer->items, &layer->capacity, (size_t)op->first + op->count, sizeof(ui_quad));
            memcpy(layer->items + op->first, op->quads, op->count * sizeof(ui_quad));
            for (uint32_t i = 0; i < op->count; i++)
                gpu_touch(&layer->mirror, op->first + i);
            break;
        }
        case UI_OP_PAGE: {
            const ui_page_op *op = record;
            layer->pages = eng_reserve(layer->pages, &layer->page_capacity, layer->page_count + 1, sizeof(ui_atlas));
            ui_atlas *page = &layer->pages[layer->page_count++];
            *page = (ui_atlas){.w = op->w, .h = op->h, .top = op->h, .pixels = calloc(op->w * (size_t)op->h, 4)};
            if (!page->pixels)
                eng_error("UI atlas allocation failed");
            break;
        }
        case UI_OP_REGION: {
            const ui_region_op *op = record;
            const ui_region r = op->region;
            ui_atlas *page = &layer->pages[r.page];
            for (uint32_t i = 0; i < r.h; i++)
                memcpy(page->pixels + 4 * ((r.y + i) * (size_t)page->w + r.x), op->pixels + 4 * (i * (size_t)r.w), 4 * r.w);
            // Include the transparent border that filtering reads.
            if (page->top > r.y - 1)
                page->top = r.y - 1;
            if (page->bottom < r.y + r.h + 1)
                page->bottom = r.y + r.h + 1;
            break;
        }
        case UI_OP_DROP_PAGES:
            ui_drop_atlas(layer);
            break;
        default: {
            const ui_view_op *op = record;
            if (layer->w != op->w || layer->h != op->h)
                ui_drop_groups(layer);
            layer->w = op->w;
            layer->h = op->h;
            layer->count = op->count;
            layer->levels = op->levels;
            layer->batch_count = op->batch_count;
            layer->batches = eng_reserve(layer->batches, &layer->batch_capacity, op->batch_count, sizeof(ui_batch));
            if (op->batch_count)
                memcpy(layer->batches, op->batches, op->batch_count * sizeof(ui_batch));
        }
        }
    }
}
// Copy the changed bands of the atlas pages.
static void ui_upload_pages(ui_layer *v)
{
    for (size_t i = 0; i < v->page_count; i++) {
        ui_atlas *p = v->pages + i;
        if (!p->gpu)
            p->gpu = gpu_new_image(VK_FORMAT_R8G8B8A8_UNORM, VK_IMAGE_USAGE_TRANSFER_DST_BIT, p->w, p->h);
        if (p->top < p->bottom) {
            const unsigned h = p->bottom - p->top;
            const size_t bytes = 4 * p->w * (size_t)h;
            gpu_slice staging = gpu_new_slice(bytes, GPU_MAPPED);
            memcpy(staging.data, p->pixels + 4 * (size_t)p->top * p->w, bytes);
            gpu_transition(p->gpu, GPU_COPY_TARGET, false);
            gpu_flush_barriers();
            vkCmdCopyBufferToImage(gpu.commands, staging.buffer, p->gpu->handle,
                VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &(VkBufferImageCopy){
                    .bufferOffset = staging.offset, .imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1},
                    .imageOffset = {0, (int32_t)p->top, 0}, .imageExtent = {p->w, h, 1}});
            gpu_retire(&staging);
            p->top = p->h;
            p->bottom = 0;
        }
        gpu_transition(p->gpu, GPU_SAMPLED, false);
    }
}
static void ui_draw(eng_target *window, gpu_image *surface, eng_rect rect)
{
    ui_layer *v = window->ui;
    if (!v || !v->batch_count)
        return;
    if (!rect.w || !rect.h) return;
    // A window that just resized gets its UI with the next packet.
    if (window->swapchain.surface && (v->w != surface->width || v->h != surface->height))
        return;
    ui_upload_pages(v);
    v->groups = eng_reserve(v->groups, &v->group_capacity, v->levels, sizeof(*v->groups));
    while (v->group_count < v->levels)
        v->groups[v->group_count++] = gpu_new_image(VK_FORMAT_R8G8B8A8_UNORM, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT, v->w, v->h);
    const gpu_slice buffer = gpu_sync(&v->mirror, v->items, v->count, sizeof(ui_quad));
    unsigned depth = UINT32_MAX;
    for (size_t i = 0; i < v->batch_count; i++) {
        const ui_batch batch = v->batches[i];
        if (depth != batch.depth || batch.clear) {
            if (i)
                gpu_end_pass();
            depth = batch.depth;
            // A pass at one depth samples the group rendered just above it.
            if (depth < v->levels && v->groups[depth]->use == GPU_ATTACHMENT)
                gpu_transition(v->groups[depth], GPU_SAMPLED, false);
            gpu_begin_pass(&(gpu_target){.image = depth ? v->groups[depth - 1] : surface,
                                         .load = batch.clear ? GPU_CLEAR : GPU_LOAD}, 1, NULL);
            if (!depth) gpu_viewport(rect.x,rect.y,rect.w,rect.h);
            eng_bind_pipeline(ENG_QUADS, depth != 0, false);
            gpu_bind(GPU_QUADS, buffer);
        }
        eng_rect area = depth ? (eng_rect){0,0,v->w,v->h} : rect;
        float sx = (float)area.w/v->w, sy = (float)area.h/v->h;
        uint32_t left = roundf(batch.scissor.x*sx), top = roundf(batch.scissor.y*sy);
        gpu_scissor(area.x+left,area.y+top,
                    roundf((batch.scissor.x+batch.scissor.w)*sx)-left,
                    roundf((batch.scissor.y+batch.scissor.h)*sy)-top);
        gpu_bind_image(GPU_TEXTURE, batch.page == UINT32_MAX ? v->groups[depth] : v->pages[batch.page].gpu);
        const struct {
            float width, height;
            uint32_t first, pad;
        } view = {v->w, v->h, batch.first, 0};
        gpu_constants(&view, sizeof(view));
        gpu_draw(6, batch.count);
    }
    gpu_end_pass();
}
