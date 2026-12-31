// Vulkan 1.3 layer of the renderer. SDL supplies windows, surfaces and input.
//
// CPU data is written straight into memory the GPU reads. A slice is a range
// of a persistently mapped buffer. New contents go to a new slice and the old
// one is retired until the frames that may read it have finished. Tables that
// change row by row use one copy per frame in flight (`gpu_mirror`).
//
// Every graphics pipeline shares one push descriptor layout, so bindings
// survive pipeline changes. Barriers are batched before each pass.
#define VK_NO_PROTOTYPES
#include <vulkan/vulkan.h>
#include <SDL3/SDL_vulkan.h>

enum { GPU_FRAMES = 2 };

static __attribute__((cold, noreturn)) void eng_error(const char *message);
extern void recs_parallel_range(void (*)(uint32_t, uint32_t, void *), uint32_t, uint32_t, uint32_t, void *);
static __attribute__((cold, noreturn)) void eng_sdl_error(const char *operation);
static void *eng_reserve(void *array, size_t *capacity, size_t required, size_t stride);

#ifdef ENG_STATS
#define GPU_STATS_FUNCTIONS(X) X(vkCreateQueryPool) X(vkDestroyQueryPool) X(vkCmdResetQueryPool) \
    X(vkCmdWriteTimestamp2) X(vkGetQueryPoolResults)
#else
#define GPU_STATS_FUNCTIONS(X)
#endif
#define GPU_INSTANCE_FUNCTIONS(X) \
    X(vkDestroyInstance) X(vkEnumeratePhysicalDevices) X(vkGetPhysicalDeviceProperties) \
    X(vkGetPhysicalDeviceFeatures2) X(vkGetPhysicalDeviceQueueFamilyProperties) \
    X(vkGetPhysicalDeviceMemoryProperties) X(vkGetPhysicalDeviceFormatProperties) \
    X(vkEnumerateDeviceExtensionProperties) X(vkCreateDevice) X(vkGetDeviceProcAddr) \
    X(vkDestroySurfaceKHR) X(vkGetPhysicalDeviceSurfaceSupportKHR) \
    X(vkGetPhysicalDeviceSurfaceCapabilitiesKHR) X(vkGetPhysicalDeviceSurfaceFormatsKHR) \
    X(vkGetPhysicalDeviceSurfacePresentModesKHR)
#define GPU_DEVICE_FUNCTIONS(X) \
    X(vkDestroyDevice) X(vkDeviceWaitIdle) X(vkGetDeviceQueue) X(vkQueueSubmit2) X(vkQueuePresentKHR) \
    X(vkAllocateMemory) X(vkFreeMemory) X(vkMapMemory) \
    X(vkCreateBuffer) X(vkDestroyBuffer) X(vkGetBufferMemoryRequirements) X(vkBindBufferMemory) \
    X(vkCreateImage) X(vkDestroyImage) X(vkGetImageMemoryRequirements) X(vkBindImageMemory) \
    X(vkCreateImageView) X(vkDestroyImageView) X(vkCreateSampler) X(vkDestroySampler) \
    X(vkCreateSemaphore) X(vkDestroySemaphore) X(vkWaitSemaphores) X(vkGetSemaphoreCounterValue) \
    X(vkCreateCommandPool) X(vkDestroyCommandPool) X(vkResetCommandPool) X(vkAllocateCommandBuffers) \
    X(vkBeginCommandBuffer) X(vkEndCommandBuffer) \
    X(vkCreateDescriptorPool) X(vkDestroyDescriptorPool) X(vkAllocateDescriptorSets) X(vkUpdateDescriptorSets) \
    X(vkCmdBindDescriptorSets) X(vkCreateDescriptorSetLayout) X(vkDestroyDescriptorSetLayout) \
    X(vkCreatePipelineLayout) X(vkDestroyPipelineLayout) X(vkCreateShaderModule) X(vkDestroyShaderModule) \
    X(vkCreateGraphicsPipelines) X(vkCreateComputePipelines) X(vkDestroyPipeline) \
    X(vkCreateSwapchainKHR) X(vkDestroySwapchainKHR) X(vkGetSwapchainImagesKHR) X(vkAcquireNextImageKHR) \
    X(vkCmdPipelineBarrier2) X(vkCmdBeginRendering) X(vkCmdEndRendering) X(vkCmdSetViewport) \
    X(vkCmdSetScissor) X(vkCmdSetCullMode) X(vkCmdBindPipeline) X(vkCmdPushDescriptorSetKHR) \
    X(vkCmdPushConstants) X(vkCmdBindVertexBuffers) X(vkCmdBindIndexBuffer) X(vkCmdDraw) \
    X(vkCmdDrawIndexed) X(vkCmdDrawIndexedIndirect) X(vkCmdDispatch) X(vkCmdDispatchIndirect) X(vkCmdCopyBufferToImage) \
    X(vkCmdCopyImage) X(vkCmdCopyImageToBuffer) X(vkCmdSetFragmentShadingRateKHR) GPU_STATS_FUNCTIONS(X)
#define GPU_DECLARE(name) static PFN_##name name;
GPU_INSTANCE_FUNCTIONS(GPU_DECLARE)
GPU_DEVICE_FUNCTIONS(GPU_DECLARE)
#undef GPU_DECLARE

typedef struct {
    VkBuffer buffer;
    VkDeviceSize offset;
    char *data; // null in GPU-only memory
    uint32_t size;
    uint8_t order, pool;
} gpu_slice;

// Images carry their current use. A change of use emits one exact barrier.
typedef enum { GPU_UNDEFINED, GPU_ATTACHMENT, GPU_TESTED, GPU_SAMPLED, GPU_COPY_SOURCE, GPU_COPY_TARGET, GPU_PRESENT } gpu_use;
typedef struct {
    VkImage handle;
    VkImageView view;
    VkDeviceMemory memory;
    VkFormat format;
    uint32_t width, height;
    uint32_t levels; // more than one selects mipmapped sampling
    bool tiled;      // repeats past its edges
    gpu_use use;
} gpu_image;

typedef struct {
    VkSurfaceKHR surface;
    VkSwapchainKHR handle;
    gpu_image *images;
    VkSemaphore *presentable; // per image
    VkSemaphore acquired[GPU_FRAMES];
    uint32_t count, index, width, height;
    bool stale;
} gpu_swapchain;

// Binding numbers of the graphics layout, shared with the shaders.
enum {
    GPU_LEAVES, GPU_ROWS, GPU_VISIBLE, GPU_VIEW, GPU_BATCH, GPU_OUTPUT, GPU_SHADOWS, GPU_CAMERA,
    GPU_SHADOW_MAPS, GPU_TEXTURE = 12, GPU_TEXTURE_2, GPU_TILES, GPU_LIGHTS, GPU_MATERIALS, GPU_DRAWS, GPU_UVS, GPU_BINDINGS,
    GPU_QUADS = GPU_LEAVES
};
enum { GPU_COMPUTE_BUFFERS = 8, GPU_PUSH_BYTES = 128 };
enum { GPU_MAPPED, GPU_LOCAL, GPU_POOLS };
enum { GPU_MIN_ORDER = 8, GPU_CHUNK_ORDER = 24 };

typedef struct { VkBuffer buffer; VkDeviceMemory memory; } gpu_chunk;
typedef struct { gpu_slice *items; size_t count, capacity; } gpu_slices;
typedef struct { uint64_t frame; gpu_slice slice; gpu_image *image; } gpu_garbage;

static struct {
    VkInstance instance;
    VkPhysicalDevice physical;
    VkDevice device;
    VkQueue queue;
    uint32_t family;
    bool lost, readable; // `readable` window images can be copied to the CPU
    VkPhysicalDeviceMemoryProperties memory;
    VkFormat surface_format, glow_format, depth_format;
    bool rates; // One color can cover several pixels.
    VkSampler nearest, linear, mipmapped, compare, repeated;
    VkDescriptorSetLayout graphics_set, compute_set, texture_set;
    // The pictures of surfaces, written once.
    VkDescriptorPool texture_pool;
    VkDescriptorSet textures;
    VkPipelineLayout graphics_layout, compute_layout;

    // Frame `frame` is being recorded. The timeline holds the last finished one.
    VkSemaphore timeline;
    uint64_t frame;
    struct { VkCommandPool pool; VkCommandBuffer commands; } frames[GPU_FRAMES];
    VkCommandBuffer commands;
    gpu_swapchain **presents;
    size_t present_count, present_capacity;

    gpu_chunk *chunks;
    size_t chunk_count, chunk_capacity;
    struct { gpu_slice chunk; uint32_t used; gpu_slices free[32]; } pools[GPU_POOLS];
    gpu_garbage *garbage; // first in, first out
    size_t garbage_first, garbage_count, garbage_capacity;
    gpu_slice uniforms;
    uint32_t uniform_used;

