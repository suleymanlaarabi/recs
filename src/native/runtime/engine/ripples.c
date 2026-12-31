// The pattern of every water, drawn once: a tile that repeats without a seam.
// Red is the height, green and blue its slopes, alpha the net of bright lines
// on the crests. The shader reads it twice, so a pixel of water costs little.
enum { ENG_RIPPLE_SIDE = 256, ENG_RIPPLE_LEVELS = 9, ENG_RIPPLE_CELLS = 5 };
static gpu_image *eng_ripples;

static float eng_ripple_height(float x, float y)
{
    // Whole numbers of waves on both axes close the tile.
    static const float waves[][4] = {{1,2,0.3f,0.30f}, {-2,1,1.9f,0.26f}, {2,3,4.1f,0.18f}, {-3,2,0.8f,0.15f}, {4,-1,2.7f,0.11f}};
    const float turn = 6.283185307f, u = x + 0.045f * sinf(turn * (y * 2 + 0.13f)), v = y + 0.045f * sinf(turn * (x * 2 + 0.57f));
    float height = 0;
    for (unsigned i = 0; i < sizeof(waves) / sizeof(*waves); ++i)
        height += waves[i][3] * sinf(turn * (waves[i][0] * u + waves[i][1] * v) + waves[i][2]);
    return 0.5f + 0.5f * height;
}

// Distance to the nearest border between rounded cells, in cells.
static float eng_ripple_border(float x, float y)
{
    const float turn = 6.283185307f;
    const float u = (x + 0.022f * sinf(turn * (y * 3 + 0.2f))) * ENG_RIPPLE_CELLS;
    const float v = (y + 0.022f * sinf(turn * (x * 3 + 0.7f))) * ENG_RIPPLE_CELLS;
    float first = 9, second = 9;
    for (int j = -1; j <= 1; ++j)
        for (int i = -1; i <= 1; ++i) {
            const int cx = (int)floorf(u) + i, cy = (int)floorf(v) + j;
            uint32_t hash = (uint32_t)((cx + 2 * ENG_RIPPLE_CELLS) % ENG_RIPPLE_CELLS) * 73856093u
                ^ (uint32_t)((cy + 2 * ENG_RIPPLE_CELLS) % ENG_RIPPLE_CELLS) * 19349663u;
            hash = (hash ^ hash >> 13) * 1274126177u;
            const float px = (float)cx + 0.15f + 0.7f * (float)(hash >> 8 & 255) / 255 - u;
            const float py = (float)cy + 0.15f + 0.7f * (float)(hash >> 20 & 255) / 255 - v;
            const float d = sqrtf(px * px + py * py);
            if (d < first) { second = first; first = d; }
            else if (d < second) second = d;
        }
    return second - first;
}

static void eng_draw_ripples(uint32_t first, uint32_t last, void *context)
{
    uint8_t *pixel = (uint8_t *)context + (size_t)first * ENG_RIPPLE_SIDE * 4;
    const float step = 1.0f / ENG_RIPPLE_SIDE;
    for (uint32_t y = first; y < last; ++y)
        for (uint32_t x = 0; x < ENG_RIPPLE_SIDE; ++x, pixel += 4) {
            const float u = ((float)x + 0.5f) * step, v = ((float)y + 0.5f) * step, height = eng_ripple_height(u, v);
            const float line = SDL_clamp((0.17f - eng_ripple_border(u, v)) / 0.11f, 0, 1);
            const float values[4] = {height, 0.5f + (eng_ripple_height(u + step, v) - height) * 12,
                0.5f + (eng_ripple_height(u, v + step) - height) * 12, line * line * (3 - 2 * line)};
            for (unsigned k = 0; k < 4; ++k) pixel[k] = (uint8_t)(SDL_clamp(values[k], 0, 1) * 255 + 0.5f);
        }
}

static void eng_prepare_ripples(void)
{
    if (eng_ripples) return;
    uint32_t *all = malloc((size_t)ENG_RIPPLE_SIDE * ENG_RIPPLE_SIDE * 4 * 4 / 3 + 64), *at = all;
    if (!all) eng_error("cannot allocate engine storage");
    recs_parallel_range(eng_draw_ripples, 0, ENG_RIPPLE_SIDE, 16, all);
    for (uint32_t side = ENG_RIPPLE_SIDE; side > 1; side /= 2) {
        const uint8_t *from = (const uint8_t *)at;
        uint8_t *to = (uint8_t *)(at += (size_t)side * side);
        for (uint32_t y = 0; y < side / 2; ++y)
            for (uint32_t x = 0; x < side / 2 * 4; ++x) {
                const uint8_t *p = from + 2 * (size_t)y * side * 4 + x / 4 * 8 + x % 4;
                *to++ = (uint8_t)((p[0] + p[4] + p[side * 4] + p[side * 4 + 4] + 2) / 4);
            }
    }
    eng_ripples = eng_upload_picture(VK_FORMAT_R8G8B8A8_UNORM, all, ENG_RIPPLE_SIDE, ENG_RIPPLE_SIDE, ENG_RIPPLE_LEVELS);
    eng_ripples->tiled = true;
    free(all);
}
