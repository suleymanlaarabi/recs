// Textures and fixed geometry sent to the GPU.

// The pictures of surfaces, with every smaller level.
static gpu_image **eng_images;
typedef struct { const uint32_t *from; uint32_t *to; uint32_t width, height; const float *linear; } eng_halving;
static void eng_halve(uint32_t first, uint32_t last, void *context)
{
    const eng_halving *h = context;
    const uint32_t wide = SDL_max(h->width / 2, 1);
    for (uint32_t y = first; y < last; ++y)
        for (uint32_t x = 0; x < wide; ++x) {
            float sum[4] = {0};
            for (unsigned i = 0; i < 4; ++i) {
                const uint32_t px = SDL_min(2 * x + (i & 1), h->width - 1), py = SDL_min(2 * y + (i >> 1), h->height - 1);
                const uint32_t pixel = h->from[py * h->width + px];
                for (unsigned k = 0; k < 3; ++k) sum[k] += h->linear[pixel >> 8 * k & 255];
                sum[3] += pixel >> 24;
            }
            uint32_t pixel = (uint32_t)(sum[3] / 4 + 0.5f) << 24;
            for (unsigned k = 0; k < 3; ++k) {
                const float v = sum[k] / 4, a = sqrtf(v), b = sqrtf(a);
                // As `__coded` in surface.ecs.
                pixel |= (uint32_t)(SDL_clamp(0.585122381f * a + 0.783140355f * b - 0.368262736f * sqrtf(b), 0, 1) * 255 + 0.5f) << 8 * k;
            }
            h->to[y * wide + x] = pixel;
        }
}

// Copy every level of a picture, one after the other in `all`.
static gpu_image *eng_upload_picture(VkFormat format, const uint32_t *all, uint32_t width, uint32_t height, uint32_t levels)
{
    VkBufferImageCopy regions[16];
    uint32_t pixels = 0;
    for (uint32_t i = 0; i < levels; ++i) {
        const uint32_t w = SDL_max(width >> i, 1), h = SDL_max(height >> i, 1);
        regions[i] = (VkBufferImageCopy){.bufferOffset = (VkDeviceSize)pixels * 4,
            .imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, i, 0, 1}, .imageExtent = {w, h, 1}};
        pixels += w * h;
    }
    gpu_slice staging = gpu_new_slice(pixels * 4, GPU_MAPPED);
    memcpy(staging.data, all, (size_t)pixels * 4);
    for (uint32_t i = 0; i < levels; ++i) regions[i].bufferOffset += staging.offset;
    gpu_image *image = gpu_new_mipmaps(format, VK_IMAGE_USAGE_TRANSFER_DST_BIT, width, height, levels);
    gpu_transition(image, GPU_COPY_TARGET, true);
    gpu_flush_barriers();
    vkCmdCopyBufferToImage(gpu.commands, staging.buffer, image->handle, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, levels, regions);
    gpu_transition(image, GPU_SAMPLED, false);
    gpu_retire(&staging);
    return image;
}

static void eng_upload_textures(void)
{
    float linear[256];
    for (unsigned i = 0; i < 256; ++i) linear[i] = eng_linear((uint8_t)i);
    eng_images = calloc(eng_scene.texture_count, sizeof(*eng_images));
    if (!eng_images) eng_error("cannot allocate engine storage");
    for (uint32_t t = 0; t < eng_scene.texture_count; ++t) {
        const uint32_t *row = eng_scene.textures + 3 * t, width = row[0], height = row[1];
        const uint32_t levels = 32 - (uint32_t)__builtin_clz(SDL_max(width, height));
        uint32_t pixels = 0;
        for (uint32_t i = 0; i < levels; ++i) pixels += SDL_max(width >> i, 1) * SDL_max(height >> i, 1);
        // Device memory that the CPU writes is slow to read back.
        uint32_t *all = malloc(pixels * sizeof(*all)), *at = all;
        if (!all) eng_error("cannot allocate engine storage");
        memcpy(all, eng_scene.textures + row[2], (size_t)width * height * 4);
        for (uint32_t i = 0; i < levels; ++i) {
            const uint32_t w = SDL_max(width >> i, 1), h = SDL_max(height >> i, 1);
            uint32_t *next = at + (size_t)w * h;
            if (i + 1 < levels)
                recs_parallel_range(eng_halve, 0, SDL_max(h / 2, 1), 32, &(eng_halving){at, next, w, h, linear});
            at = next;
        }
        eng_images[t] = eng_upload_picture(VK_FORMAT_R8G8B8A8_SRGB, all, width, height, levels);
        free(all);
        gpu_write_texture(t, eng_images[t]);
    }
}

static void eng_bind_textures(void)
{
    if (!eng_images) eng_upload_textures();
    vkCmdBindDescriptorSets(gpu.commands, VK_PIPELINE_BIND_POINT_GRAPHICS, gpu.graphics_layout, 1, 1, &gpu.textures, 0, NULL);
}

// Geometry and shared templates are written once.
static void eng_upload_static(void)
{
    const size_t leaves = (size_t)eng_scene.leaf_count * sizeof(eng_item);
    memcpy(gpu_rewrite(&eng_vertices_gpu, eng_scene.vertex_bytes), eng_scene.vertices, eng_scene.vertex_bytes);
    // The visibility shaders read the spheres of the mesh table.
    eng_bounds *shapes = gpu_rewrite(&eng_shapes_gpu, eng_scene.mesh_count * sizeof(*shapes));
    for (uint32_t i = 0; i < eng_scene.mesh_count; ++i) {
        const eng_shape *s = &eng_scene.shapes[i];
        shapes[i] = (eng_bounds){s->center.x, s->center.y, s->center.z, s->radius};
    }
    // Runs of boxes follow the indices of the meshes.
    static const uint8_t faces[ENG_BOX_INDICES] = {0,3,2, 0,2,4, 1,3,0, 1,0,5, 2,3,1, 2,1,6};
    uint16_t runs[ENG_BOX_RUN * ENG_BOX_INDICES];
    for (unsigned i = 0; i < ENG_BOX_RUN; ++i)
        for (unsigned j = 0; j < ENG_BOX_INDICES; ++j)
            runs[i * ENG_BOX_INDICES + j] = (uint16_t)(8 * i + faces[j]);
    char *indices = gpu_rewrite(&eng_indices_gpu, eng_scene.index_bytes + sizeof(runs));
    memcpy(indices, eng_scene.indices, eng_scene.index_bytes);
    memcpy(indices + eng_scene.index_bytes, runs, sizeof(runs));
    eng_item *items = gpu_rewrite(&eng_leaves_gpu, sizeof(*items) + leaves);
    items[0] = eng_pose_item((eng_pose){{0,0,0}, {0,0,0,1}, {1,1,1}});
    if (leaves)
        memcpy(items + 1, eng_scene.leaves, leaves);
}
