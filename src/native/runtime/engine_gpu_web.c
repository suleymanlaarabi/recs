// WebGPU layer of the renderer, in place of engine_gpu.c in web programs. It
// offers the same `gpu_*` functions, and the few Vulkan commands that the
// renderer records itself, so the renderer has one source. Vulkan headers only
// supply names of formats and states here.
//
// CPU data is written into a shadow of each buffer and sent before the frame
// is submitted. Every slice owns its buffer: WebGPU forbids a dispatch to read
// and write different ranges of one buffer. The browser orders passes, so
// there are no barriers.
#define VK_NO_PROTOTYPES
#include <vulkan/vulkan.h>
#include <webgpu/webgpu.h>
#include <emscripten.h>
#include <emscripten/html5.h>

// The browser owns the surface of the canvas.
#undef SDL_WINDOW_VULKAN
#define SDL_WINDOW_VULKAN 0

// The queue copies what it receives, so one set of tables is enough.
enum { GPU_FRAMES = 1 };

static __attribute__((cold, noreturn)) void eng_error(const char *message);
extern void recs_parallel_range(void (*)(uint32_t, uint32_t, void *), uint32_t, uint32_t, uint32_t, void *);
static __attribute__((cold, noreturn)) void eng_sdl_error(const char *operation);
static void *eng_reserve(void *array, size_t *capacity, size_t required, size_t stride);

// What a VkBuffer handle points to. `written` bytes wait for the next submission.
typedef struct { WGPUBuffer handle; char *data; uint32_t first, written; bool listed; } gpu_buffer;

typedef struct {
    VkBuffer buffer;
    VkDeviceSize offset;
    char *data; // null in GPU-only memory
    uint32_t size;
    uint8_t order, pool;
} gpu_slice;

typedef enum { GPU_UNDEFINED, GPU_ATTACHMENT, GPU_TESTED, GPU_SAMPLED, GPU_COPY_SOURCE, GPU_COPY_TARGET, GPU_PRESENT } gpu_use;
typedef struct {
    VkImage handle;   // a WGPUTexture
    VkImageView view; // a WGPUTextureView
    VkFormat format;
    uint32_t width, height;
    uint32_t levels; // more than one selects mipmapped sampling
} gpu_image;

typedef struct {
    WGPUSurface surface;
    gpu_image image;
    uint32_t width, height;
    int shown; // the browser frame of the last image
} gpu_swapchain;

// Binding numbers of the graphics layout, shared with the shaders.
enum {
    GPU_LEAVES, GPU_ROWS, GPU_VISIBLE, GPU_VIEW, GPU_BATCH, GPU_OUTPUT, GPU_SHADOWS, GPU_CAMERA,
    GPU_SHADOW_MAPS, GPU_TEXTURE = 12, GPU_TEXTURE_2, GPU_TILES, GPU_LIGHTS, GPU_MATERIALS, GPU_DRAWS, GPU_UVS, GPU_BINDINGS,
    GPU_QUADS = GPU_LEAVES
};
// Written by build-engine-shaders.py: draw constants are a uniform buffer and
// the sampler of image N is binding N + GPU_SAMPLERS.
enum { GPU_CONSTANTS = 31, GPU_SAMPLERS = 32, GPU_SLOTS = 64 };
typedef enum { GPU_READ, GPU_WRITE, GPU_UNIFORM, GPU_FILTERED, GPU_FETCHED, GPU_INTEGER, GPU_DEPTH, GPU_SAMPLER, GPU_COMPARISON } gpu_kind;
enum { GPU_COMPUTE_BUFFERS = 8, GPU_PUSH_BYTES = 128, GPU_DRAW_INDEX = 32 };
enum { GPU_MAPPED, GPU_LOCAL, GPU_POOLS };
enum { GPU_MIN_ORDER = 8 };

typedef struct { gpu_slice *items; size_t count, capacity; } gpu_slices;
typedef struct { uint64_t frame; gpu_slice slice; gpu_image *image; } gpu_garbage;
typedef struct { uint8_t binding, kind; } gpu_entry;

// What a VkPipeline handle points to. The cull mode is dynamic for the
// renderer and fixed in WebGPU: each used mode has its version.
typedef struct {
    WGPUBindGroupLayout group;
    WGPUPipelineLayout layout;
    gpu_entry entries[GPU_SLOTS];
    unsigned entry_count;
    WGPUComputePipeline compute;
    WGPURenderPipeline graphics[3];
    // Everything the versions share.
    WGPUShaderModule modules[2];
    WGPUVertexAttribute attributes[8];
    WGPUVertexBufferLayout vertices;
    WGPUColorTargetState targets[2];
    WGPUBlendState blends[2];
    WGPUDepthStencilState depth;
    WGPUPrimitiveState primitive;
    unsigned target_count, constant_count;
    double constant;
} gpu_pipeline;

typedef struct { VkBuffer buffer; VkDeviceSize offset, size; VkImageView view; WGPUSampler sampler; } gpu_binding;
typedef struct { const gpu_pipeline *pipeline; const void *parts[GPU_SLOTS]; uint64_t sizes[GPU_SLOTS]; } gpu_group_key;
typedef struct { gpu_group_key key; WGPUBindGroup group; } gpu_group;
enum { GPU_GROUPS = 1024 };

static struct {
    WGPUInstance instance;
    WGPUAdapter adapter;
    WGPUDevice device;
    WGPUQueue queue;
    VkPhysicalDevice physical;
    bool lost, readable;
    VkFormat surface_format, glow_format, depth_format;
    bool rates;
    WGPUSampler nearest, linear, mipmapped, compare;
    VkPipelineLayout graphics_layout, compute_layout; // unused, as `commands`
    VkDescriptorSet textures;

    uint64_t frame;
    VkCommandBuffer commands; // unused, named by the commands of the renderer
    WGPUCommandEncoder encoder;
    WGPURenderPassEncoder pass;
    size_t present_count;

    gpu_buffer **buffers, **written;
    size_t buffer_count, buffer_capacity, written_count, written_capacity;
    gpu_slices pools[GPU_POOLS][32];
    gpu_garbage *garbage; // first in, first out
    size_t garbage_first, garbage_count, garbage_capacity;
    gpu_slice uniforms;
    uint32_t uniform_used;

    // Draw state. It takes effect at the next draw.
    const gpu_pipeline *pipeline;
    unsigned cull;
    gpu_binding bindings[GPU_SLOTS];
    gpu_binding vertex, index;
    VkIndexType index_type;
    _Alignas(16) char constants[GPU_PUSH_BYTES];
    bool pipeline_dirty, bindings_dirty, constants_dirty, vertex_dirty, index_dirty;
    gpu_group *groups;
    size_t group_count;
} gpu;

#define GPU_MARK(name) ((void)0)
#define GPU_TEXT(text) (WGPUStringView){text, WGPU_STRLEN}

static __attribute__((unused)) void gpu_check(VkResult result, const char *operation)
{
    if (result < 0) eng_error(operation);
}

/* Memory. */

static void gpu_mark_written(gpu_buffer *buffer, size_t first, size_t last)
{
    if (first >= last) return;
    if (!buffer->listed) {
        buffer->listed = true;
        buffer->first = (uint32_t)first;
        buffer->written = (uint32_t)last;
        gpu.written = eng_reserve(gpu.written, &gpu.written_capacity, gpu.written_count + 1, sizeof(*gpu.written));
        gpu.written[gpu.written_count++] = buffer;
        return;
    }
    if (first < buffer->first) buffer->first = (uint32_t)first;
    if (last > buffer->written) buffer->written = (uint32_t)last;
}

static void gpu_send_written(void)
{
    for (size_t i = 0; i < gpu.written_count; ++i) {
        gpu_buffer *buffer = gpu.written[i];
        const uint32_t first = buffer->first & ~3u, last = (buffer->written + 3) & ~3u;
        wgpuQueueWriteBuffer(gpu.queue, buffer->handle, first, buffer->data + first, last - first);
        buffer->listed = false;
    }
    gpu.written_count = 0;
}