    VkImageMemoryBarrier2 barriers[32];
    uint32_t barrier_count;
    VkMemoryBarrier2 hazard;
    uint32_t dirty_bindings;
    union { VkDescriptorBufferInfo buffer; VkDescriptorImageInfo image; } bindings[GPU_BINDINGS];
} gpu;

// Measurement builds charge CPU and GPU time to the pass that just ended.
#ifdef ENG_STATS
#define GPU_PASSES(X) X(wait) X(acquire) X(upload) X(cull) X(lights) X(shadow_cull) X(shadow_draw) \
    X(opaque) X(surfaces) X(glow) X(ui) X(submit)
#define GPU_PASS_ID(name) GPU_PASS_##name,
enum { GPU_PASSES(GPU_PASS_ID) GPU_PASS_COUNT, GPU_MARKS = 128 };
static struct {
    VkQueryPool pools[GPU_FRAMES];
    uint8_t tags[GPU_FRAMES][GPU_MARKS];
    uint32_t used[GPU_FRAMES];
    double period, gpu[GPU_PASS_COUNT], total, worst;
    uint64_t cpu[GPU_PASS_COUNT], last, frames;
} gpu_stats;

static void gpu_mark(unsigned pass)
{
    const uint64_t now = recs_now();
    gpu_stats.cpu[pass] += now - gpu_stats.last;
    gpu_stats.last = now;
    if (pass <= GPU_PASS_acquire || pass == GPU_PASS_submit) return;
    const unsigned slot = gpu.frame % GPU_FRAMES;
    const uint32_t mark = gpu_stats.used[slot];
    if (mark == GPU_MARKS) return;
    gpu_stats.tags[slot][gpu_stats.used[slot]++] = (uint8_t)pass;
    vkCmdWriteTimestamp2(gpu.commands, VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT, gpu_stats.pools[slot], mark);
}
#define GPU_MARK(name) gpu_mark(GPU_PASS_##name)

// The frame that last used this slot has finished.
static void gpu_begin_marks(void)
{
    const unsigned slot = gpu.frame % GPU_FRAMES;
    uint64_t times[GPU_MARKS];
    const uint32_t used = gpu_stats.used[slot];
    if (!gpu_stats.pools[slot]) {
        VkPhysicalDeviceProperties properties;
        vkGetPhysicalDeviceProperties(gpu.physical, &properties);
        gpu_stats.period = properties.limits.timestampPeriod;
        vkCreateQueryPool(gpu.device, &(VkQueryPoolCreateInfo){.sType = VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
            .queryType = VK_QUERY_TYPE_TIMESTAMP, .queryCount = GPU_MARKS}, NULL, &gpu_stats.pools[slot]);
    } else if (used > 1 && vkGetQueryPoolResults(gpu.device, gpu_stats.pools[slot], 0, used, sizeof(times), times,
                   sizeof(*times), VK_QUERY_RESULT_64_BIT) == VK_SUCCESS) {
        for (uint32_t i = 1; i < used; ++i)
            gpu_stats.gpu[gpu_stats.tags[slot][i]] += (double)(times[i] - times[i - 1]) * gpu_stats.period;
        const double total = (double)(times[used - 1] - times[0]) * gpu_stats.period;
        gpu_stats.total += total;
        gpu_stats.worst = total > gpu_stats.worst ? total : gpu_stats.worst;
        ++gpu_stats.frames;
    }
    gpu_stats.used[slot] = 0;
    vkCmdResetQueryPool(gpu.commands, gpu_stats.pools[slot], 0, GPU_MARKS);
    GPU_MARK(upload);
}

static void gpu_print_marks(double frames)
{
#define GPU_PASS_NAME(name) #name,
    static const char *const names[] = {GPU_PASSES(GPU_PASS_NAME)};
    const double measured = gpu_stats.frames ? (double)gpu_stats.frames : 1;
    printf("gpu_us %.0f gpu_worst_us %.0f |", gpu_stats.total / 1e3 / measured, gpu_stats.worst / 1e3);
    for (unsigned i = 0; i < GPU_PASS_COUNT; ++i)
        printf(" %s %.0f/%.0f", names[i], (double)gpu_stats.cpu[i] / 1e3 / frames, gpu_stats.gpu[i] / 1e3 / measured);
    printf(" (cpu/gpu us)\n");
    memset(gpu_stats.cpu, 0, sizeof(gpu_stats.cpu));
    memset(gpu_stats.gpu, 0, sizeof(gpu_stats.gpu));
    gpu_stats.total = gpu_stats.worst = 0;
    gpu_stats.frames = 0;
}
#else
#define GPU_MARK(name) ((void)0)
#endif

static __attribute__((cold, noreturn)) void gpu_error(const char *operation, VkResult result)
{
    char message[256];
    snprintf(message, sizeof(message), "%s: Vulkan error %d", operation, (int)result);
    eng_error(message);
}

static void gpu_check(VkResult result, const char *operation)
{
    if (result < 0)
        gpu_error(operation, result);
}

// A lost device or surface ends the frame. The caller rebuilds the device.
static bool gpu_alive(VkResult result, const char *operation)
{
    if (result == VK_ERROR_DEVICE_LOST || result == VK_ERROR_SURFACE_LOST_KHR) {
        gpu.lost = true;
        return false;
    }
    gpu_check(result, operation);
    return true;
}

/* Memory. */

// `image` is the only content of its memory, or VK_NULL_HANDLE.
static VkDeviceMemory gpu_allocate(VkMemoryRequirements need, unsigned pool, VkImage image)
{
    // Integrated GPUs and resizable BARs expose mapped device memory. Any
    // other device falls back to coherent host memory for the same pool.
    const VkMemoryPropertyFlags host = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    const VkMemoryPropertyFlags wanted[2] = {
        VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT | (pool == GPU_MAPPED ? host : 0), pool == GPU_MAPPED ? host : 0
    };
    VkResult result = VK_ERROR_OUT_OF_DEVICE_MEMORY;
    for (unsigned pass = 0; pass < 2; ++pass)
        for (uint32_t type = 0; type < gpu.memory.memoryTypeCount; ++type) {
            const VkMemoryPropertyFlags flags = gpu.memory.memoryTypes[type].propertyFlags;
            if (!(need.memoryTypeBits >> type & 1) || (flags & wanted[pass]) != wanted[pass]
                || (flags & VK_MEMORY_PROPERTY_PROTECTED_BIT))
                continue;
            VkDeviceMemory memory;
            result = vkAllocateMemory(gpu.device, &(VkMemoryAllocateInfo){
                .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
                // Drivers compress the images that they know to be alone.
                .pNext = image ? &(VkMemoryDedicatedAllocateInfo){
                    .sType = VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO, .image = image} : NULL,
                .allocationSize = need.size, .memoryTypeIndex = type}, NULL, &memory);
            if (result == VK_SUCCESS)
                return memory;
        }
    gpu_error("cannot allocate GPU memory", result);
}

static gpu_slice gpu_new_chunk(uint32_t size, unsigned pool)
{
    gpu_chunk chunk;
    gpu_slice slice = {.size = size, .pool = (uint8_t)pool};
    gpu_check(vkCreateBuffer(gpu.device, &(VkBufferCreateInfo){
        .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = size,
        .usage = VK_BUFFER_USAGE_STORAGE_BUFFER_BIT | VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT
            | VK_BUFFER_USAGE_VERTEX_BUFFER_BIT | VK_BUFFER_USAGE_INDEX_BUFFER_BIT
            | VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT | VK_BUFFER_USAGE_TRANSFER_SRC_BIT
            | VK_BUFFER_USAGE_TRANSFER_DST_BIT}, NULL, &chunk.buffer),
        "cannot create a GPU buffer");
    VkMemoryRequirements need;
    vkGetBufferMemoryRequirements(gpu.device, chunk.buffer, &need);
    chunk.memory = gpu_allocate(need, pool, VK_NULL_HANDLE);
    gpu_check(vkBindBufferMemory(gpu.device, chunk.buffer, chunk.memory, 0), "cannot bind GPU memory");
    if (pool == GPU_MAPPED)
        gpu_check(vkMapMemory(gpu.device, chunk.memory, 0, VK_WHOLE_SIZE, 0, (void **)&slice.data),
                  "cannot map GPU memory");
    gpu.chunks = eng_reserve(gpu.chunks, &gpu.chunk_capacity, gpu.chunk_count + 1, sizeof(*gpu.chunks));
    gpu.chunks[gpu.chunk_count++] = chunk;
    slice.buffer = chunk.buffer;
    return slice;
}

