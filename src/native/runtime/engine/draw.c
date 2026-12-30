// Records the draws of the visible rows.

typedef struct { uint32_t first_leaf, leaf_count, first_visible, boxes; uint64_t layers; uint32_t side; float least; } eng_draw_constants;

// Without mirrored instances, one draw culls the back of the triangles. With
// them, a second draw culls the front: the vertex shader keeps the instances of
// one `side` in each. Culling nothing would show both faces of open meshes.
static unsigned eng_first_side(bool cull, bool boxes) { return cull || boxes ? 0 : 1; }
static bool eng_next_side(unsigned *side) { return *side == 1 && ++*side; }

static void eng_set_side(eng_draw_constants *constants, unsigned side)
{
    constants->side = side;
    if (side) vkCmdSetCullMode(gpu.commands, side == 1 ? VK_CULL_MODE_BACK_BIT : VK_CULL_MODE_FRONT_BIT);
    gpu_constants(constants, sizeof(*constants));
}

// A glowing view first draws what does not glow, then what does, so that only
// the second part writes the glow. Depth keeps the result of either order.
typedef enum { ENG_WHOLE, ENG_QUIET, ENG_GLOWING } eng_part;
static bool eng_in_part(const eng_draw *draw, eng_part part)
{
    return part == ENG_WHOLE || draw->bloom == (part == ENG_GLOWING);
}

// `pipeline` is bound. Boxes have their own version of it and always pick the
// faces that point to the eye, so they need no culling.
static void eng_bind_kind(unsigned pipeline, bool offscreen, bool boxes, bool cull)
{
    eng_bind_pipeline(boxes ? ENG_BOXES + pipeline : pipeline, offscreen, cull && !boxes);
}

static void eng_draw_boxes(uint32_t count)
{
    gpu_draw_indexed(ENG_BOX_RUN * ENG_BOX_INDICES, (count + ENG_BOX_RUN - 1) / ENG_BOX_RUN, eng_scene.index_bytes / 2, 0);
}

static void eng_draw_view(const eng_visibility *visibility, unsigned pipeline, eng_part part, bool cull)
{
    const bool quiet = part == ENG_QUIET;
    bool boxes = false, bound = false;
    unsigned source = 0;
    for (size_t i = 0; i < visibility->draw_count; ++i) {
        const eng_draw draw = visibility->draws[i];
        if (!eng_in_part(&draw, part)) continue;
        if (boxes != !draw.mesh) eng_bind_kind(pipeline, quiet, boxes = !draw.mesh, cull);
        if (!bound || draw.source != source) {
            bound = true;
            source = draw.source;
            gpu_bind(GPU_ROWS, draw.source == ENG_CELL_ROWS ? visibility->cells
                : draw.source == ENG_ANCHOR_ROWS ? eng_anchor_gpu : eng_instances_gpu);
            gpu_bind(GPU_VISIBLE, visibility->visible);
        }
        eng_draw_constants constants = {
            draw.first_leaf, draw.leaf_count, draw.first_visible, boxes ? draw.visible * draw.leaf_count : 1, draw.layers, 0
        };
        const eng_range range = eng_scene.meshes[draw.mesh][draw.level];
        const uint32_t count = boxes ? ENG_BOX_INDICES : range.count;
        const uint32_t instances = draw.visible * draw.leaf_count;
        unsigned side = eng_first_side(cull, boxes);
        do {
            eng_set_side(&constants, side);
            if (boxes) eng_draw_boxes(instances);
            else gpu_draw_indexed(count, instances, range.first, range.vertex);
        } while (eng_next_side(&side));
        #ifdef ENG_STATS
        eng_stats.triangles += (uint64_t)instances * (count / 3);
        eng_stats.instances += instances;
        ++eng_stats.draws;
        #endif
    }
    if (boxes) eng_bind_kind(pipeline, quiet, false, cull);
}

static gpu_image *eng_depth(eng_target *window, uint32_t width, uint32_t height)
{
    if (!window->depth || window->depth->width != width || window->depth->height != height) {
        gpu_retire_image(&window->depth);
        window->depth = gpu_new_image(gpu.depth_format, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, width, height);
    }
    return window->depth;
}

static void eng_bind_geometry(void)
{
    vkCmdBindVertexBuffers(gpu.commands, 0, 1, &eng_vertices_gpu.buffer, &eng_vertices_gpu.offset);
    vkCmdBindIndexBuffer(gpu.commands, eng_indices_gpu.buffer, eng_indices_gpu.offset, VK_INDEX_TYPE_UINT16);
    // A cleared background reads no row but shares the geometry shader.
    gpu_bind(GPU_LEAVES, eng_leaves_gpu);
    gpu_bind(GPU_ROWS, eng_leaves_gpu);
    gpu_bind(GPU_VISIBLE, eng_leaves_gpu);
    gpu_bind(GPU_DRAWS, eng_leaves_gpu);
    if (eng_scene.surface_count) {
        gpu_bind(GPU_MATERIALS, eng_materials_gpu);
        gpu_bind(GPU_UVS, eng_leaves_gpu);
    }
    gpu_constants(&(eng_draw_constants){0}, sizeof(eng_draw_constants));
}

static void eng_release_visibility(eng_visibility *visibility)
{
    gpu_retire(&visibility->visible);
    gpu_retire(&visibility->cells);
    gpu_retire(&visibility->avatars.visible);
    free(visibility->avatars.draws);
    if ((ENG_EFFECTS & 2) && ENG_HIERARCHY) {
    free(visibility->keys);
    }
    free(visibility->pick_cells);
    free(visibility->visible_rows);
    free(visibility->draws);
}