// Slices have power-of-two sizes and are recycled by size.
static gpu_slice gpu_take_slice(size_t size, unsigned pool)
{
    if (size > UINT32_C(1) << 31)
        eng_error("engine data exceeds GPU buffer capacity");
    unsigned order = GPU_MIN_ORDER;
    while ((size_t)1 << order < size)
        ++order;
    gpu_slices *free = &gpu.pools[pool][order];
    if (free->count)
        return free->items[--free->count];
    const uint32_t bytes = UINT32_C(1) << order;
    gpu_buffer *buffer = calloc(1, sizeof(*buffer));
    if (!buffer || (pool == GPU_MAPPED && !(buffer->data = malloc(bytes))))
        eng_error("cannot allocate engine storage");
    buffer->handle = wgpuDeviceCreateBuffer(gpu.device, &(WGPUBufferDescriptor){
        .usage = WGPUBufferUsage_Storage | WGPUBufferUsage_Uniform | WGPUBufferUsage_Vertex | WGPUBufferUsage_Index
            | WGPUBufferUsage_Indirect | WGPUBufferUsage_CopySrc | WGPUBufferUsage_CopyDst, .size = bytes});
    if (!buffer->handle)
        eng_error("cannot create a GPU buffer");
    gpu.buffers = eng_reserve(gpu.buffers, &gpu.buffer_capacity, gpu.buffer_count + 1, sizeof(*gpu.buffers));
    gpu.buffers[gpu.buffer_count++] = buffer;
    return (gpu_slice){.buffer = (VkBuffer)buffer, .data = buffer->data, .size = bytes,
                       .order = (uint8_t)order, .pool = (uint8_t)pool};
}

// The caller fills all of it, or copies from its shadow.
static gpu_slice gpu_new_slice(size_t size, unsigned pool)
{
    return gpu_take_slice(size, pool);
}

static void gpu_discard(gpu_garbage item)
{
    item.frame = gpu.frame;
    if (gpu.garbage_first && gpu.garbage_count == gpu.garbage_capacity) {
        gpu.garbage_count -= gpu.garbage_first;
        memmove(gpu.garbage, gpu.garbage + gpu.garbage_first, gpu.garbage_count * sizeof(*gpu.garbage));
        gpu.garbage_first = 0;
    }
    gpu.garbage = eng_reserve(gpu.garbage, &gpu.garbage_capacity, gpu.garbage_count + 1, sizeof(*gpu.garbage));
    gpu.garbage[gpu.garbage_count++] = item;
}

static void gpu_retire(gpu_slice *slice)
{
    if (slice->buffer)
        gpu_discard((gpu_garbage){.slice = *slice});
    *slice = (gpu_slice){0};
}

static void gpu_retire_image(gpu_image **image)
{
    if (*image)
        gpu_discard((gpu_garbage){.image = *image});
    *image = NULL;
}

static void gpu_drop_groups(void)
{
    for (size_t i = 0; gpu.group_count && i < GPU_GROUPS; ++i)
        if (gpu.groups[i].group) wgpuBindGroupRelease(gpu.groups[i].group);
    if (gpu.group_count) memset(gpu.groups, 0, GPU_GROUPS * sizeof(*gpu.groups));
    gpu.group_count = 0;
}

static void gpu_destroy_image(gpu_image *image)
{
    // A later view can have the same address.
    gpu_drop_groups();
    wgpuTextureViewRelease((WGPUTextureView)image->view);
    wgpuTextureDestroy((WGPUTexture)image->handle);
    wgpuTextureRelease((WGPUTexture)image->handle);
    free(image);
}

static void gpu_collect(uint64_t finished)
{
    while (gpu.garbage_first < gpu.garbage_count && gpu.garbage[gpu.garbage_first].frame <= finished) {
        const gpu_garbage item = gpu.garbage[gpu.garbage_first++];
        if (item.image) {
            gpu_destroy_image(item.image);
        } else {
            gpu_slices *free = &gpu.pools[item.slice.pool][item.slice.order];
            free->items = eng_reserve(free->items, &free->capacity, free->count + 1, sizeof(*free->items));
            free->items[free->count++] = item.slice;
        }
    }
    if (gpu.garbage_first == gpu.garbage_count)
        gpu.garbage_first = gpu.garbage_count = 0;
}

// Replace the whole contents.
static void *gpu_rewrite(gpu_slice *slice, size_t size)
{
    gpu_retire(slice);
    *slice = gpu_take_slice(size, GPU_MAPPED);
    gpu_mark_written((gpu_buffer *)slice->buffer, 0, size);
    return slice->data;
}

// The shadow of a CPU table that changes row by row.
typedef struct {
    struct { gpu_slice slice; uint64_t *dirty; size_t words; } frames[GPU_FRAMES];
} gpu_mirror;

static inline void gpu_reserve_marks(gpu_mirror *mirror, size_t rows)
{
    const size_t words = mirror->frames[0].words;
    if ((rows + 63) / 64 <= words) return;
    mirror->frames[0].dirty = eng_reserve(mirror->frames[0].dirty, &mirror->frames[0].words,
                                          (rows + 63) / 64, sizeof(uint64_t));
    memset(mirror->frames[0].dirty + words, 0, (mirror->frames[0].words - words) * sizeof(uint64_t));
}

static inline void gpu_touch(gpu_mirror *mirror, size_t row)
{
    gpu_reserve_marks(mirror, row + 1);
    mirror->frames[0].dirty[row / 64] |= UINT64_C(1) << (row % 64);
}

// Rows past `count` lose their mark. Touch them again when the table regrows.
static gpu_slice gpu_sync(gpu_mirror *mirror, const void *rows, size_t count, size_t stride)
{
    gpu_slice *slice = &mirror->frames[0].slice;
    uint64_t *dirty = mirror->frames[0].dirty;
    const size_t words = mirror->frames[0].words;
    if (!slice->buffer || slice->size < count * stride) {
        memcpy(gpu_rewrite(slice, count * stride), rows, count * stride);
        if (words)
            memset(dirty, 0, words * sizeof(*dirty));
        return *slice;
    }
    for (size_t word = 0; word < words; ++word) {
        uint64_t bits = dirty[word];
        if (!bits) continue;
        dirty[word] = 0;
        // One range per word of marks: a call to the queue costs more than
        // the rows between two marks.
        const size_t first = word * 64 + (size_t)__builtin_ctzll(bits);
        size_t last = word * 64 + 64 - (size_t)__builtin_clzll(bits);
        if (first >= count) continue;
        if (last > count) last = count;
        memcpy(slice->data + first * stride, (const char *)rows + first * stride, (last - first) * stride);
        gpu_mark_written((gpu_buffer *)slice->buffer, first * stride, last * stride);
    }
    return *slice;
}

static void gpu_release_mirror(gpu_mirror *mirror)
{
    gpu_retire(&mirror->frames[0].slice);
    free(mirror->frames[0].dirty);
    *mirror = (gpu_mirror){0};
}

/* Images. */