// Slices have power-of-two sizes and are recycled by size. Their offsets
// satisfy every alignment the renderer needs.
static gpu_slice gpu_new_slice(size_t size, unsigned pool)
{
    if (size > UINT32_C(1) << 31)
        eng_error("engine data exceeds GPU buffer capacity");
    unsigned order = GPU_MIN_ORDER;
    while ((size_t)1 << order < size)
        ++order;
    gpu_slices *free = &gpu.pools[pool].free[order];
    if (free->count)
        return free->items[--free->count];
    const uint32_t bytes = UINT32_C(1) << order;
    gpu_slice slice;
    if (order >= GPU_CHUNK_ORDER) {
        slice = gpu_new_chunk(bytes, pool);
    } else {
        slice = gpu.pools[pool].chunk;
        if (!slice.buffer || slice.size - gpu.pools[pool].used < bytes) {
            // The tail of the previous chunk stays unused.
            slice = gpu.pools[pool].chunk = gpu_new_chunk(UINT32_C(1) << GPU_CHUNK_ORDER, pool);
            gpu.pools[pool].used = 0;
        }
        slice.offset = gpu.pools[pool].used;
        if (slice.data)
            slice.data += slice.offset;
        gpu.pools[pool].used += bytes;
    }
    slice.size = bytes;
    slice.order = (uint8_t)order;
    return slice;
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

static void gpu_destroy_image(gpu_image *image)
{
    vkDestroyImageView(gpu.device, image->view, NULL);
    vkDestroyImage(gpu.device, image->handle, NULL);
    vkFreeMemory(gpu.device, image->memory, NULL);
    free(image);
}

static void gpu_collect(uint64_t finished)
{
    while (gpu.garbage_first < gpu.garbage_count && gpu.garbage[gpu.garbage_first].frame <= finished) {
        const gpu_garbage item = gpu.garbage[gpu.garbage_first++];
        if (item.image) {
            gpu_destroy_image(item.image);
        } else {
            gpu_slices *free = &gpu.pools[item.slice.pool].free[item.slice.order];
            free->items = eng_reserve(free->items, &free->capacity, free->count + 1, sizeof(*free->items));
            free->items[free->count++] = item.slice;
        }
    }
    if (gpu.garbage_first == gpu.garbage_count)
        gpu.garbage_first = gpu.garbage_count = 0;
}

// Replace the whole contents. Write the result front to back: the memory
// can be write-combined and must never be read.
static void *gpu_rewrite(gpu_slice *slice, size_t size)
{
    gpu_retire(slice);
    *slice = gpu_new_slice(size, GPU_MAPPED);
    return slice->data;
}

// One copy of a CPU table per frame in flight. A changed row is written once
// into each copy, when the frame that owns the copy is recorded.
typedef struct {
    struct { gpu_slice slice; uint64_t *dirty; size_t words; } frames[GPU_FRAMES];
} gpu_mirror;

static inline void gpu_reserve_marks(gpu_mirror *mirror, size_t rows)
{
    for (unsigned i = 0; i < GPU_FRAMES; ++i) {
        const size_t words = mirror->frames[i].words;
        if ((rows + 63) / 64 <= words) continue;
        mirror->frames[i].dirty = eng_reserve(mirror->frames[i].dirty, &mirror->frames[i].words,
                                              (rows + 63) / 64, sizeof(uint64_t));
        memset(mirror->frames[i].dirty + words, 0, (mirror->frames[i].words - words) * sizeof(uint64_t));
    }
}

static inline void gpu_touch(gpu_mirror *mirror, size_t row)
{
    gpu_reserve_marks(mirror, row + 1);
    for (unsigned i = 0; i < GPU_FRAMES; ++i)
        mirror->frames[i].dirty[row / 64] |= UINT64_C(1) << (row % 64);
}

typedef struct { char *to; const char *from; uint64_t *dirty; size_t count, stride; } gpu_copy;

static void gpu_copy_rows(uint32_t first, uint32_t last, void *context)
{
    const gpu_copy *copy = context;
    for (size_t word = first; word < last; ++word) {
        uint64_t bits = copy->dirty[word];
        if (!bits) continue;
        copy->dirty[word] = 0;
        while (bits) {
            // Neighbors are copied together.
            const unsigned start = (unsigned)__builtin_ctzll(bits);
            const uint64_t run = ~(bits >> start);
            const unsigned length = run ? (unsigned)__builtin_ctzll(run) : 64;
            bits = length + start >= 64 ? 0 : bits >> (start + length) << (start + length);
            const size_t row = word * 64 + start;
            if (row >= copy->count) break;
            const size_t rows = length < copy->count - row ? length : copy->count - row;
            memcpy(copy->to + row * copy->stride, copy->from + row * copy->stride, rows * copy->stride);
        }
    }
}

// Rows past `count` lose their mark. Touch them again when the table regrows.
static inline __attribute__((always_inline)) gpu_slice gpu_sync(gpu_mirror *mirror, const void *rows,
                                                               size_t count, size_t stride)
{
    const unsigned frame = gpu.frame % GPU_FRAMES;
    gpu_slice *slice = &mirror->frames[frame].slice;
    uint64_t *dirty = mirror->frames[frame].dirty;
    const size_t words = mirror->frames[frame].words;
    if (!slice->buffer || slice->size < count * stride) {
        memcpy(gpu_rewrite(slice, count * stride), rows, count * stride);
        if (words)
            memset(dirty, 0, words * sizeof(*dirty));
        return *slice;
    }
    gpu_copy copy = {slice->data, rows, dirty, count, stride};
    recs_parallel_range(gpu_copy_rows, 0, (uint32_t)words, 64, &copy);
    return *slice;
}

static void gpu_release_mirror(gpu_mirror *mirror)
{
    for (unsigned i = 0; i < GPU_FRAMES; ++i) {
        gpu_retire(&mirror->frames[i].slice);
        free(mirror->frames[i].dirty);
    }
    *mirror = (gpu_mirror){0};
}

/* Images and barriers. */

static bool gpu_is_depth(VkFormat format)
{
    return format == gpu.depth_format || format == VK_FORMAT_D16_UNORM;
}

static VkImageView gpu_view(VkImage image, VkFormat format)
{
    const bool depth = gpu_is_depth(format);
    VkImageView view;
    gpu_check(vkCreateImageView(gpu.device, &(VkImageViewCreateInfo){
        .sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = image,
        .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = format,
        .subresourceRange = {depth ? VK_IMAGE_ASPECT_DEPTH_BIT : VK_IMAGE_ASPECT_COLOR_BIT, 0, VK_REMAINING_MIP_LEVELS, 0, 1}}, NULL, &view),
        "cannot create an image view");
    return view;
}

static gpu_image *gpu_new_mipmaps(VkFormat format, VkImageUsageFlags usage, uint32_t width, uint32_t height, uint32_t levels)
{
    gpu_image *image = malloc(sizeof(*image));
    if (!image)
        eng_error("cannot allocate engine storage");
    *image = (gpu_image){.format = format, .width = width, .height = height, .levels = levels};
    gpu_check(vkCreateImage(gpu.device, &(VkImageCreateInfo){
        .sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .imageType = VK_IMAGE_TYPE_2D, .format = format,
        .extent = {width, height, 1}, .mipLevels = levels, .arrayLayers = 1, .samples = VK_SAMPLE_COUNT_1_BIT,
        .tiling = VK_IMAGE_TILING_OPTIMAL, .usage = usage | VK_IMAGE_USAGE_SAMPLED_BIT}, NULL, &image->handle),
        "cannot create an engine image");
    VkMemoryRequirements need;
    vkGetImageMemoryRequirements(gpu.device, image->handle, &need);
    image->memory = gpu_allocate(need, GPU_LOCAL, image->handle);
    gpu_check(vkBindImageMemory(gpu.device, image->handle, image->memory, 0), "cannot bind image memory");
    image->view = gpu_view(image->handle, format);
    return image;
}

static gpu_image *gpu_new_image(VkFormat format, VkImageUsageFlags usage, uint32_t width, uint32_t height)
{
    return gpu_new_mipmaps(format, usage, width, height, 1);
}

typedef struct { VkImageLayout layout; VkPipelineStageFlags2 stages; VkAccessFlags2 writes, reads; } gpu_access;

static gpu_access gpu_image_access(const gpu_image *image, gpu_use use)
{
    const bool depth = gpu_is_depth(image->format);
    switch (use) {
        case GPU_ATTACHMENT:
            return depth ? (gpu_access){VK_IMAGE_LAYOUT_ATTACHMENT_OPTIMAL,
                VK_PIPELINE_STAGE_2_EARLY_FRAGMENT_TESTS_BIT | VK_PIPELINE_STAGE_2_LATE_FRAGMENT_TESTS_BIT,
                VK_ACCESS_2_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT, VK_ACCESS_2_DEPTH_STENCIL_ATTACHMENT_READ_BIT}
                : (gpu_access){VK_IMAGE_LAYOUT_ATTACHMENT_OPTIMAL, VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT,
                VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT, VK_ACCESS_2_COLOR_ATTACHMENT_READ_BIT};
        case GPU_TESTED:
            // Depth tests and shader reads of the same image in one pass.
            return (gpu_access){VK_IMAGE_LAYOUT_READ_ONLY_OPTIMAL,
                VK_PIPELINE_STAGE_2_EARLY_FRAGMENT_TESTS_BIT | VK_PIPELINE_STAGE_2_LATE_FRAGMENT_TESTS_BIT
                    | VK_PIPELINE_STAGE_2_FRAGMENT_SHADER_BIT,
                0, VK_ACCESS_2_DEPTH_STENCIL_ATTACHMENT_READ_BIT | VK_ACCESS_2_SHADER_SAMPLED_READ_BIT};
        case GPU_SAMPLED:
            return (gpu_access){VK_IMAGE_LAYOUT_READ_ONLY_OPTIMAL,
                VK_PIPELINE_STAGE_2_FRAGMENT_SHADER_BIT | VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT,
                0, VK_ACCESS_2_SHADER_SAMPLED_READ_BIT};
        case GPU_COPY_SOURCE:
            return (gpu_access){VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_PIPELINE_STAGE_2_COPY_BIT,
                0, VK_ACCESS_2_TRANSFER_READ_BIT};
        case GPU_COPY_TARGET:
            return (gpu_access){VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_PIPELINE_STAGE_2_COPY_BIT,
                VK_ACCESS_2_TRANSFER_WRITE_BIT, 0};
        case GPU_PRESENT:
            // The stage links with the acquire and present semaphores.
            return (gpu_access){VK_IMAGE_LAYOUT_PRESENT_SRC_KHR, VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT, 0, 0};
        default:
            return (gpu_access){VK_IMAGE_LAYOUT_UNDEFINED, VK_PIPELINE_STAGE_2_NONE, 0, 0};
    }
}

static void gpu_flush_barriers(void)
{
    if (!gpu.barrier_count && !gpu.hazard.srcStageMask)
        return;
    gpu.hazard.sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER_2;
    vkCmdPipelineBarrier2(gpu.commands, &(VkDependencyInfo){
        .sType = VK_STRUCTURE_TYPE_DEPENDENCY_INFO,
        .memoryBarrierCount = gpu.hazard.srcStageMask != 0, .pMemoryBarriers = &gpu.hazard,
        .imageMemoryBarrierCount = gpu.barrier_count, .pImageMemoryBarriers = gpu.barriers});
    gpu.barrier_count = 0;
    gpu.hazard = (VkMemoryBarrier2){0};
}

// Declare the next use of an image, outside of any pass. The barrier joins
// the batch submitted before the next command.
static void gpu_transition(gpu_image *image, gpu_use use, bool discard)
{
    const gpu_access before = gpu_image_access(image, image->use), after = gpu_image_access(image, use);
    if (image->use == use && !after.writes)
        return;
    if (gpu.barrier_count == sizeof(gpu.barriers) / sizeof(*gpu.barriers))
        gpu_flush_barriers();
    // A barrier names every aspect of its image.
    const VkImageAspectFlags aspects = !gpu_is_depth(image->format) ? VK_IMAGE_ASPECT_COLOR_BIT
        : VK_IMAGE_ASPECT_DEPTH_BIT | (image->format == VK_FORMAT_D32_SFLOAT_S8_UINT ? VK_IMAGE_ASPECT_STENCIL_BIT : 0);
    gpu.barriers[gpu.barrier_count++] = (VkImageMemoryBarrier2){
        .sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2,
        .srcStageMask = before.stages, .srcAccessMask = before.writes,
        .dstStageMask = after.stages, .dstAccessMask = after.writes | after.reads,
        .oldLayout = discard ? VK_IMAGE_LAYOUT_UNDEFINED : before.layout, .newLayout = after.layout,
        .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
        .image = image->handle,
        .subresourceRange = {aspects, 0, VK_REMAINING_MIP_LEVELS, 0, 1}
    };
    image->use = use;
}

// Order buffer accesses between shader stages.
static void gpu_hazard(VkPipelineStageFlags2 before, VkAccessFlags2 writes,
                       VkPipelineStageFlags2 after, VkAccessFlags2 access)
{
    gpu.hazard.srcStageMask |= before;
    gpu.hazard.srcAccessMask |= writes;
    gpu.hazard.dstStageMask |= after;
    gpu.hazard.dstAccessMask |= access;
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
    // Clip space has its Y axis up.
    vkCmdSetViewport(gpu.commands, 0, 1, &(VkViewport){
        (float)x, (float)y + (float)height, (float)width, -(float)height, 0, 1});
}

static void gpu_scissor(uint32_t x, uint32_t y, uint32_t width, uint32_t height)
{
    vkCmdSetScissor(gpu.commands, 0, 1, &(VkRect2D){{(int32_t)x, (int32_t)y}, {width, height}});
}

static VkRenderingAttachmentInfo gpu_attachment(const gpu_target *target)
{
    static const VkAttachmentLoadOp loads[] = {
        VK_ATTACHMENT_LOAD_OP_LOAD, VK_ATTACHMENT_LOAD_OP_CLEAR, VK_ATTACHMENT_LOAD_OP_DONT_CARE
    };
    const bool tested = target->tested;
    gpu_transition(target->image, tested ? GPU_TESTED : GPU_ATTACHMENT, target->load != GPU_LOAD);
    VkRenderingAttachmentInfo info = {
        .sType = VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO, .imageView = target->image->view,
        .imageLayout = tested ? VK_IMAGE_LAYOUT_READ_ONLY_OPTIMAL : VK_IMAGE_LAYOUT_ATTACHMENT_OPTIMAL,
        .loadOp = loads[target->load],
        .storeOp = tested ? VK_ATTACHMENT_STORE_OP_NONE : target->transient ? VK_ATTACHMENT_STORE_OP_DONT_CARE : VK_ATTACHMENT_STORE_OP_STORE,
    };
    memcpy(&info.clearValue, target->clear, sizeof(target->clear));
    return info;
}

// The viewport and scissor start as the whole target.
static void gpu_begin_pass(const gpu_target *colors, uint32_t count, const gpu_target *depth)
{
    VkRenderingAttachmentInfo color_info[2], depth_info;
    for (uint32_t i = 0; i < count; ++i)
        color_info[i] = gpu_attachment(&colors[i]);
    if (depth)
        depth_info = gpu_attachment(depth);
    gpu_flush_barriers();
    const gpu_image *image = count ? colors->image : depth->image;
    VkRect2D area = {.extent = {image->width, image->height}};
    if (!count && depth->area.extent.width) area = depth->area;
    vkCmdBeginRendering(gpu.commands, &(VkRenderingInfo){
        .sType = VK_STRUCTURE_TYPE_RENDERING_INFO, .renderArea = area,
        .layerCount = 1, .colorAttachmentCount = count, .pColorAttachments = color_info,
        .pDepthAttachment = depth ? &depth_info : NULL});
    gpu_viewport(0, 0, image->width, image->height);
    gpu_scissor((uint32_t)area.offset.x, (uint32_t)area.offset.y, area.extent.width, area.extent.height);
}

static void gpu_end_pass(void)
{
    vkCmdEndRendering(gpu.commands);
}

static void gpu_bind_range(unsigned binding, gpu_slice slice, VkDeviceSize offset, VkDeviceSize size)
{
    gpu.bindings[binding].buffer = (VkDescriptorBufferInfo){slice.buffer, slice.offset + offset, size};
    gpu.dirty_bindings |= 1u << binding;
}

static void gpu_bind(unsigned binding, gpu_slice slice)
{
    gpu_bind_range(binding, slice, 0, slice.size);
}

static void gpu_bind_image(unsigned binding, const gpu_image *image)
{
    // Integer and depth images are fetched by texel, except shadow maps.
    const bool fetched = image->format == gpu.depth_format || image->format == VK_FORMAT_R32G32_UINT
        || image->format == VK_FORMAT_R32G32B32A32_UINT;
    gpu.bindings[binding].image = (VkDescriptorImageInfo){
        binding < GPU_TEXTURE ? gpu.compare : fetched ? gpu.nearest : image->tiled ? gpu.repeated : image->levels > 1 ? gpu.mipmapped : gpu.linear,
        image->view, VK_IMAGE_LAYOUT_READ_ONLY_OPTIMAL
    };
    gpu.dirty_bindings |= 1u << binding;
}

// Uniform data lives in one slice per frame, refilled from the start.
static void gpu_uniform(unsigned binding, const void *data, uint32_t size)
{
    if (!gpu.uniforms.buffer || gpu.uniforms.size - gpu.uniform_used < size) {
        gpu_rewrite(&gpu.uniforms, 1 << 16);
        gpu.uniform_used = 0;
    }
    memcpy(gpu.uniforms.data + gpu.uniform_used, data, size);
    gpu_bind_range(binding, gpu.uniforms, gpu.uniform_used, size);
    gpu.uniform_used = (gpu.uniform_used + size + 255) & ~255u;
}

static void gpu_constants(const void *data, uint32_t size)
{
    vkCmdPushConstants(gpu.commands, gpu.graphics_layout, VK_SHADER_STAGE_VERTEX_BIT, 0, size, data);
}

static VkDescriptorType gpu_binding_type(unsigned binding)
{
    return binding >= GPU_VIEW && binding <= GPU_CAMERA ? VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER
        : binding >= GPU_SHADOW_MAPS && binding <= GPU_TEXTURE_2 ? VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER
        : VK_DESCRIPTOR_TYPE_STORAGE_BUFFER;
}

static void gpu_flush_bindings(void)
{
    VkWriteDescriptorSet writes[GPU_BINDINGS];
    uint32_t count = 0;
    for (uint32_t bits = gpu.dirty_bindings; bits; bits &= bits - 1) {
        const unsigned binding = (unsigned)__builtin_ctz(bits);
        writes[count++] = (VkWriteDescriptorSet){
            .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstBinding = binding, .descriptorCount = 1,
            .descriptorType = gpu_binding_type(binding), .pBufferInfo = &gpu.bindings[binding].buffer,
            .pImageInfo = &gpu.bindings[binding].image
        };
    }
    if (count)
        vkCmdPushDescriptorSetKHR(gpu.commands, VK_PIPELINE_BIND_POINT_GRAPHICS, gpu.graphics_layout, 0, count, writes);
    gpu.dirty_bindings = 0;
}

static void gpu_draw(uint32_t vertices, uint32_t instances)
{
    gpu_flush_bindings();
    vkCmdDraw(gpu.commands, vertices, instances, 0, 0);
}

static void gpu_draw_indexed(uint32_t indices, uint32_t instances, uint32_t first, uint32_t vertex)
{
    gpu_flush_bindings();
    vkCmdDrawIndexed(gpu.commands, indices, instances, first, (int32_t)vertex, 0);
}

static void gpu_draw_indirect(gpu_slice commands, uint32_t offset, uint32_t count, uint32_t stride)
{
    gpu_flush_bindings();
    vkCmdDrawIndexedIndirect(gpu.commands, commands.buffer, commands.offset + offset, count, stride);
}

// Compute bindings: storage buffers in order, then one optional image.
static void gpu_bind_compute(VkPipeline pipeline, const gpu_slice *slices, unsigned count, const gpu_image *image,
                             const void *constants, uint32_t bytes)
{
    gpu_flush_barriers();
    VkDescriptorBufferInfo buffers[GPU_COMPUTE_BUFFERS];
    VkDescriptorImageInfo texture;
    VkWriteDescriptorSet writes[GPU_COMPUTE_BUFFERS + 1];
    for (unsigned i = 0; i < count; ++i) {
        buffers[i] = (VkDescriptorBufferInfo){slices[i].buffer, slices[i].offset, slices[i].size};
        writes[i] = (VkWriteDescriptorSet){.sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstBinding = i,
            .descriptorCount = 1, .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .pBufferInfo = &buffers[i]};
    }
    if (image) {
        texture = (VkDescriptorImageInfo){gpu.nearest, image->view, VK_IMAGE_LAYOUT_READ_ONLY_OPTIMAL};
        writes[count++] = (VkWriteDescriptorSet){.sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
            .dstBinding = GPU_COMPUTE_BUFFERS, .descriptorCount = 1,
            .descriptorType = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, .pImageInfo = &texture};
    }
    vkCmdBindPipeline(gpu.commands, VK_PIPELINE_BIND_POINT_COMPUTE, pipeline);
    vkCmdPushDescriptorSetKHR(gpu.commands, VK_PIPELINE_BIND_POINT_COMPUTE, gpu.compute_layout, 0, count, writes);
    if (bytes)
        vkCmdPushConstants(gpu.commands, gpu.compute_layout, VK_SHADER_STAGE_COMPUTE_BIT, 0, bytes, constants);
}

static void gpu_dispatch(VkPipeline pipeline, const gpu_slice *slices, unsigned count, const gpu_image *image,
                         const void *constants, uint32_t bytes, uint32_t x, uint32_t y)
{
    gpu_bind_compute(pipeline, slices, count, image, constants, bytes);
    vkCmdDispatch(gpu.commands, x, y, 1);
}

// `groups` starts with the number of workgroups on each axis.
static void gpu_dispatch_indirect(VkPipeline pipeline, const gpu_slice *slices, unsigned count,
                                  const void *constants, uint32_t bytes, gpu_slice groups)
{
    gpu_bind_compute(pipeline, slices, count, NULL, constants, bytes);
    vkCmdDispatchIndirect(gpu.commands, groups.buffer, groups.offset);
}

/* Device. */

static VkSemaphore gpu_semaphore(bool timeline)
{
    VkSemaphore semaphore;
    const VkSemaphoreTypeCreateInfo type = {
        .sType = VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO, .semaphoreType = VK_SEMAPHORE_TYPE_TIMELINE
    };
    gpu_check(vkCreateSemaphore(gpu.device, &(VkSemaphoreCreateInfo){
        .sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO, .pNext = timeline ? &type : NULL}, NULL, &semaphore),
        "cannot create a GPU semaphore");
    return semaphore;
}

static VkSampler gpu_sampler(VkFilter filter, bool compare, float levels, VkSamplerAddressMode edge)
{
    VkSampler sampler;
    gpu_check(vkCreateSampler(gpu.device, &(VkSamplerCreateInfo){
        .sType = VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO, .minFilter = filter, .magFilter = filter,
        .addressModeU = edge, .addressModeV = edge, .addressModeW = edge,
        .mipmapMode = VK_SAMPLER_MIPMAP_MODE_LINEAR, .maxLod = levels, .compareEnable = compare, .compareOp = VK_COMPARE_OP_LESS_OR_EQUAL}, NULL, &sampler),
        "cannot create a GPU sampler");
    return sampler;
}

static VkPipelineLayout gpu_layout(VkDescriptorSetLayout *set, const VkDescriptorSetLayoutBinding *bindings,
                                   uint32_t count, VkShaderStageFlags constants, VkDescriptorSetLayout more)
{
    VkPipelineLayout layout;
    gpu_check(vkCreateDescriptorSetLayout(gpu.device, &(VkDescriptorSetLayoutCreateInfo){
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
        .flags = VK_DESCRIPTOR_SET_LAYOUT_CREATE_PUSH_DESCRIPTOR_BIT_KHR,
        .bindingCount = count, .pBindings = bindings}, NULL, set), "cannot create a descriptor layout");
    gpu_check(vkCreatePipelineLayout(gpu.device, &(VkPipelineLayoutCreateInfo){
        .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, .setLayoutCount = more ? 2 : 1, .pSetLayouts = (VkDescriptorSetLayout[]){*set, more},
        .pushConstantRangeCount = 1, .pPushConstantRanges = &(VkPushConstantRange){constants, 0, GPU_PUSH_BYTES}},
        NULL, &layout), "cannot create a pipeline layout");
    return layout;
}

static void gpu_open_textures(void)
{
    const uint32_t count = eng_scene.texture_count;
    gpu_check(vkCreateDescriptorSetLayout(gpu.device, &(VkDescriptorSetLayoutCreateInfo){
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, .bindingCount = 1,
        .pBindings = &(VkDescriptorSetLayoutBinding){0, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, count,
            VK_SHADER_STAGE_FRAGMENT_BIT, NULL}}, NULL, &gpu.texture_set), "cannot create a descriptor layout");
    gpu_check(vkCreateDescriptorPool(gpu.device, &(VkDescriptorPoolCreateInfo){
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, .maxSets = 1, .poolSizeCount = 1,
        .pPoolSizes = &(VkDescriptorPoolSize){VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, count}}, NULL, &gpu.texture_pool),
        "cannot create a descriptor pool");
    gpu_check(vkAllocateDescriptorSets(gpu.device, &(VkDescriptorSetAllocateInfo){
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, .descriptorPool = gpu.texture_pool,
        .descriptorSetCount = 1, .pSetLayouts = &gpu.texture_set}, &gpu.textures), "cannot allocate descriptors");
}

static void gpu_write_texture(uint32_t index, const gpu_image *image)
{
    vkUpdateDescriptorSets(gpu.device, 1, &(VkWriteDescriptorSet){
        .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = gpu.textures, .dstArrayElement = index,
        .descriptorCount = 1, .descriptorType = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
        .pImageInfo = &(VkDescriptorImageInfo){gpu.repeated, image->view, VK_IMAGE_LAYOUT_READ_ONLY_OPTIMAL}}, 0, NULL);
}

static bool gpu_has_rates(VkPhysicalDevice device)
{
    uint32_t count = 0;
    vkEnumerateDeviceExtensionProperties(device, NULL, &count, NULL);
    VkExtensionProperties *extensions = calloc(count + 1, sizeof(*extensions));
    if (!extensions)
        eng_error("cannot allocate engine storage");
    vkEnumerateDeviceExtensionProperties(device, NULL, &count, extensions);
    bool found = false;
    for (uint32_t i = 0; i < count; ++i)
        found |= !strcmp(extensions[i].extensionName, VK_KHR_FRAGMENT_SHADING_RATE_EXTENSION_NAME);
    free(extensions);
    VkPhysicalDeviceFragmentShadingRateFeaturesKHR rates = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FRAGMENT_SHADING_RATE_FEATURES_KHR};
    if (found)
        vkGetPhysicalDeviceFeatures2(device, &(VkPhysicalDeviceFeatures2){
            .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = &rates});
    return rates.pipelineFragmentShadingRate;
}

