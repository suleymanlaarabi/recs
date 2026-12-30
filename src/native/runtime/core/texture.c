// The pictures of surfaces for the CPU. The renderer has its own copy.
#include <math.h>
#include <stdint.h>

static float linear(uint32_t v)
{
    const float c = v / 255.0f;
    return c <= 0.04045f ? c / 12.92f : powf((c + 0.055f) / 1.055f, 2.4f);
}
static uint8_t coded(float v)
{
    return (uint8_t)((v <= 0.0031308f ? v * 12.92f : 1.055f * powf(v, 1 / 2.4f) - 0.055f) * 255 + 0.5f);
}
static uint32_t wrapped(float v, uint32_t size)
{
    const float at = v - size * floorf(v / size);
    return at >= size ? 0 : (uint32_t)at;
}

// `table` holds a width, a height and where the pixels start for each picture.
// Blends the four pixels around a place in linear light, as the renderer does up close.
void recs_texel(const uint32_t *table, uint32_t picture, float u, float v, uint8_t color[3], float *alpha)
{
    const uint32_t *row = table + 3 * (uint64_t)picture, width = row[0], height = row[1];
    float x = u * width - 0.5f, y = v * height - 0.5f;
    if (!isfinite(x) || !isfinite(y)) x = y = 0;
    const float left = floorf(x), top = floorf(y), fx = x - left, fy = y - top;
    float sum[4] = {0};
    for (unsigned i = 0; i < 4; ++i) {
        const float weight = (i & 1 ? fx : 1 - fx) * (i & 2 ? fy : 1 - fy);
        const uint32_t px = wrapped(left + (i & 1), width), py = wrapped(top + (i >> 1), height);
        const uint32_t pixel = table[row[2] + (uint64_t)py * width + px];
        for (unsigned k = 0; k < 3; ++k) sum[k] += weight * linear(pixel >> 8 * k & 255);
        sum[3] += weight * (pixel >> 24) / 255;
    }
    for (unsigned k = 0; k < 3; ++k) color[k] = coded(sum[k]);
    *alpha = sum[3];
}