static WGPUTextureFormat gpu_format(VkFormat format)
{
    switch (format) {
        case VK_FORMAT_B8G8R8A8_UNORM: return WGPUTextureFormat_BGRA8Unorm;
        case VK_FORMAT_B8G8R8A8_SRGB: return WGPUTextureFormat_BGRA8UnormSrgb;
        case VK_FORMAT_R8G8B8A8_UNORM: return WGPUTextureFormat_RGBA8Unorm;
        case VK_FORMAT_R8G8B8A8_SRGB: return WGPUTextureFormat_RGBA8UnormSrgb;
        case VK_FORMAT_B10G11R11_UFLOAT_PACK32: return WGPUTextureFormat_RG11B10Ufloat;
        case VK_FORMAT_R16G16B16A16_SFLOAT: return WGPUTextureFormat_RGBA16Float;
        case VK_FORMAT_R16_SFLOAT: return WGPUTextureFormat_R16Float;
        case VK_FORMAT_R16G16_SFLOAT: return WGPUTextureFormat_RG16Float;
        case VK_FORMAT_R32G32_UINT: return WGPUTextureFormat_RG32Uint;
        case VK_FORMAT_R32G32B32A32_UINT: return WGPUTextureFormat_RGBA32Uint;
        case VK_FORMAT_D16_UNORM: return WGPUTextureFormat_Depth16Unorm;
        case VK_FORMAT_D32_SFLOAT: return WGPUTextureFormat_Depth32Float;
        case VK_FORMAT_BC7_SRGB_BLOCK: return WGPUTextureFormat_BC7RGBAUnormSrgb;
        default: eng_error("unsupported WebGPU image format");
    }
}

static gpu_image *gpu_new_mipmaps(VkFormat format, VkImageUsageFlags usage, uint32_t width, uint32_t height, uint32_t levels)
{
    gpu_image *image = malloc(sizeof(*image));
    if (!image)
        eng_error("cannot allocate engine storage");
    const bool drawn = usage & (VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT);
    WGPUTexture texture = wgpuDeviceCreateTexture(gpu.device, &(WGPUTextureDescriptor){
        .usage = WGPUTextureUsage_TextureBinding | WGPUTextureUsage_CopyDst | WGPUTextureUsage_CopySrc
            | (drawn ? WGPUTextureUsage_RenderAttachment : 0),
        .dimension = WGPUTextureDimension_2D, .size = {width, height, 1}, .format = gpu_format(format),
        .mipLevelCount = levels, .sampleCount = 1});
    if (!texture)
        eng_error("cannot create an engine image");
    *image = (gpu_image){.handle = (VkImage)texture, .view = (VkImageView)wgpuTextureCreateView(texture, NULL),
                         .format = format, .width = width, .height = height, .levels = levels};
    return image;
}

static gpu_image *gpu_new_image(VkFormat format, VkImageUsageFlags usage, uint32_t width, uint32_t height)
{
    return gpu_new_mipmaps(format, usage, width, height, 1);
}

static void gpu_flush_barriers(void) {}
static void gpu_transition(gpu_image *image, gpu_use use, bool discard) { (void)image, (void)use, (void)discard; }
static void gpu_hazard(VkPipelineStageFlags2 before, VkAccessFlags2 writes, VkPipelineStageFlags2 after, VkAccessFlags2 access)
{
    (void)before, (void)writes, (void)after, (void)access;
}

/* Bindings. */

static void gpu_bind_range(unsigned binding, gpu_slice slice, VkDeviceSize offset, VkDeviceSize size)
{
    gpu.bindings[binding] = (gpu_binding){.buffer = slice.buffer, .offset = slice.offset + offset, .size = size};
    gpu.bindings_dirty = true;
}

static void gpu_bind(unsigned binding, gpu_slice slice)
{
    gpu_bind_range(binding, slice, 0, slice.size);
}

static void gpu_set_image(gpu_binding *slots, unsigned binding, const gpu_image *image, WGPUSampler sampler)
{
    slots[binding].view = image->view;
    slots[binding + GPU_SAMPLERS].sampler = sampler;
}

static void gpu_bind_image(unsigned binding, const gpu_image *image)
{
    // Integer and depth images are fetched by texel, except shadow maps.
    const bool fetched = image->format == gpu.depth_format || image->format == VK_FORMAT_R32G32_UINT
        || image->format == VK_FORMAT_R32G32B32A32_UINT;
    gpu_set_image(gpu.bindings, binding, image, binding < GPU_TEXTURE ? gpu.compare
        : fetched ? gpu.nearest : image->levels > 1 ? gpu.mipmapped : gpu.linear);
    gpu.bindings_dirty = true;
}

// Uniform data lives in slices refilled from the start of each frame.
static gpu_binding gpu_write_uniform(const void *data, uint32_t size)
{
    const uint32_t room = (size + 255) & ~255u;
    if (!gpu.uniforms.buffer || gpu.uniforms.size - gpu.uniform_used < room) {
        gpu_retire(&gpu.uniforms);
        gpu.uniforms = gpu_take_slice(1 << 16, GPU_MAPPED);
        gpu.uniform_used = 0;
    }
    memcpy(gpu.uniforms.data + gpu.uniform_used, data, size);
    gpu_mark_written((gpu_buffer *)gpu.uniforms.buffer, gpu.uniform_used, gpu.uniform_used + size);
    // The whole room, so that a bind group serves every block of this size.
    const gpu_binding binding = {.buffer = gpu.uniforms.buffer, .offset = gpu.uniform_used, .size = room};
    gpu.uniform_used += room;
    return binding;
}

static void gpu_uniform(unsigned binding, const void *data, uint32_t size)
{
    gpu.bindings[binding] = gpu_write_uniform(data, size);
    gpu.bindings_dirty = true;
}

static void gpu_constants(const void *data, uint32_t size)
{
    memcpy(gpu.constants, data, size);
    gpu.constants_dirty = true;
}

// Uniform buffers bind with dynamic offsets, so that draws share bind groups.
static WGPUBindGroup gpu_find_group(const gpu_pipeline *pipeline, const gpu_binding *slots, uint32_t *offsets, unsigned *count)
{
    gpu_group_key key;
    memset(&key, 0, sizeof(key));
    key.pipeline = pipeline;
    uint64_t hash = (uintptr_t)pipeline;
    *count = 0;
    for (unsigned i = 0; i < pipeline->entry_count; ++i) {
        const gpu_entry entry = pipeline->entries[i];
        const gpu_binding *slot = &slots[entry.binding];
        key.parts[i] = entry.kind <= GPU_UNIFORM ? (const void *)slot->buffer
            : entry.kind >= GPU_SAMPLER ? (const void *)slot->sampler : (const void *)slot->view;
        if (!key.parts[i]) eng_error("a shader reads a missing binding");
        key.sizes[i] = entry.kind <= GPU_UNIFORM ? slot->size : 0;
        if (entry.kind == GPU_UNIFORM) offsets[(*count)++] = (uint32_t)slot->offset;
        hash = (hash ^ (uintptr_t)key.parts[i] ^ key.sizes[i] << 40) * UINT64_C(0x9e3779b97f4a7c15);
        hash ^= hash >> 29;
    }
    if (gpu.group_count >= GPU_GROUPS / 2) gpu_drop_groups();
    size_t at = hash % GPU_GROUPS;
    for (; gpu.groups[at].group; at = (at + 1) % GPU_GROUPS)
        if (!memcmp(&gpu.groups[at].key, &key, sizeof(key))) return gpu.groups[at].group;
    WGPUBindGroupEntry entries[GPU_SLOTS];
    for (unsigned i = 0; i < pipeline->entry_count; ++i) {
        const gpu_entry entry = pipeline->entries[i];
        const gpu_binding *slot = &slots[entry.binding];
        entries[i] = (WGPUBindGroupEntry){.binding = entry.binding};
        if (entry.kind <= GPU_UNIFORM) {
            entries[i].buffer = ((gpu_buffer *)slot->buffer)->handle;
            entries[i].offset = entry.kind == GPU_UNIFORM ? 0 : slot->offset;
            entries[i].size = slot->size;
        } else if (entry.kind >= GPU_SAMPLER) {
            entries[i].sampler = slot->sampler;
        } else {
            entries[i].textureView = (WGPUTextureView)slot->view;
        }
    }
    gpu.groups[at] = (gpu_group){key, wgpuDeviceCreateBindGroup(gpu.device, &(WGPUBindGroupDescriptor){
        .layout = pipeline->group, .entryCount = pipeline->entry_count, .entries = entries})};
    ++gpu.group_count;
    return gpu.groups[at].group;
}