// Score one adapter. Zero means it cannot run the renderer.
static unsigned gpu_rate(VkPhysicalDevice device, uint32_t *family)
{
    VkPhysicalDeviceProperties properties;
    vkGetPhysicalDeviceProperties(device, &properties);
    if (properties.apiVersion < VK_API_VERSION_1_3)
        return 0;
    VkPhysicalDeviceVulkan12Features features12 = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES};
    VkPhysicalDeviceVulkan11Features features11 = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_FEATURES, .pNext = &features12};
    VkPhysicalDeviceFeatures2 features = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = &features11};
    vkGetPhysicalDeviceFeatures2(device, &features);
    if (!features.features.depthClamp || !features.features.independentBlend || !features.features.multiDrawIndirect
        || !features.features.drawIndirectFirstInstance || !features11.shaderDrawParameters)
        return 0;
    // The surfaces of a program choose among its pictures.
    if (eng_scene.surface_count && (!features12.runtimeDescriptorArray || !features12.shaderSampledImageArrayNonUniformIndexing))
        return 0;
    uint32_t count = 0;
    vkEnumerateDeviceExtensionProperties(device, NULL, &count, NULL);
    VkExtensionProperties *extensions = calloc(count + 1, sizeof(*extensions));
    if (!extensions)
        eng_error("cannot allocate engine storage");
    vkEnumerateDeviceExtensionProperties(device, NULL, &count, extensions);
    unsigned found = 0;
    for (uint32_t i = 0; i < count; ++i)
        found += !strcmp(extensions[i].extensionName, VK_KHR_SWAPCHAIN_EXTENSION_NAME)
            || !strcmp(extensions[i].extensionName, VK_KHR_PUSH_DESCRIPTOR_EXTENSION_NAME);
    free(extensions);
    if (found != 2)
        return 0;
    VkQueueFamilyProperties families[16];
    count = 16;
    vkGetPhysicalDeviceQueueFamilyProperties(device, &count, families);
    const VkQueueFlags work = VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT;
    for (*family = 0; *family < count; ++*family)
        if ((families[*family].queueFlags & work) == work
            && SDL_Vulkan_GetPresentationSupport(gpu.instance, device, *family))
            switch (properties.deviceType) {
                case VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU: return 4;
                case VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU: return 3;
                case VK_PHYSICAL_DEVICE_TYPE_VIRTUAL_GPU: return 2;
                default: return 1;
            }
    return 0;
}

static void gpu_open(void)
{
    if (!SDL_Vulkan_LoadLibrary(NULL))
        eng_sdl_error("cannot load Vulkan");
    const PFN_vkGetInstanceProcAddr load = (PFN_vkGetInstanceProcAddr)SDL_Vulkan_GetVkGetInstanceProcAddr();
    const PFN_vkCreateInstance create = (PFN_vkCreateInstance)load(NULL, "vkCreateInstance");
    uint32_t count;
    const char *const *extensions = SDL_Vulkan_GetInstanceExtensions(&count);
    if (!extensions)
        eng_sdl_error("cannot initialize Vulkan");
    gpu_check(create(&(VkInstanceCreateInfo){
        .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        .pApplicationInfo = &(VkApplicationInfo){.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO,
            .pEngineName = "RECS", .apiVersion = VK_API_VERSION_1_3},
        .enabledExtensionCount = count, .ppEnabledExtensionNames = extensions}, NULL, &gpu.instance),
        "cannot initialize Vulkan");
#define GPU_LOAD_INSTANCE(name) name = (PFN_##name)load(gpu.instance, #name);
    GPU_INSTANCE_FUNCTIONS(GPU_LOAD_INSTANCE)
#undef GPU_LOAD_INSTANCE

    VkPhysicalDevice devices[16];
    count = 16;
    gpu_check(vkEnumeratePhysicalDevices(gpu.instance, &count, devices), "cannot list GPUs");
    unsigned best = 0;
    for (uint32_t i = 0; i < count; ++i) {
        uint32_t family;
        const unsigned score = gpu_rate(devices[i], &family);
        if (score > best) {
            best = score;
            gpu.physical = devices[i];
            gpu.family = family;
        }
    }
    if (!best)
        eng_error("no GPU supports Vulkan 1.3 with push descriptors, multiDrawIndirect, drawIndirectFirstInstance, "
                  "shaderDrawParameters and presentation");
    vkGetPhysicalDeviceMemoryProperties(gpu.physical, &gpu.memory);

    gpu.rates = gpu_has_rates(gpu.physical);
    VkPhysicalDeviceFragmentShadingRateFeaturesKHR rates = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FRAGMENT_SHADING_RATE_FEATURES_KHR, .pipelineFragmentShadingRate = true};
    VkPhysicalDeviceVulkan13Features features13 = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES, .pNext = gpu.rates ? &rates : NULL,
        .synchronization2 = true, .dynamicRendering = true
    };
    VkPhysicalDeviceVulkan11Features features11 = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_FEATURES, .pNext = &features13,
        .shaderDrawParameters = true
    };
    VkPhysicalDeviceVulkan12Features features12 = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES, .pNext = &features11,
        .timelineSemaphore = true,
        .runtimeDescriptorArray = eng_scene.surface_count != 0,
        .shaderSampledImageArrayNonUniformIndexing = eng_scene.surface_count != 0
    };
    gpu_check(vkCreateDevice(gpu.physical, &(VkDeviceCreateInfo){
        .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .pNext = &features12, .queueCreateInfoCount = 1,
        .pQueueCreateInfos = &(VkDeviceQueueCreateInfo){.sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
            .queueFamilyIndex = gpu.family, .queueCount = 1, .pQueuePriorities = (float[]){1}},
        .enabledExtensionCount = gpu.rates ? 3 : 2, .ppEnabledExtensionNames = (const char *[]){
            VK_KHR_SWAPCHAIN_EXTENSION_NAME, VK_KHR_PUSH_DESCRIPTOR_EXTENSION_NAME,
            VK_KHR_FRAGMENT_SHADING_RATE_EXTENSION_NAME},
        .pEnabledFeatures = &(VkPhysicalDeviceFeatures){.depthClamp = true, .independentBlend = true, .multiDrawIndirect = true,
            .drawIndirectFirstInstance = true,
            .textureCompressionBC = eng_scene.model_count != 0}}, NULL, &gpu.device),
        "cannot initialize the Vulkan device");