/* Pipelines. */

static WGPUShaderModule gpu_module(const uint32_t *words, gpu_entry *entries, unsigned *count)
{
    const uint32_t bindings = words[0];
    for (uint32_t i = 0; i < bindings; ++i) {
        const gpu_entry entry = {(uint8_t)words[1 + i], (uint8_t)(words[1 + i] >> 8)};
        unsigned at = 0;
        while (at < *count && entries[at].binding < entry.binding) ++at;
        if (at < *count && entries[at].binding == entry.binding) continue;
        memmove(&entries[at + 1], &entries[at], (*count - at) * sizeof(*entries));
        entries[at] = entry;
        ++*count;
    }
    return wgpuDeviceCreateShaderModule(gpu.device, &(WGPUShaderModuleDescriptor){
        .nextInChain = &(WGPUShaderSourceWGSL){.chain = {.sType = WGPUSType_ShaderSourceWGSL},
            .code = {(const char *)&words[2 + bindings], words[1 + bindings]}}.chain});
}

static void gpu_open_layout(gpu_pipeline *pipeline, WGPUShaderStage stages)
{
    WGPUBindGroupLayoutEntry entries[GPU_SLOTS];
    for (unsigned i = 0; i < pipeline->entry_count; ++i) {
        const gpu_entry entry = pipeline->entries[i];
        WGPUBindGroupLayoutEntry *out = &entries[i];
        *out = (WGPUBindGroupLayoutEntry){.binding = entry.binding, .visibility = stages};
        switch ((gpu_kind)entry.kind) {
            case GPU_READ: out->buffer.type = WGPUBufferBindingType_ReadOnlyStorage; break;
            case GPU_WRITE: out->buffer.type = WGPUBufferBindingType_Storage; break;
            case GPU_UNIFORM:
                out->buffer = (WGPUBufferBindingLayout){.type = WGPUBufferBindingType_Uniform, .hasDynamicOffset = true};
                break;
            case GPU_FILTERED: out->texture.sampleType = WGPUTextureSampleType_Float; break;
            case GPU_FETCHED: out->texture.sampleType = WGPUTextureSampleType_UnfilterableFloat; break;
            case GPU_INTEGER: out->texture.sampleType = WGPUTextureSampleType_Uint; break;
            case GPU_DEPTH: out->texture.sampleType = WGPUTextureSampleType_Depth; break;
            case GPU_COMPARISON: out->sampler.type = WGPUSamplerBindingType_Comparison; break;
            case GPU_SAMPLER: {
                // The nearest sampler goes with images that cannot be filtered.
                bool filtered = false;
                for (unsigned j = 0; j < pipeline->entry_count; ++j)
                    filtered |= pipeline->entries[j].binding == entry.binding - GPU_SAMPLERS
                        && pipeline->entries[j].kind == GPU_FILTERED;
                out->sampler.type = filtered ? WGPUSamplerBindingType_Filtering : WGPUSamplerBindingType_NonFiltering;
            }
        }
        if (entry.kind >= GPU_FILTERED && entry.kind <= GPU_DEPTH)
            out->texture.viewDimension = WGPUTextureViewDimension_2D;
    }
    pipeline->group = wgpuDeviceCreateBindGroupLayout(gpu.device, &(WGPUBindGroupLayoutDescriptor){
        .entryCount = pipeline->entry_count, .entries = entries});
    pipeline->layout = wgpuDeviceCreatePipelineLayout(gpu.device, &(WGPUPipelineLayoutDescriptor){
        .bindGroupLayoutCount = 1, .bindGroupLayouts = &pipeline->group});
}

static WGPURenderPipeline gpu_graphics(gpu_pipeline *pipeline, unsigned cull)
{
    if (pipeline->graphics[cull]) return pipeline->graphics[cull];
    static const WGPUCullMode modes[] = {WGPUCullMode_None, WGPUCullMode_Front, WGPUCullMode_Back};
    WGPUPrimitiveState primitive = pipeline->primitive;
    primitive.cullMode = modes[cull];
    const WGPUConstantEntry constant = {.key = GPU_TEXT("0"), .value = pipeline->constant};
    const WGPUFragmentState fragment = {.module = pipeline->modules[1], .entryPoint = GPU_TEXT("main"),
        .constantCount = pipeline->constant_count, .constants = &constant,
        .targetCount = pipeline->target_count, .targets = pipeline->targets};
    return pipeline->graphics[cull] = wgpuDeviceCreateRenderPipeline(gpu.device, &(WGPURenderPipelineDescriptor){
        .layout = pipeline->layout,
        .vertex = {.module = pipeline->modules[0], .entryPoint = GPU_TEXT("main"),
            .bufferCount = pipeline->vertices.attributeCount != 0, .buffers = &pipeline->vertices},
        .primitive = primitive, .depthStencil = pipeline->depth.format ? &pipeline->depth : NULL,
        .multisample = {.count = 1, .mask = UINT32_MAX}, .fragment = &fragment});
}

// Modules are read with the pipeline, which knows both stages.
static VkResult vkCreateShaderModule(WGPUDevice device, const VkShaderModuleCreateInfo *info, const void *unused, VkShaderModule *module)
{
    (void)device, (void)unused;
    *module = (VkShaderModule)info->pCode;
    return VK_SUCCESS;
}
static void vkDestroyShaderModule(WGPUDevice device, VkShaderModule module, const void *unused)
{
    (void)device, (void)module, (void)unused;
}

static WGPUBlendFactor gpu_factor(VkBlendFactor factor)
{
    switch (factor) {
        case VK_BLEND_FACTOR_ZERO: return WGPUBlendFactor_Zero;
        case VK_BLEND_FACTOR_ONE: return WGPUBlendFactor_One;
        case VK_BLEND_FACTOR_SRC_COLOR: return WGPUBlendFactor_Src;
        case VK_BLEND_FACTOR_SRC_ALPHA: return WGPUBlendFactor_SrcAlpha;
        case VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA: return WGPUBlendFactor_OneMinusSrcAlpha;
        default: eng_error("unsupported WebGPU blend factor");
    }
}

static WGPUVertexFormat gpu_vertex_format(VkFormat format)
{
    switch (format) {
        case VK_FORMAT_R16G16B16A16_UNORM: return WGPUVertexFormat_Unorm16x4;
        case VK_FORMAT_R8G8B8A8_UINT: return WGPUVertexFormat_Uint8x4;
        case VK_FORMAT_R8G8B8A8_UNORM: return WGPUVertexFormat_Unorm8x4;
        case VK_FORMAT_R32_UINT: return WGPUVertexFormat_Uint32;
        case VK_FORMAT_R16G16_SNORM: return WGPUVertexFormat_Snorm16x2;
        case VK_FORMAT_R16G16_UNORM: return WGPUVertexFormat_Unorm16x2;
        case VK_FORMAT_R32G32_UINT: return WGPUVertexFormat_Uint32x2;
        default: eng_error("unsupported WebGPU vertex format");
    }
}