#define GPU_LOAD_DEVICE(name) name = (PFN_##name)vkGetDeviceProcAddr(gpu.device, #name);
    GPU_DEVICE_FUNCTIONS(GPU_LOAD_DEVICE)
#undef GPU_LOAD_DEVICE
    vkGetDeviceQueue(gpu.device, gpu.family, 0, &gpu.queue);

    gpu.frame = 1;
    gpu.timeline = gpu_semaphore(true);
    for (unsigned i = 0; i < GPU_FRAMES; ++i) {
        gpu_check(vkCreateCommandPool(gpu.device, &(VkCommandPoolCreateInfo){
            .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .flags = VK_COMMAND_POOL_CREATE_TRANSIENT_BIT,
            .queueFamilyIndex = gpu.family}, NULL, &gpu.frames[i].pool), "cannot create a GPU command pool");
        gpu_check(vkAllocateCommandBuffers(gpu.device, &(VkCommandBufferAllocateInfo){
            .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = gpu.frames[i].pool,
            .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1}, &gpu.frames[i].commands),
            "cannot allocate a GPU command buffer");
    }
    gpu.nearest = gpu_sampler(VK_FILTER_NEAREST, false, 0, VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE);
    gpu.linear = gpu_sampler(VK_FILTER_LINEAR, false, 0, VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE);
    gpu.mipmapped = gpu_sampler(VK_FILTER_LINEAR, false, VK_LOD_CLAMP_NONE, VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE);
    if (eng_scene.texture_count || (ENG_EFFECTS & 8))
        gpu.repeated = gpu_sampler(VK_FILTER_LINEAR, false, VK_LOD_CLAMP_NONE, VK_SAMPLER_ADDRESS_MODE_REPEAT);
    gpu.compare = gpu_sampler(VK_FILTER_LINEAR, true, 0, VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE);
    // Reversed depth clears to zero. Intel drivers clear to zero quickly only
    // when the image also has a stencil plane. Nothing else uses that plane.
    VkFormatProperties stencil;
    vkGetPhysicalDeviceFormatProperties(gpu.physical, VK_FORMAT_D32_SFLOAT_S8_UINT, &stencil);
    const VkFormatFeatureFlags depth = VK_FORMAT_FEATURE_DEPTH_STENCIL_ATTACHMENT_BIT | VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT;
    gpu.depth_format = (stencil.optimalTilingFeatures & depth) == depth ? VK_FORMAT_D32_SFLOAT_S8_UINT : VK_FORMAT_D32_SFLOAT;
    VkFormatProperties glow;
    vkGetPhysicalDeviceFormatProperties(gpu.physical, VK_FORMAT_B10G11R11_UFLOAT_PACK32, &glow);
    const VkFormatFeatureFlags needed = VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT
        | VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT;
    gpu.glow_format = (glow.optimalTilingFeatures & needed) == needed
        ? VK_FORMAT_B10G11R11_UFLOAT_PACK32 : VK_FORMAT_R16G16B16A16_SFLOAT;

    VkDescriptorSetLayoutBinding bindings[GPU_BINDINGS];
    for (unsigned i = 0; i < GPU_BINDINGS; ++i)
        bindings[i] = (VkDescriptorSetLayoutBinding){i, gpu_binding_type(i), 1,
            VK_SHADER_STAGE_VERTEX_BIT | VK_SHADER_STAGE_FRAGMENT_BIT, NULL};
    if (eng_scene.texture_count) gpu_open_textures();
    gpu.graphics_layout = gpu_layout(&gpu.graphics_set, bindings, GPU_BINDINGS, VK_SHADER_STAGE_VERTEX_BIT, gpu.texture_set);
    for (unsigned i = 0; i <= GPU_COMPUTE_BUFFERS; ++i)
        bindings[i] = (VkDescriptorSetLayoutBinding){i, i < GPU_COMPUTE_BUFFERS
            ? VK_DESCRIPTOR_TYPE_STORAGE_BUFFER : VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1,
            VK_SHADER_STAGE_COMPUTE_BIT, NULL};
    gpu.compute_layout = gpu_layout(&gpu.compute_set, bindings, GPU_COMPUTE_BUFFERS + 1, VK_SHADER_STAGE_COMPUTE_BIT, VK_NULL_HANDLE);
}