static VkResult vkCreateGraphicsPipelines(WGPUDevice device, VkPipelineCache cache, uint32_t count,
                                          const VkGraphicsPipelineCreateInfo *info, const void *unused, VkPipeline *out)
{
    (void)device, (void)cache, (void)count, (void)unused;
    gpu_pipeline *pipeline = calloc(1, sizeof(*pipeline));
    if (!pipeline) eng_error("cannot allocate engine storage");
    for (unsigned i = 0; i < 2; ++i)
        pipeline->modules[i] = gpu_module((const uint32_t *)info->pStages[i].module, pipeline->entries, &pipeline->entry_count);
    gpu_open_layout(pipeline, WGPUShaderStage_Vertex | WGPUShaderStage_Fragment);
    if (info->pStages[1].pSpecializationInfo) {
        pipeline->constant_count = 1;
        pipeline->constant = *(const uint32_t *)info->pStages[1].pSpecializationInfo->pData;
    }
    const VkPipelineVertexInputStateCreateInfo *input = info->pVertexInputState;
    for (uint32_t i = 0; i < input->vertexAttributeDescriptionCount; ++i) {
        const VkVertexInputAttributeDescription *from = &input->pVertexAttributeDescriptions[i];
        pipeline->attributes[i] = (WGPUVertexAttribute){.format = gpu_vertex_format(from->format),
            .offset = from->offset, .shaderLocation = from->location};
    }
    if (input->vertexBindingDescriptionCount)
        pipeline->vertices = (WGPUVertexBufferLayout){.stepMode = WGPUVertexStepMode_Vertex,
            .arrayStride = input->pVertexBindingDescriptions->stride,
            .attributeCount = input->vertexAttributeDescriptionCount, .attributes = pipeline->attributes};
    const VkPipelineRenderingCreateInfo *rendering = info->pNext;
    pipeline->target_count = rendering->colorAttachmentCount;
    for (uint32_t i = 0; i < rendering->colorAttachmentCount; ++i) {
        const VkPipelineColorBlendAttachmentState *blend = &info->pColorBlendState->pAttachments[i];
        pipeline->blends[i] = (WGPUBlendState){
            .color = {WGPUBlendOperation_Add, gpu_factor(blend->srcColorBlendFactor), gpu_factor(blend->dstColorBlendFactor)},
            .alpha = {WGPUBlendOperation_Add, gpu_factor(blend->srcAlphaBlendFactor), gpu_factor(blend->dstAlphaBlendFactor)}};
        pipeline->targets[i] = (WGPUColorTargetState){.format = gpu_format(rendering->pColorAttachmentFormats[i]),
            .blend = blend->blendEnable ? &pipeline->blends[i] : NULL,
            .writeMask = blend->colorWriteMask ? WGPUColorWriteMask_All : WGPUColorWriteMask_None};
    }
    const VkPipelineRasterizationStateCreateInfo *raster = info->pRasterizationState;
    if (rendering->depthAttachmentFormat) {
        const VkPipelineDepthStencilStateCreateInfo *depth = info->pDepthStencilState;
        const WGPUStencilFaceState keep = {WGPUCompareFunction_Always, WGPUStencilOperation_Keep,
                                           WGPUStencilOperation_Keep, WGPUStencilOperation_Keep};
        pipeline->depth = (WGPUDepthStencilState){.format = gpu_format(rendering->depthAttachmentFormat),
            .depthWriteEnabled = depth->depthWriteEnable ? WGPUOptionalBool_True : WGPUOptionalBool_False,
            .depthCompare = depth->depthCompareOp == VK_COMPARE_OP_LESS_OR_EQUAL
                ? WGPUCompareFunction_LessEqual : WGPUCompareFunction_GreaterEqual,
            .stencilFront = keep, .stencilBack = keep,
            // Vulkan rounds a fractional bias as part of the slope. Take the next unit.
            .depthBias = raster->depthBiasEnable ? (int32_t)ceilf(raster->depthBiasConstantFactor) : 0,
            .depthBiasSlopeScale = raster->depthBiasEnable ? raster->depthBiasSlopeFactor : 0};
    }
    pipeline->primitive = (WGPUPrimitiveState){
        .topology = info->pInputAssemblyState->topology == VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP
            ? WGPUPrimitiveTopology_TriangleStrip : WGPUPrimitiveTopology_TriangleList,
        .frontFace = WGPUFrontFace_CCW, .unclippedDepth = true};
    *out = (VkPipeline)pipeline;
    return VK_SUCCESS;
}

static VkResult vkCreateComputePipelines(WGPUDevice device, VkPipelineCache cache, uint32_t count,
                                         const VkComputePipelineCreateInfo *info, const void *unused, VkPipeline *out)
{
    (void)device, (void)cache, (void)count, (void)unused;
    gpu_pipeline *pipeline = calloc(1, sizeof(*pipeline));
    if (!pipeline) eng_error("cannot allocate engine storage");
    pipeline->modules[0] = gpu_module((const uint32_t *)info->stage.module, pipeline->entries, &pipeline->entry_count);
    gpu_open_layout(pipeline, WGPUShaderStage_Compute);
    pipeline->compute = wgpuDeviceCreateComputePipeline(gpu.device, &(WGPUComputePipelineDescriptor){
        .layout = pipeline->layout, .compute = {.module = pipeline->modules[0], .entryPoint = GPU_TEXT("main")}});
    *out = (VkPipeline)pipeline;
    return VK_SUCCESS;
}

static void vkDestroyPipeline(WGPUDevice device, VkPipeline handle, const void *unused)
{
    (void)device, (void)unused;
    gpu_pipeline *pipeline = (gpu_pipeline *)handle;
    if (!pipeline) return;
    for (unsigned i = 0; i < 3; ++i)
        if (pipeline->graphics[i]) wgpuRenderPipelineRelease(pipeline->graphics[i]);
    for (unsigned i = 0; i < 2; ++i)
        if (pipeline->modules[i]) wgpuShaderModuleRelease(pipeline->modules[i]);
    if (pipeline->compute) wgpuComputePipelineRelease(pipeline->compute);
    wgpuPipelineLayoutRelease(pipeline->layout);
    wgpuBindGroupLayoutRelease(pipeline->group);
    free(pipeline);
}

/* Passes. */

typedef enum { GPU_LOAD, GPU_CLEAR, GPU_OVERWRITE } gpu_load;
typedef struct {
    gpu_image *image;
    gpu_load load;
    bool transient; // contents end with the pass
    bool tested;    // depth that the pass reads and never writes
    float clear[4]; // the first value also clears depth
    VkRect2D area;  // of a depth-only pass, the whole image when empty
} gpu_target;

static void gpu_viewport(uint32_t x, uint32_t y, uint32_t width, uint32_t height)
{
    wgpuRenderPassEncoderSetViewport(gpu.pass, (float)x, (float)y, (float)width, (float)height, 0, 1);
}

static void gpu_scissor(uint32_t x, uint32_t y, uint32_t width, uint32_t height)
{
    wgpuRenderPassEncoderSetScissorRect(gpu.pass, x, y, width, height);
}

static void gpu_begin_pass(const gpu_target *colors, uint32_t count, const gpu_target *depth)
{
    WGPURenderPassColorAttachment color_info[2];
    WGPURenderPassDepthStencilAttachment depth_info;
    for (uint32_t i = 0; i < count; ++i)
        color_info[i] = (WGPURenderPassColorAttachment){.view = (WGPUTextureView)colors[i].image->view,
            .depthSlice = WGPU_DEPTH_SLICE_UNDEFINED,
            .loadOp = colors[i].load == GPU_LOAD ? WGPULoadOp_Load : WGPULoadOp_Clear,
            .storeOp = colors[i].transient ? WGPUStoreOp_Discard : WGPUStoreOp_Store,
            .clearValue = {colors[i].clear[0], colors[i].clear[1], colors[i].clear[2], colors[i].clear[3]}};
    if (depth) {
        depth_info = (WGPURenderPassDepthStencilAttachment){.view = (WGPUTextureView)depth->image->view,
            .depthClearValue = depth->clear[0], .depthReadOnly = depth->tested};
        if (!depth->tested) {
            depth_info.depthLoadOp = depth->load == GPU_LOAD ? WGPULoadOp_Load : WGPULoadOp_Clear;
            depth_info.depthStoreOp = depth->transient ? WGPUStoreOp_Discard : WGPUStoreOp_Store;
        }
    }
    gpu.pass = wgpuCommandEncoderBeginRenderPass(gpu.encoder, &(WGPURenderPassDescriptor){
        .colorAttachmentCount = count, .colorAttachments = color_info, .depthStencilAttachment = depth ? &depth_info : NULL});
    gpu.pipeline_dirty = gpu.bindings_dirty = gpu.constants_dirty = gpu.vertex_dirty = gpu.index_dirty = true;
    const VkRect2D area = !count && depth->area.extent.width ? depth->area : (VkRect2D){0};
    if (area.extent.width)
        gpu_scissor((uint32_t)area.offset.x, (uint32_t)area.offset.y, area.extent.width, area.extent.height);
}