// Release swapchains and retire every other resource first.
static void gpu_close(void)
{
    if (!gpu.device)
        return;
    vkDeviceWaitIdle(gpu.device);
    gpu_collect(UINT64_MAX);
    for (size_t i = 0; i < gpu.chunk_count; ++i) {
        vkDestroyBuffer(gpu.device, gpu.chunks[i].buffer, NULL);
        vkFreeMemory(gpu.device, gpu.chunks[i].memory, NULL);
    }
    for (unsigned pool = 0; pool < GPU_POOLS; ++pool)
        for (unsigned order = 0; order < 32; ++order)
            free(gpu.pools[pool].free[order].items);
#ifdef ENG_STATS
    for (unsigned i = 0; i < GPU_FRAMES; ++i)
        vkDestroyQueryPool(gpu.device, gpu_stats.pools[i], NULL);
    memset(&gpu_stats, 0, sizeof(gpu_stats));
#endif
    for (unsigned i = 0; i < GPU_FRAMES; ++i)
        vkDestroyCommandPool(gpu.device, gpu.frames[i].pool, NULL);
    vkDestroySemaphore(gpu.device, gpu.timeline, NULL);
    vkDestroySampler(gpu.device, gpu.nearest, NULL);
    vkDestroySampler(gpu.device, gpu.linear, NULL);
    vkDestroySampler(gpu.device, gpu.mipmapped, NULL);
    vkDestroySampler(gpu.device, gpu.compare, NULL);
    vkDestroySampler(gpu.device, gpu.repeated, NULL);
    vkDestroyDescriptorPool(gpu.device, gpu.texture_pool, NULL);
    vkDestroyDescriptorSetLayout(gpu.device, gpu.texture_set, NULL);
    vkDestroyPipelineLayout(gpu.device, gpu.graphics_layout, NULL);
    vkDestroyPipelineLayout(gpu.device, gpu.compute_layout, NULL);
    vkDestroyDescriptorSetLayout(gpu.device, gpu.graphics_set, NULL);
    vkDestroyDescriptorSetLayout(gpu.device, gpu.compute_set, NULL);
    vkDestroyDevice(gpu.device, NULL);
    vkDestroyInstance(gpu.instance, NULL);
    SDL_Vulkan_UnloadLibrary();
    free(gpu.chunks);
    free(gpu.garbage);
    free(gpu.presents);
    memset(&gpu, 0, sizeof(gpu));
}

/* Windows. */

static void gpu_drop_images(gpu_swapchain *chain)
{
    for (uint32_t i = 0; i < chain->count; ++i) {
        vkDestroyImageView(gpu.device, chain->images[i].view, NULL);
        vkDestroySemaphore(gpu.device, chain->presentable[i], NULL);
    }
    free(chain->images);
    free(chain->presentable);
    chain->images = NULL;
    chain->presentable = NULL;
    chain->count = 0;
}

static void gpu_close_swapchain(gpu_swapchain *chain)
{
    if (!chain->surface)
        return;
    vkDeviceWaitIdle(gpu.device);
    gpu_drop_images(chain);
    for (unsigned i = 0; i < GPU_FRAMES; ++i)
        vkDestroySemaphore(gpu.device, chain->acquired[i], NULL);
    vkDestroySwapchainKHR(gpu.device, chain->handle, NULL);
    vkDestroySurfaceKHR(gpu.instance, chain->surface, NULL);
    *chain = (gpu_swapchain){0};
}

// All windows share one format, chosen with the first of them.
static void gpu_open_swapchain(gpu_swapchain *chain, SDL_Window *window, bool prefer_linear)
{
    if (!SDL_Vulkan_CreateSurface(window, gpu.instance, NULL, &chain->surface))
        eng_sdl_error("cannot create Window surface");
    VkBool32 supported = false;
    vkGetPhysicalDeviceSurfaceSupportKHR(gpu.physical, gpu.family, chain->surface, &supported);
    if (!supported)
        eng_error("the GPU cannot present to this Window");
    for (unsigned i = 0; i < GPU_FRAMES; ++i)
        chain->acquired[i] = gpu_semaphore(false);
    if (gpu.surface_format)
        return;
    VkSurfaceFormatKHR formats[64];
    uint32_t count = 64;
    gpu_check(vkGetPhysicalDeviceSurfaceFormatsKHR(gpu.physical, chain->surface, &count, formats),
              "cannot read Window formats");
    static const VkFormat linear[] = {VK_FORMAT_B8G8R8A8_SRGB, VK_FORMAT_R8G8B8A8_SRGB,
                                      VK_FORMAT_B8G8R8A8_UNORM, VK_FORMAT_R8G8B8A8_UNORM};
    for (unsigned i = prefer_linear ? 0 : 2; i < 4 && !gpu.surface_format; ++i)
        for (uint32_t j = 0; j < count; ++j)
            if (formats[j].format == linear[i] && formats[j].colorSpace == VK_COLOR_SPACE_SRGB_NONLINEAR_KHR)
                gpu.surface_format = linear[i];
    if (!gpu.surface_format)
        eng_error("no supported Window color format");
}

// Shaders apply the sRGB curve when the surface does not.
static bool gpu_surface_encodes(void)
{
    return gpu.surface_format == VK_FORMAT_B8G8R8A8_UNORM || gpu.surface_format == VK_FORMAT_R8G8B8A8_UNORM;
}