static void gpu_end_pass(void)
{
    wgpuRenderPassEncoderEnd(gpu.pass);
    wgpuRenderPassEncoderRelease(gpu.pass);
    gpu.pass = NULL;
}

static void vkCmdBindPipeline(VkCommandBuffer commands, VkPipelineBindPoint point, VkPipeline pipeline)
{
    (void)commands, (void)point;
    if (gpu.pipeline == (const gpu_pipeline *)pipeline) return;
    gpu.pipeline = (const gpu_pipeline *)pipeline;
    gpu.pipeline_dirty = gpu.bindings_dirty = true;
}

static void vkCmdSetCullMode(VkCommandBuffer commands, VkCullModeFlags mode)
{
    (void)commands;
    const unsigned cull = mode == VK_CULL_MODE_NONE ? 0 : mode == VK_CULL_MODE_FRONT_BIT ? 1 : 2;
    gpu.pipeline_dirty |= gpu.cull != cull;
    gpu.cull = cull;
}

static __attribute__((unused)) void vkCmdSetFragmentShadingRateKHR(VkCommandBuffer commands, const VkExtent2D *size,
                                                                  const VkFragmentShadingRateCombinerOpKHR *combine)
{
    (void)commands, (void)size, (void)combine;
}

static void vkCmdBindVertexBuffers(VkCommandBuffer commands, uint32_t first, uint32_t count, const VkBuffer *buffer, const VkDeviceSize *offset)
{
    (void)commands, (void)first, (void)count;
    gpu.vertex = (gpu_binding){.buffer = *buffer, .offset = *offset};
    gpu.vertex_dirty = true;
}

static void vkCmdBindIndexBuffer(VkCommandBuffer commands, VkBuffer buffer, VkDeviceSize offset, VkIndexType type)
{
    (void)commands;
    gpu.index = (gpu_binding){.buffer = buffer, .offset = offset};
    gpu.index_type = type;
    gpu.index_dirty = true;
}

static void gpu_flush_state(bool indexed)
{
    const gpu_pipeline *pipeline = gpu.pipeline;
    if (gpu.pipeline_dirty)
        wgpuRenderPassEncoderSetPipeline(gpu.pass, gpu_graphics((gpu_pipeline *)pipeline, gpu.cull));
    if (gpu.constants_dirty) {
        gpu.bindings[GPU_CONSTANTS] = gpu_write_uniform(gpu.constants, sizeof(gpu.constants));
        gpu.bindings_dirty = true;
    }
    if (gpu.bindings_dirty && pipeline->entry_count) {
        uint32_t offsets[GPU_SLOTS];
        unsigned count;
        WGPUBindGroup group = gpu_find_group(pipeline, gpu.bindings, offsets, &count);
        wgpuRenderPassEncoderSetBindGroup(gpu.pass, 0, group, count, offsets);
    }
    if (gpu.vertex_dirty && gpu.vertex.buffer)
        wgpuRenderPassEncoderSetVertexBuffer(gpu.pass, 0, ((gpu_buffer *)gpu.vertex.buffer)->handle, gpu.vertex.offset, WGPU_WHOLE_SIZE);
    if (indexed && gpu.index_dirty)
        wgpuRenderPassEncoderSetIndexBuffer(gpu.pass, ((gpu_buffer *)gpu.index.buffer)->handle,
            gpu.index_type == VK_INDEX_TYPE_UINT16 ? WGPUIndexFormat_Uint16 : WGPUIndexFormat_Uint32, gpu.index.offset, WGPU_WHOLE_SIZE);
    gpu.pipeline_dirty = gpu.constants_dirty = gpu.bindings_dirty = gpu.vertex_dirty = false;
    if (indexed) gpu.index_dirty = false;
}

static void gpu_draw(uint32_t vertices, uint32_t instances)
{
    gpu_flush_state(false);
    wgpuRenderPassEncoderDraw(gpu.pass, vertices, instances, 0, 0);
}

static void gpu_draw_indexed(uint32_t indices, uint32_t instances, uint32_t first, uint32_t vertex)
{
    gpu_flush_state(true);
    wgpuRenderPassEncoderDrawIndexed(gpu.pass, indices, instances, first, (int32_t)vertex, 0);
}

static bool gpu_reads(const gpu_pipeline *pipeline, unsigned binding)
{
    for (unsigned i = 0; i < pipeline->entry_count; ++i)
        if (pipeline->entries[i].binding == binding) return true;
    return false;
}

// WebGPU has one draw per call. Shaders that read `draws` need its number.
static void gpu_draw_indirect(gpu_slice commands, uint32_t offset, uint32_t count, uint32_t stride)
{
    const bool numbered = gpu_reads(gpu.pipeline, GPU_DRAWS);
    for (uint32_t i = 0; i < count; ++i) {
        if (numbered) {
            memcpy(gpu.constants + GPU_DRAW_INDEX, &i, sizeof(i));
            gpu.constants_dirty = true;
        }
        gpu_flush_state(true);
        wgpuRenderPassEncoderDrawIndexedIndirect(gpu.pass, ((gpu_buffer *)commands.buffer)->handle,
                                                 commands.offset + offset + (uint64_t)i * stride);
    }
}

// Compute bindings: storage buffers in order, then one optional image.
static WGPUComputePassEncoder gpu_bind_compute(VkPipeline handle, const gpu_slice *slices, unsigned count,
                                               const gpu_image *image, const void *constants, uint32_t bytes)
{
    const gpu_pipeline *pipeline = (const gpu_pipeline *)handle;
    gpu_binding slots[GPU_SLOTS] = {0};
    for (unsigned i = 0; i < count; ++i)
        slots[i] = (gpu_binding){.buffer = slices[i].buffer, .offset = slices[i].offset, .size = slices[i].size};
    if (image) gpu_set_image(slots, GPU_COMPUTE_BUFFERS, image, gpu.nearest);
    if (bytes) {
        _Alignas(16) char block[GPU_PUSH_BYTES] = {0};
        memcpy(block, constants, bytes);
        slots[GPU_CONSTANTS] = gpu_write_uniform(block, sizeof(block));
    }
    uint32_t offsets[GPU_SLOTS];
    unsigned dynamic;
    WGPUBindGroup group = gpu_find_group(pipeline, slots, offsets, &dynamic);
    WGPUComputePassEncoder pass = wgpuCommandEncoderBeginComputePass(gpu.encoder, NULL);
    wgpuComputePassEncoderSetPipeline(pass, pipeline->compute);
    wgpuComputePassEncoderSetBindGroup(pass, 0, group, dynamic, offsets);
    return pass;
}

static void gpu_dispatch(VkPipeline pipeline, const gpu_slice *slices, unsigned count, const gpu_image *image,
                         const void *constants, uint32_t bytes, uint32_t x, uint32_t y)
{
    WGPUComputePassEncoder pass = gpu_bind_compute(pipeline, slices, count, image, constants, bytes);
    wgpuComputePassEncoderDispatchWorkgroups(pass, x, y, 1);
    wgpuComputePassEncoderEnd(pass);
    wgpuComputePassEncoderRelease(pass);
}

// `groups` starts with the number of workgroups on each axis. The shader reads
// the same buffer, which one dispatch cannot also use for its size: copy it.
static void gpu_dispatch_indirect(VkPipeline pipeline, const gpu_slice *slices, unsigned count,
                                  const void *constants, uint32_t bytes, gpu_slice groups)
{
    gpu_slice size = gpu_take_slice(16, GPU_LOCAL);
    wgpuCommandEncoderCopyBufferToBuffer(gpu.encoder, ((gpu_buffer *)groups.buffer)->handle, groups.offset,
                                         ((gpu_buffer *)size.buffer)->handle, 0, 16);
    WGPUComputePassEncoder pass = gpu_bind_compute(pipeline, slices, count, NULL, constants, bytes);
    wgpuComputePassEncoderDispatchWorkgroupsIndirect(pass, ((gpu_buffer *)size.buffer)->handle, 0);
    wgpuComputePassEncoderEnd(pass);
    wgpuComputePassEncoderRelease(pass);
    gpu_retire(&size);
}

/* Copies recorded by the renderer. */

static __attribute__((unused)) void vkCmdCopyBufferToImage(VkCommandBuffer commands, VkBuffer buffer, VkImage image,
    VkImageLayout layout, uint32_t count, const VkBufferImageCopy *regions)
{
    (void)commands, (void)buffer, (void)image, (void)layout, (void)count, (void)regions;
    eng_error("the web target cannot copy images yet");
}

static __attribute__((unused)) void vkCmdCopyImage(VkCommandBuffer commands, VkImage from, VkImageLayout before,
    VkImage to, VkImageLayout after, uint32_t count, const VkImageCopy *regions)
{
    (void)commands, (void)from, (void)before, (void)to, (void)after, (void)count, (void)regions;
    eng_error("the web target cannot copy images yet");
}

static void vkCmdCopyImageToBuffer(VkCommandBuffer commands, VkImage image, VkImageLayout layout, VkBuffer buffer,
                                   uint32_t count, const VkBufferImageCopy *regions)
{
    (void)commands, (void)image, (void)layout, (void)buffer, (void)count, (void)regions;
    eng_error("the web target cannot write a screenshot yet");
}

static void vkCmdBindDescriptorSets(VkCommandBuffer commands, VkPipelineBindPoint point, VkPipelineLayout layout,
    uint32_t first, uint32_t count, const VkDescriptorSet *sets, uint32_t offsets, const uint32_t *offset)
{
    (void)commands, (void)point, (void)layout, (void)first, (void)count, (void)sets, (void)offsets, (void)offset;
}

static void gpu_write_texture(uint32_t index, const gpu_image *image)
{
    (void)index, (void)image;
    eng_error("the web target cannot sample pictures yet");
}

/* Device. */

static void vkGetPhysicalDeviceProperties(VkPhysicalDevice physical, VkPhysicalDeviceProperties *properties)
{
    (void)physical;
    WGPULimits limits = {0};
    wgpuDeviceGetLimits(gpu.device, &limits);
    memset(properties, 0, sizeof(*properties));
    properties->limits.maxImageDimension2D = limits.maxTextureDimension2D;
}

// The browser keeps what submitted work needs.
static VkResult vkDeviceWaitIdle(WGPUDevice device)
{
    (void)device;
    return VK_SUCCESS;
}

static void gpu_on_adapter(WGPURequestAdapterStatus status, WGPUAdapter adapter, WGPUStringView message, void *out, void *unused)
{
    (void)message, (void)unused;
    if (status == WGPURequestAdapterStatus_Success) *(WGPUAdapter *)out = adapter;
}

static void gpu_on_device(WGPURequestDeviceStatus status, WGPUDevice device, WGPUStringView message, void *out, void *unused)
{
    (void)unused;
    if (status == WGPURequestDeviceStatus_Success) *(WGPUDevice *)out = device;
    else fprintf(stderr, "%.*s\n", (int)message.length, message.data);
}

// The first error names the cause. Later ones repeat it every frame.
static void gpu_on_error(WGPUDevice const *device, WGPUErrorType type, WGPUStringView message, void *a, void *b)
{
    (void)device, (void)type, (void)a, (void)b;
    static bool reported;
    if (!reported) fprintf(stderr, "WebGPU: %.*s\n", (int)message.length, message.data);
    reported = true;
}

static void gpu_on_lost(WGPUDevice const *device, WGPUDeviceLostReason reason, WGPUStringView message, void *a, void *b)
{
    (void)device, (void)message, (void)a, (void)b;
    if (reason != WGPUDeviceLostReason_Destroyed) gpu.lost = true;
}

static void gpu_await(WGPUFuture future)
{
    if (wgpuInstanceWaitAny(gpu.instance, 1, &(WGPUFutureWaitInfo){.future = future}, UINT64_MAX) != WGPUWaitStatus_Success)
        eng_error("cannot wait for WebGPU");
}

static WGPUSampler gpu_sampler(WGPUFilterMode filter, bool compare, float levels)
{
    return wgpuDeviceCreateSampler(gpu.device, &(WGPUSamplerDescriptor){
        .addressModeU = WGPUAddressMode_ClampToEdge, .addressModeV = WGPUAddressMode_ClampToEdge,
        .addressModeW = WGPUAddressMode_ClampToEdge, .magFilter = filter, .minFilter = filter,
        .mipmapFilter = levels ? WGPUMipmapFilterMode_Linear : WGPUMipmapFilterMode_Nearest, .lodMaxClamp = levels,
        .compare = compare ? WGPUCompareFunction_LessEqual : WGPUCompareFunction_Undefined, .maxAnisotropy = 1});
}

// Counts the frames that the browser shows.
static int gpu_browser_frame;
static bool gpu_on_browser_frame(double time, void *unused)
{
    (void)time, (void)unused;
    ++gpu_browser_frame;
    return true;
}

static void gpu_open(void)
{
    const WGPUInstanceFeatureName wait = WGPUInstanceFeatureName_TimedWaitAny;
    gpu.instance = wgpuCreateInstance(&(WGPUInstanceDescriptor){.requiredFeatureCount = 1, .requiredFeatures = &wait});
    if (!gpu.instance) eng_error("this browser has no WebGPU");
    gpu_await(wgpuInstanceRequestAdapter(gpu.instance, &(WGPURequestAdapterOptions){
        .featureLevel = WGPUFeatureLevel_Core, .powerPreference = WGPUPowerPreference_HighPerformance},
        (WGPURequestAdapterCallbackInfo){.mode = WGPUCallbackMode_WaitAnyOnly, .callback = gpu_on_adapter, .userdata1 = &gpu.adapter}));
    if (!gpu.adapter) eng_error("this browser offers no WebGPU adapter");
    const WGPUFeatureName needed[] = {WGPUFeatureName_IndirectFirstInstance, WGPUFeatureName_DepthClipControl};
    for (unsigned i = 0; i < 2; ++i)
        if (!wgpuAdapterHasFeature(gpu.adapter, needed[i]))
            eng_error("WebGPU needs indirect-first-instance and depth-clip-control");
    WGPUFeatureName features[3] = {needed[0], needed[1]};
    size_t count = 2;
    const bool glow = wgpuAdapterHasFeature(gpu.adapter, WGPUFeatureName_RG11B10UfloatRenderable);
    if (glow) features[count++] = WGPUFeatureName_RG11B10UfloatRenderable;
    WGPULimits limits = {0};
    wgpuAdapterGetLimits(gpu.adapter, &limits);
    gpu_await(wgpuAdapterRequestDevice(gpu.adapter, &(WGPUDeviceDescriptor){
        .requiredFeatureCount = count, .requiredFeatures = features, .requiredLimits = &limits,
        .deviceLostCallbackInfo = {.mode = WGPUCallbackMode_AllowSpontaneous, .callback = gpu_on_lost},
        .uncapturedErrorCallbackInfo = {.callback = gpu_on_error}},
        (WGPURequestDeviceCallbackInfo){.mode = WGPUCallbackMode_WaitAnyOnly, .callback = gpu_on_device, .userdata1 = &gpu.device}));
    if (!gpu.device) eng_error("cannot open a WebGPU device");
    gpu.queue = wgpuDeviceGetQueue(gpu.device);
    gpu.groups = calloc(GPU_GROUPS, sizeof(*gpu.groups));
    if (!gpu.groups) eng_error("cannot allocate engine storage");
    gpu.frame = 1;
    gpu.nearest = gpu_sampler(WGPUFilterMode_Nearest, false, 0);
    gpu.linear = gpu_sampler(WGPUFilterMode_Linear, false, 0);
    gpu.mipmapped = gpu_sampler(WGPUFilterMode_Linear, false, 32);
    gpu.compare = gpu_sampler(WGPUFilterMode_Linear, true, 0);
    gpu.depth_format = VK_FORMAT_D32_SFLOAT;
    gpu.glow_format = glow ? VK_FORMAT_B10G11R11_UFLOAT_PACK32 : VK_FORMAT_R16G16B16A16_SFLOAT;
    if (!gpu_browser_frame++) emscripten_request_animation_frame_loop(gpu_on_browser_frame, NULL);
}