static bool gpu_build_swapchain(gpu_swapchain *chain, uint32_t width, uint32_t height)
{
    VkSurfaceCapabilitiesKHR caps;
    if (!gpu_alive(vkGetPhysicalDeviceSurfaceCapabilitiesKHR(gpu.physical, chain->surface, &caps),
                   "cannot read Window surface"))
        return false;
    VkExtent2D extent = caps.currentExtent;
    if (extent.width == UINT32_MAX) {
        extent.width = SDL_clamp(width, caps.minImageExtent.width, caps.maxImageExtent.width);
        extent.height = SDL_clamp(height, caps.minImageExtent.height, caps.maxImageExtent.height);
    }
    if (!extent.width || !extent.height)
        return false;
    VkPresentModeKHR modes[16], mode = VK_PRESENT_MODE_FIFO_KHR;
    uint32_t count = 16;
    vkGetPhysicalDeviceSurfacePresentModesKHR(gpu.physical, chain->surface, &count, modes);
    for (uint32_t i = 0; i < count; ++i)
        if (modes[i] == VK_PRESENT_MODE_MAILBOX_KHR)
            mode = modes[i];
    uint32_t images = SDL_max(3, caps.minImageCount + 1);
    if (caps.maxImageCount && images > caps.maxImageCount)
        images = caps.maxImageCount;

    vkDeviceWaitIdle(gpu.device);
    const VkSwapchainKHR old = chain->handle;
    const VkResult result = vkCreateSwapchainKHR(gpu.device, &(VkSwapchainCreateInfoKHR){
        .sType = VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR, .surface = chain->surface, .minImageCount = images,
        .imageFormat = gpu.surface_format, .imageColorSpace = VK_COLOR_SPACE_SRGB_NONLINEAR_KHR,
        .imageExtent = extent, .imageArrayLayers = 1, .imageUsage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT
            | (gpu.readable ? VK_IMAGE_USAGE_TRANSFER_SRC_BIT : 0),
        .preTransform = caps.currentTransform,
        .compositeAlpha = caps.supportedCompositeAlpha & VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR
            ? VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR : VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR,
        .presentMode = mode, .clipped = true, .oldSwapchain = old}, NULL, &chain->handle);
    gpu_drop_images(chain);
    vkDestroySwapchainKHR(gpu.device, old, NULL);
    if (result != VK_SUCCESS)
        chain->handle = VK_NULL_HANDLE;
    if (!gpu_alive(result, "cannot create Window swapchain"))
        return false;

    gpu_check(vkGetSwapchainImagesKHR(gpu.device, chain->handle, &count, NULL), "cannot read Window images");
    VkImage *handles = malloc(count * sizeof(*handles));
    chain->images = calloc(count, sizeof(*chain->images));
    chain->presentable = calloc(count, sizeof(*chain->presentable));
    if (!handles || !chain->images || !chain->presentable)
        eng_error("cannot allocate engine storage");
    gpu_check(vkGetSwapchainImagesKHR(gpu.device, chain->handle, &count, handles), "cannot read Window images");
    for (uint32_t i = 0; i < count; ++i) {
        chain->images[i] = (gpu_image){.handle = handles[i], .view = gpu_view(handles[i], gpu.surface_format),
            .format = gpu.surface_format, .width = extent.width, .height = extent.height, .use = GPU_PRESENT};
        chain->presentable[i] = gpu_semaphore(false);
    }
    free(handles);
    chain->count = count;
    chain->width = width;
    chain->height = height;
    chain->stale = false;
    return true;
}

// The next image of a window, or null when none is ready. The image is
// presented with the current frame.
static gpu_image *gpu_acquire(gpu_swapchain *chain, uint32_t width, uint32_t height, bool wait)
{
    for (unsigned attempt = 0; attempt < 2; ++attempt) {
        if ((!chain->handle || chain->stale || chain->width != width || chain->height != height)
            && !gpu_build_swapchain(chain, width, height))
            return NULL;
        const VkResult result = vkAcquireNextImageKHR(gpu.device, chain->handle, wait ? UINT64_MAX : 0,
            chain->acquired[gpu.frame % GPU_FRAMES], VK_NULL_HANDLE, &chain->index);
        if (result == VK_NOT_READY || result == VK_TIMEOUT)
            return NULL;
        chain->stale = result == VK_SUBOPTIMAL_KHR || result == VK_ERROR_OUT_OF_DATE_KHR;
        if (result == VK_ERROR_OUT_OF_DATE_KHR)
            continue;
        if (!gpu_alive(result, "cannot acquire Window image"))
            return NULL;
        gpu.presents = eng_reserve(gpu.presents, &gpu.present_capacity, gpu.present_count + 1, sizeof(*gpu.presents));
        gpu.presents[gpu.present_count++] = chain;
        return &chain->images[chain->index];
    }
    return NULL;
}

/* Frames. */

// Wait until this frame owns its command pool and mirrored tables.
static bool gpu_begin_frame(void)
{
    const uint64_t owned = gpu.frame > GPU_FRAMES ? gpu.frame - GPU_FRAMES : 0;
    if (!gpu_alive(vkWaitSemaphores(gpu.device, &(VkSemaphoreWaitInfo){
            .sType = VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO, .semaphoreCount = 1, .pSemaphores = &gpu.timeline,
            .pValues = &owned}, UINT64_MAX), "cannot wait for the GPU"))
        return false;
    uint64_t finished = 0;
    if (!gpu_alive(vkGetSemaphoreCounterValue(gpu.device, gpu.timeline, &finished), "cannot read GPU progress"))
        return false;
    GPU_MARK(wait);
    gpu_collect(finished);
    const unsigned slot = gpu.frame % GPU_FRAMES;
    gpu.commands = gpu.frames[slot].commands;
    gpu_check(vkResetCommandPool(gpu.device, gpu.frames[slot].pool, 0), "cannot reset GPU commands");
    gpu_check(vkBeginCommandBuffer(gpu.commands, &(VkCommandBufferBeginInfo){
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT}),
        "cannot record GPU commands");
    gpu_retire(&gpu.uniforms);
    gpu.dirty_bindings = 0;
#ifdef ENG_STATS
    gpu_begin_marks();
#endif
    return true;
}

// Submit and present every acquired window. Without one, the recording is
// empty and the same frame starts again.
static bool gpu_end_frame(void)
{
    const size_t count = gpu.present_count;
    if (!count) {
        gpu_check(vkEndCommandBuffer(gpu.commands), "cannot record GPU commands");
        return true;
    }
    VkSemaphoreSubmitInfo waits[count], signals[count + 1];
    VkSemaphore ready[count];
    VkSwapchainKHR chains[count];
    uint32_t indices[count];
    VkResult results[count];
    for (size_t i = 0; i < count; ++i) {
        gpu_swapchain *chain = gpu.presents[i];
        gpu_transition(&chain->images[chain->index], GPU_PRESENT, false);
        waits[i] = signals[i] = (VkSemaphoreSubmitInfo){.sType = VK_STRUCTURE_TYPE_SEMAPHORE_SUBMIT_INFO,
            .semaphore = chain->acquired[gpu.frame % GPU_FRAMES],
            .stageMask = VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT};
        signals[i].semaphore = ready[i] = chain->presentable[chain->index];
        chains[i] = chain->handle;
        indices[i] = chain->index;
        results[i] = VK_SUCCESS;
    }
    signals[count] = (VkSemaphoreSubmitInfo){.sType = VK_STRUCTURE_TYPE_SEMAPHORE_SUBMIT_INFO,
        .semaphore = gpu.timeline, .value = gpu.frame, .stageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT};
    gpu_flush_barriers();
    gpu.present_count = 0;
    gpu_check(vkEndCommandBuffer(gpu.commands), "cannot record GPU commands");
    if (!gpu_alive(vkQueueSubmit2(gpu.queue, 1, &(VkSubmitInfo2){
            .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO_2, .waitSemaphoreInfoCount = (uint32_t)count,
            .pWaitSemaphoreInfos = waits, .commandBufferInfoCount = 1,
            .pCommandBufferInfos = &(VkCommandBufferSubmitInfo){
                .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_SUBMIT_INFO, .commandBuffer = gpu.commands},
            .signalSemaphoreInfoCount = (uint32_t)count + 1, .pSignalSemaphoreInfos = signals}, VK_NULL_HANDLE),
            "cannot submit Window render passes"))
        return false;
    ++gpu.frame;
    vkQueuePresentKHR(gpu.queue, &(VkPresentInfoKHR){
        .sType = VK_STRUCTURE_TYPE_PRESENT_INFO_KHR, .waitSemaphoreCount = (uint32_t)count, .pWaitSemaphores = ready,
        .swapchainCount = (uint32_t)count, .pSwapchains = chains, .pImageIndices = indices, .pResults = results});
    for (size_t i = 0; i < count; ++i) {
        if (results[i] == VK_SUBOPTIMAL_KHR || results[i] == VK_ERROR_OUT_OF_DATE_KHR)
            gpu.presents[i]->stale = true;
        else if (!gpu_alive(results[i], "cannot present Window image"))
            return false;
    }
    return true;
}