// Release swapchains and retire every other resource first.
static void gpu_close(void)
{
    if (!gpu.device)
        return;
    gpu_collect(UINT64_MAX);
    gpu_drop_groups();
    for (size_t i = 0; i < gpu.buffer_count; ++i) {
        wgpuBufferDestroy(gpu.buffers[i]->handle);
        wgpuBufferRelease(gpu.buffers[i]->handle);
        free(gpu.buffers[i]->data);
        free(gpu.buffers[i]);
    }
    for (unsigned pool = 0; pool < GPU_POOLS; ++pool)
        for (unsigned order = 0; order < 32; ++order)
            free(gpu.pools[pool][order].items);
    wgpuSamplerRelease(gpu.nearest);
    wgpuSamplerRelease(gpu.linear);
    wgpuSamplerRelease(gpu.mipmapped);
    wgpuSamplerRelease(gpu.compare);
    wgpuQueueRelease(gpu.queue);
    wgpuDeviceDestroy(gpu.device);
    wgpuDeviceRelease(gpu.device);
    wgpuAdapterRelease(gpu.adapter);
    wgpuInstanceRelease(gpu.instance);
    free(gpu.buffers);
    free(gpu.written);
    free(gpu.garbage);
    free(gpu.groups);
    memset(&gpu, 0, sizeof(gpu));
}

/* Windows. */

static void gpu_close_swapchain(gpu_swapchain *chain)
{
    if (!chain->surface)
        return;
    if (chain->image.view) wgpuTextureViewRelease((WGPUTextureView)chain->image.view);
    if (chain->image.handle) wgpuTextureRelease((WGPUTexture)chain->image.handle);
    wgpuSurfaceUnconfigure(chain->surface);
    wgpuSurfaceRelease(chain->surface);
    *chain = (gpu_swapchain){0};
}

static void gpu_open_swapchain(gpu_swapchain *chain, SDL_Window *window, bool prefer_linear)
{
    const char *canvas = SDL_GetStringProperty(SDL_GetWindowProperties(window), SDL_PROP_WINDOW_EMSCRIPTEN_CANVAS_ID_STRING, "#canvas");
    chain->surface = wgpuInstanceCreateSurface(gpu.instance, &(WGPUSurfaceDescriptor){
        .nextInChain = &(WGPUEmscriptenSurfaceSourceCanvasHTMLSelector){
            .chain = {.sType = WGPUSType_EmscriptenSurfaceSourceCanvasHTMLSelector}, .selector = GPU_TEXT(canvas)}.chain});
    if (!chain->surface)
        eng_error("cannot create Window surface");
    if (!gpu.surface_format) {
        // The browser copies every frame drawn in another order of channels.
        WGPUSurfaceCapabilities offered = {0};
        wgpuSurfaceGetCapabilities(chain->surface, gpu.adapter, &offered);
        if (offered.formatCount && offered.formats[0] == WGPUTextureFormat_RGBA8Unorm)
            gpu.surface_format = prefer_linear ? VK_FORMAT_R8G8B8A8_SRGB : VK_FORMAT_R8G8B8A8_UNORM;
        else
            gpu.surface_format = prefer_linear ? VK_FORMAT_B8G8R8A8_SRGB : VK_FORMAT_B8G8R8A8_UNORM;
        wgpuSurfaceCapabilitiesFreeMembers(offered);
    }
}

// Shaders apply the sRGB curve when the surface does not.
static bool gpu_surface_encodes(void)
{
    return gpu.surface_format == VK_FORMAT_B8G8R8A8_UNORM || gpu.surface_format == VK_FORMAT_R8G8B8A8_UNORM;
}

// The image of a window, or null when the browser has not shown the last one.
static gpu_image *gpu_acquire(gpu_swapchain *chain, uint32_t width, uint32_t height, bool wait)
{
    (void)wait;
    const int frame = gpu_browser_frame;
    if (frame == chain->shown) return NULL;
    const WGPUTextureFormat view = gpu_format(gpu.surface_format);
    if (chain->width != width || chain->height != height) {
        wgpuSurfaceConfigure(chain->surface, &(WGPUSurfaceConfiguration){.device = gpu.device,
            .format = view == WGPUTextureFormat_RGBA8Unorm || view == WGPUTextureFormat_RGBA8UnormSrgb
                ? WGPUTextureFormat_RGBA8Unorm : WGPUTextureFormat_BGRA8Unorm,
            .usage = WGPUTextureUsage_RenderAttachment,
            .width = width, .height = height, .viewFormatCount = 1, .viewFormats = &view,
            .alphaMode = WGPUCompositeAlphaMode_Opaque, .presentMode = WGPUPresentMode_Fifo});
        chain->width = width;
        chain->height = height;
    }
    WGPUSurfaceTexture current = {0};
    wgpuSurfaceGetCurrentTexture(chain->surface, &current);
    if (!current.texture) return NULL;
    if (chain->image.view) wgpuTextureViewRelease((WGPUTextureView)chain->image.view);
    if (chain->image.handle) wgpuTextureRelease((WGPUTexture)chain->image.handle);
    chain->image = (gpu_image){.handle = (VkImage)current.texture,
        .view = (VkImageView)wgpuTextureCreateView(current.texture, &(WGPUTextureViewDescriptor){.format = view,
            .dimension = WGPUTextureViewDimension_2D, .mipLevelCount = 1, .arrayLayerCount = 1,
            .aspect = WGPUTextureAspect_All, .usage = WGPUTextureUsage_RenderAttachment}),
        .format = gpu.surface_format, .width = width, .height = height, .levels = 1};
    chain->shown = frame;
    ++gpu.present_count;
    return &chain->image;
}

/* Frames. */

static bool gpu_begin_frame(void)
{
    gpu_collect(gpu.frame - 1);
    gpu.encoder = wgpuDeviceCreateCommandEncoder(gpu.device, NULL);
    gpu_retire(&gpu.uniforms);
    memset(gpu.bindings, 0, sizeof(gpu.bindings));
    gpu.pipeline = NULL;
    return true;
}

// Submit when a window was acquired. The browser shows it. Without one, the
// recording is dropped and the same frame starts again.
static bool gpu_end_frame(void)
{
    if (gpu.present_count) {
        gpu_send_written();
        WGPUCommandBuffer commands = wgpuCommandEncoderFinish(gpu.encoder, NULL);
        wgpuQueueSubmit(gpu.queue, 1, &commands);
        wgpuCommandBufferRelease(commands);
        gpu.present_count = 0;
        ++gpu.frame;
    }
    wgpuCommandEncoderRelease(gpu.encoder);
    gpu.encoder = NULL;
    return !gpu.lost;
}
