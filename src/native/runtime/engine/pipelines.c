// Shader modules and pipelines, compiled in parallel before the first frame.

typedef struct { const uint32_t *words; size_t bytes; } eng_shader_code;
#define ENG_CODE(module) (eng_shader_code){module, sizeof(module)}
#define ENG_JOIN_INNER(a, b) a##b
#define ENG_JOIN(a, b) ENG_JOIN_INNER(a, b)
#if ENG_BLOOM_LAYOUT
#define ENG_VERTEX(mask) ENG_JOIN(eng_vert_, ENG_JOIN(mask, _1))
#else
#define ENG_VERTEX(mask) ENG_JOIN(eng_vert_, ENG_JOIN(mask, _0))
#endif
#if ENG_BLOOM_LAYOUT
#define ENG_BOX_VERTEX(mask) ENG_JOIN(eng_box_vert_, ENG_JOIN(mask, _1))
#else
#define ENG_BOX_VERTEX(mask) ENG_JOIN(eng_box_vert_, ENG_JOIN(mask, _0))
#endif
// With local lights, one vertex shader serves both kinds of shadowing.
#define ENG_FORWARD_CASE(mask, vertex) \
    case mask: vertex_code = box ? ENG_CODE(ENG_BOX_VERTEX(vertex)) : ENG_CODE(ENG_VERTEX(vertex)); \
               fragment_code = box ? ENG_CODE(ENG_JOIN(eng_box_frag_, mask)) : ENG_CODE(ENG_JOIN(eng_frag_, mask)); break

enum { ENG_DEPTH_PASS = 8, ENG_DOWNSAMPLE, ENG_BLUR, ENG_COMPOSITE, ENG_BEAM, ENG_RIBBON, ENG_PARTICLES, ENG_FOG_PASS, ENG_WATER = 16, ENG_CACHE = 20, ENG_OCCLUDERS, ENG_SWARM, ENG_RELIGHT = 24 };
enum { ENG_QUADS = 28, ENG_PANEL, ENG_PANEL_GLOW, ENG_AVATARS = 32, ENG_AVATAR_CUT = 40, ENG_AVATAR_DEPTH = 48, ENG_AVATAR_INK, ENG_AVATAR_INK_GLOW,
       ENG_CONTACT_DEPTH, ENG_CONTACT_LIGHT, ENG_CONTACT_SMOOTH, ENG_CONTACT_APPLY,
       // The forward, depth and cache pipelines again, for boxes.
       ENG_BOXES,
       // The forward pipelines again, for surfaces that let light through.
       ENG_SHEER = ENG_BOXES + ENG_OCCLUDERS + 1, ENG_PIPELINES = ENG_SHEER + ENG_DEPTH_PASS };
// Boxes per instance and indices per box. See shaders/scene.vert.
enum { ENG_BOX_RUN = 64, ENG_BOX_INDICES = 18 };
#define ENG_SCENE_FORMAT VK_FORMAT_R8G8B8A8_SRGB

// Indexed by pipeline and by target. Surface passes and UI also draw to
// intermediate images. Everything the program can use exists before the
// first frame, so nothing compiles during play.
static VkPipeline eng_pipelines[ENG_PIPELINES][2];
static VkPipeline eng_reduce_pipeline, eng_cluster_pipeline, eng_cull_pipeline, eng_placement_pipeline, eng_pose_pipeline, eng_glide_pipeline, eng_deform_pipeline;

// A cached pixel holds its row and normal, then the color of its part.
static VkFormat eng_surface_format(void)
{
    return eng_scene.painted ? VK_FORMAT_R32G32B32A32_UINT : VK_FORMAT_R32G32_UINT;
}

static VkShaderModule eng_shader(eng_shader_code code)
{
    VkShaderModule module;
    gpu_check(vkCreateShaderModule(gpu.device, &(VkShaderModuleCreateInfo){
        .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = code.bytes, .pCode = code.words},
        NULL, &module), "cannot create engine shader");
    return module;
}

static bool eng_reachable(unsigned pipeline, bool offscreen)
{
    const bool sheer = pipeline >= ENG_SHEER;
    if (sheer) {
        if (!eng_scene.surfaces_sheer || !eng_scene.dynamic) return false;
        pipeline -= ENG_SHEER;
    }
    const bool box = pipeline >= ENG_BOXES;
    if (box) {
        pipeline -= ENG_BOXES;
        if (pipeline > ENG_DEPTH_PASS && pipeline != ENG_CACHE && pipeline != ENG_OCCLUDERS) return false;
    }
    const unsigned effects = ENG_EFFECTS, lighting = pipeline & 3;
#if ENG_UI
    if (pipeline == ENG_QUADS) return true;
#endif
    if (pipeline == ENG_PANEL || pipeline == ENG_PANEL_GLOW)
        return !offscreen && (effects & 64) && (pipeline == ENG_PANEL || (effects & 4));
    if (pipeline >= ENG_CONTACT_DEPTH && pipeline <= ENG_CONTACT_APPLY)
        return (effects & ENG_CONTACTS) && (!offscreen || (pipeline == ENG_CONTACT_APPLY && (effects & 4)));
    if (pipeline >= ENG_AVATAR_INK)
        return eng_scene.model_count && !offscreen && (pipeline == ENG_AVATAR_INK || (effects & 4));
    if (pipeline >= ENG_AVATARS)
        return eng_scene.model_count && !offscreen
            && (pipeline == ENG_AVATAR_DEPTH ? effects & 2 : !(pipeline & 7 & ~effects));
    // Without the bloom bit, the other target is the scene of a glowing view.
    if (pipeline < ENG_DEPTH_PASS)
        return !(pipeline & ~effects) && (!offscreen || ((effects & 4) && !(pipeline & ENG_BLOOM)));
    if (offscreen && !(effects & 4)) return false;
    switch (pipeline) {
        case ENG_DEPTH_PASS: return !offscreen && (effects & 2);
        case ENG_DOWNSAMPLE: case ENG_BLUR: case ENG_COMPOSITE: return !offscreen && (effects & 4);
        case ENG_BEAM: return effects & 1;
        case ENG_RIBBON: return effects & 16;
        case ENG_PARTICLES: case ENG_SWARM: return effects & 32;
        case ENG_SWARM + 1: return (effects & 33) == 33;
        case ENG_FOG_PASS: return effects & ENG_FOGGED;
        case ENG_CACHE: return ENG_PERSISTENT && !offscreen && !eng_scene.surface_count;
        case ENG_OCCLUDERS: return box && ENG_PERSISTENT && !offscreen;
        default: break;
    }
    if (lighting & ~effects) return false;
    if (pipeline >= ENG_WATER && pipeline < ENG_CACHE) return effects & 8;
    return pipeline >= ENG_RELIGHT && pipeline < ENG_RELIGHT + 4 && ENG_PERSISTENT && !offscreen && !eng_scene.surface_count;
}

// Plain colors and shadows change slowly. On a dense display, one color covers
// two by two pixels inside a triangle. Edges and depth keep every pixel. The
// materials of the program carry finer detail and keep every pixel too.
static bool eng_dense;
static bool eng_takes_rate(unsigned pipeline)
{
    if (pipeline >= ENG_BOXES) pipeline -= ENG_BOXES;
    if ((pipeline >= ENG_WATER && pipeline < ENG_CACHE) || pipeline == ENG_CONTACT_APPLY) return gpu.rates;
    return gpu.rates && pipeline < ENG_DEPTH_PASS && !eng_scene.surface_count;
}

static VkPipeline eng_create_pipeline(unsigned pipeline_index, bool offscreen)
{
    const bool sheer = pipeline_index >= ENG_SHEER, box = !sheer && pipeline_index >= ENG_BOXES;
    const unsigned features = sheer ? pipeline_index - ENG_SHEER : box ? pipeline_index - ENG_BOXES : pipeline_index;
    eng_shader_code vertex_code, fragment_code = {0};
    switch (features) {
#if ENG_UI
        case ENG_QUADS: vertex_code = ENG_CODE(ui_vert); fragment_code = ENG_CODE(ui_frag); break;
#endif
        case ENG_PANEL: case ENG_PANEL_GLOW:
            vertex_code = ENG_CODE(eng_panel_vert);
            fragment_code = features == ENG_PANEL ? ENG_CODE(eng_panel_frag) : ENG_CODE(eng_panel_glow);
            break;
        ENG_FORWARD_CASE(0, 0);
        case ENG_CACHE:
            vertex_code = box ? ENG_CODE(eng_box_cache_vert) : ENG_CODE(eng_cache_vert);
            fragment_code = box ? ENG_CODE(eng_box_cache_frag) : ENG_CODE(eng_cache_frag);
            break;
#define RELIGHT_CASE(mask) case ENG_RELIGHT + mask: vertex_code = ENG_CODE(eng_post_vert); \
    fragment_code = ENG_CODE(eng_relight_##mask); break
        RELIGHT_CASE(0);
        RELIGHT_CASE(2);
        RELIGHT_CASE(1);
        RELIGHT_CASE(3);
#undef RELIGHT_CASE
#define AVATAR_CASE(mask) case ENG_AVATARS + mask: case ENG_AVATAR_CUT + mask: \
    vertex_code = ENG_CODE(eng_avatar_vert); fragment_code = ENG_CODE(eng_avatar_frag_##mask); break
        AVATAR_CASE(0);
        AVATAR_CASE(1);
        AVATAR_CASE(2);
        AVATAR_CASE(3);
#if ENG_BLOOM_LAYOUT
        AVATAR_CASE(4);
        AVATAR_CASE(5);
        AVATAR_CASE(6);
        AVATAR_CASE(7);
#endif
#undef AVATAR_CASE
        case ENG_AVATAR_INK: vertex_code = ENG_CODE(eng_ink_vert); fragment_code = ENG_CODE(eng_ink_frag_0); break;
        case ENG_AVATAR_INK_GLOW: vertex_code = ENG_CODE(eng_ink_vert); fragment_code = ENG_CODE(eng_ink_frag_1); break;
        case ENG_AVATAR_DEPTH:
            vertex_code = ENG_CODE(eng_avatar_depth);
            fragment_code = ENG_CODE(eng_shadow_frag);
            break;
        case ENG_PARTICLES:
            vertex_code = ENG_CODE(eng_particle_vert);
            fragment_code = ENG_CODE(eng_particle_frag);
            break;
        case ENG_SWARM: case ENG_SWARM + 1:
            vertex_code = features == ENG_SWARM ? ENG_CODE(eng_swarm_vert_0) : ENG_CODE(eng_swarm_vert_1);
            fragment_code = ENG_CODE(eng_particle_frag);
            break;
#define CONTACT_CASE(stage, name) case stage: vertex_code = ENG_CODE(eng_post_vert); fragment_code = ENG_CODE(name); break
        CONTACT_CASE(ENG_CONTACT_DEPTH, eng_contact_depth_frag);
        CONTACT_CASE(ENG_CONTACT_LIGHT, eng_contact_light_frag);
        CONTACT_CASE(ENG_CONTACT_SMOOTH, eng_contact_smooth_frag);
        CONTACT_CASE(ENG_CONTACT_APPLY, eng_contact_apply_frag);
#undef CONTACT_CASE
        case ENG_FOG_PASS:
            vertex_code = ENG_CODE(eng_fog_vert);
            fragment_code = ENG_CODE(eng_fog_frag);
            break;
        case ENG_RIBBON:
            vertex_code = ENG_CODE(eng_trail_vert);
            fragment_code = ENG_CODE(eng_trail_frag);
            break;
#define WATER_CASE(mask) case ENG_WATER + mask: vertex_code = ENG_CODE(eng_water_vert); \
    fragment_code = ENG_CODE(eng_water_frag_##mask); break
        WATER_CASE(0);
        WATER_CASE(1);
        WATER_CASE(2);
        WATER_CASE(3);
#undef WATER_CASE
        ENG_FORWARD_CASE(1, 1);
        case ENG_BEAM:
            vertex_code = ENG_CODE(eng_beam_vert);
            fragment_code = ENG_CODE(eng_beam_frag);
            break;
        ENG_FORWARD_CASE(2, 2);
        case ENG_DEPTH_PASS: case ENG_OCCLUDERS:
            vertex_code = box ? ENG_CODE(eng_box_shadow_vert) : ENG_CODE(eng_shadow_vert);
            fragment_code = ENG_CODE(eng_shadow_frag);
            break;
        ENG_FORWARD_CASE(3, 1);
#if ENG_BLOOM_LAYOUT
        ENG_FORWARD_CASE(4, 4);
        ENG_FORWARD_CASE(5, 5);
        ENG_FORWARD_CASE(6, 6);
        ENG_FORWARD_CASE(7, 5);
        case ENG_DOWNSAMPLE:
            vertex_code = ENG_CODE(eng_post_vert);
            fragment_code = ENG_CODE(eng_down_frag);
            break;
        case ENG_BLUR:
            vertex_code = ENG_CODE(eng_post_vert);
            fragment_code = ENG_CODE(eng_blur_frag);
            break;
        case ENG_COMPOSITE:
            vertex_code = ENG_CODE(eng_post_vert);
            fragment_code = ENG_CODE(eng_compose_frag);
            break;
#endif
        default: eng_error("unavailable engine pipeline");
    }
    // The compiler wrote these shaders for the surfaces of the program.
    if (eng_scene.surface_count && features < ENG_DEPTH_PASS) {
        const uint32_t *range = eng_scene.shaders + 4 * (2 * features + box);
        vertex_code = (eng_shader_code){eng_scene.shader_words + range[0], range[1] * sizeof(uint32_t)};
        fragment_code = (eng_shader_code){eng_scene.shader_words + range[2], range[3] * sizeof(uint32_t)};
    }
#if ENG_UI
    const bool quads = features == ENG_QUADS;
#else
    const bool quads = false;
#endif
    const bool contact = features >= ENG_CONTACT_DEPTH && features <= ENG_CONTACT_APPLY;
    const bool avatar = features >= ENG_AVATARS && !contact, shadow = features == ENG_DEPTH_PASS || features == ENG_AVATAR_DEPTH;
    const VkBool32 cut = features >= ENG_AVATAR_CUT && features < ENG_AVATAR_DEPTH;
    // The first constant of the fragment shader.
    const uint32_t variant = avatar ? cut : sheer ? 2 : eng_scene.surfaces_sheer;
    const bool depth_only = shadow || features == ENG_OCCLUDERS;
    const bool cache = features == ENG_CACHE, relight = features >= ENG_RELIGHT && features < ENG_QUADS;
    const bool post = features > ENG_DEPTH_PASS && !cache && !depth_only && !avatar;
    const bool water = features >= ENG_WATER && features < ENG_CACHE;
    const bool ribbon = features == ENG_RIBBON || features == ENG_PARTICLES || features == ENG_SWARM || features == ENG_SWARM + 1;
    const bool fog = features == ENG_FOG_PASS;
    const bool glow = (fog && offscreen) || features == ENG_PANEL_GLOW || features == ENG_AVATAR_INK_GLOW || relight || ((features < ENG_DEPTH_PASS || (avatar && !shadow)) && (features & ENG_BLOOM));
    const bool surface = water || ribbon;
    const bool depth = !post || relight || surface || (features >= ENG_PANEL && !contact);
    const VkShaderModule vertex = eng_shader(vertex_code), fragment = eng_shader(fragment_code);
    const VkPipelineShaderStageCreateInfo stages[] = {
        {.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
         .stage = VK_SHADER_STAGE_VERTEX_BIT, .module = vertex, .pName = "main"},
        {.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
         .stage = VK_SHADER_STAGE_FRAGMENT_BIT, .module = fragment, .pName = "main",
         .pSpecializationInfo = (avatar && features < ENG_AVATAR_DEPTH) || (eng_scene.surface_count && features < ENG_DEPTH_PASS) ? &(VkSpecializationInfo){
            1, &(VkSpecializationMapEntry){0, 0, sizeof(variant)}, sizeof(variant), &variant} : NULL}
    };
    const VkVertexInputBindingDescription buffer = {0, avatar ? 28 : 16, VK_VERTEX_INPUT_RATE_VERTEX};
    // A depth pass reads only what precedes the normal.
    const VkVertexInputAttributeDescription skinned[] = {
        {0, 0, VK_FORMAT_R16G16B16A16_UNORM, 0}, {3, 0, VK_FORMAT_R8G8B8A8_UINT, 16},
        {4, 0, VK_FORMAT_R8G8B8A8_UNORM, 20}, {5, 0, VK_FORMAT_R32_UINT, 24},
        {1, 0, VK_FORMAT_R16G16_SNORM, 8}, {2, 0, VK_FORMAT_R16G16_UNORM, 12}
    }, attributes[] = {
        {0, 0, VK_FORMAT_R32G32_UINT, 0}, {1, 0, VK_FORMAT_R16G16_SNORM, 8}, {2, 0, VK_FORMAT_R8G8B8A8_UNORM, 12}
    };
    VkFormat formats[2] = {gpu.surface_format, gpu.glow_format};
    if (cache)
        formats[0] = eng_surface_format();
    else if (features == ENG_DOWNSAMPLE || features == ENG_BLUR)
        formats[0] = gpu.glow_format;
    else if (features == ENG_CONTACT_DEPTH)
        formats[0] = VK_FORMAT_R16_SFLOAT;
    else if (features == ENG_CONTACT_LIGHT || features == ENG_CONTACT_SMOOTH)
        formats[0] = VK_FORMAT_R16G16_SFLOAT;
    else if (quads && offscreen)
        formats[0] = VK_FORMAT_R8G8B8A8_UNORM;
    else if (glow || offscreen)
        formats[0] = ENG_SCENE_FORMAT;
    const VkColorComponentFlags all = VK_COLOR_COMPONENT_R_BIT | VK_COLOR_COMPONENT_G_BIT
        | VK_COLOR_COMPONENT_B_BIT | VK_COLOR_COMPONENT_A_BIT;
    const VkPipelineColorBlendAttachmentState blend = {
        .blendEnable = sheer || features == ENG_BEAM || ribbon || fog || quads || features == ENG_CONTACT_APPLY,
        .srcColorBlendFactor = contact ? VK_BLEND_FACTOR_ZERO : ribbon || fog || sheer ? VK_BLEND_FACTOR_SRC_ALPHA : VK_BLEND_FACTOR_ONE,
        .dstColorBlendFactor = contact ? VK_BLEND_FACTOR_SRC_COLOR : ribbon || fog || quads || sheer ? VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA : VK_BLEND_FACTOR_ONE,
        .srcAlphaBlendFactor = quads ? VK_BLEND_FACTOR_ONE : VK_BLEND_FACTOR_ZERO,
        .dstAlphaBlendFactor = quads ? VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA : VK_BLEND_FACTOR_ONE,
        .colorWriteMask = all
    };
    // What does not glow leaves the glow of the view alone.
    const bool quiet = features < ENG_DEPTH_PASS && offscreen;
    VkPipelineColorBlendAttachmentState second = blend;
    if (quiet) second.colorWriteMask = 0;
    // A glow has no alpha: it adds to the one behind.
    if (sheer) second.srcColorBlendFactor = second.dstColorBlendFactor = VK_BLEND_FACTOR_ONE;
    const uint32_t targets = depth_only ? 0 : glow || quiet ? 2 : 1;
    const VkPipelineRenderingCreateInfo rendering = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
        .colorAttachmentCount = targets, .pColorAttachmentFormats = formats,
        .depthAttachmentFormat = !depth ? VK_FORMAT_UNDEFINED
            : shadow ? VK_FORMAT_D16_UNORM : gpu.depth_format
    };
    const VkGraphicsPipelineCreateInfo info = {
        .sType = VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO, .pNext = &rendering,
        .stageCount = 2, .pStages = stages, .layout = gpu.graphics_layout,
        .pVertexInputState = &(VkPipelineVertexInputStateCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
            .vertexBindingDescriptionCount = !post && !box, .pVertexBindingDescriptions = &buffer,
            .vertexAttributeDescriptionCount = post || box ? 0 : avatar ? depth_only ? 4 : 6 : depth_only ? 1 : 3,
            .pVertexAttributeDescriptions = avatar ? skinned : attributes},
        .pInputAssemblyState = &(VkPipelineInputAssemblyStateCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
            .topology = water ? VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP : VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST},
        .pViewportState = &(VkPipelineViewportStateCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO, .viewportCount = 1, .scissorCount = 1},
        // Depth clamping keeps casters between the sun and its shadow map.
        .pRasterizationState = &(VkPipelineRasterizationStateCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO, .depthClampEnable = true,
            .frontFace = VK_FRONT_FACE_COUNTER_CLOCKWISE, .lineWidth = 1,
            .depthBiasEnable = shadow, .depthBiasConstantFactor = 2.25f,
            .depthBiasSlopeFactor = 2.5f},
        .pMultisampleState = &(VkPipelineMultisampleStateCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
            .rasterizationSamples = VK_SAMPLE_COUNT_1_BIT},
        .pDepthStencilState = &(VkPipelineDepthStencilStateCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO,
            .depthTestEnable = depth, .depthWriteEnable = depth && !surface,
            .depthCompareOp = shadow ? VK_COMPARE_OP_LESS_OR_EQUAL : VK_COMPARE_OP_GREATER_OR_EQUAL},
        .pColorBlendState = &(VkPipelineColorBlendStateCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
            .attachmentCount = targets,
            .pAttachments = (VkPipelineColorBlendAttachmentState[]){blend, second}},
        .pDynamicState = &(VkPipelineDynamicStateCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO, .dynamicStateCount = eng_takes_rate(pipeline_index) ? 4 : 3,
            .pDynamicStates = (VkDynamicState[]){
                VK_DYNAMIC_STATE_VIEWPORT, VK_DYNAMIC_STATE_SCISSOR, VK_DYNAMIC_STATE_CULL_MODE,
                VK_DYNAMIC_STATE_FRAGMENT_SHADING_RATE_KHR}}
    };
    VkPipeline pipeline;
    gpu_check(vkCreateGraphicsPipelines(gpu.device, VK_NULL_HANDLE, 1, &info, NULL, &pipeline),
              "cannot create engine graphics pipeline");
    vkDestroyShaderModule(gpu.device, vertex, NULL);
    vkDestroyShaderModule(gpu.device, fragment, NULL);
    return pipeline;
}

static VkPipeline eng_create_compute(eng_shader_code code)
{
    const VkShaderModule module = eng_shader(code);
    VkPipeline pipeline;
    gpu_check(vkCreateComputePipelines(gpu.device, VK_NULL_HANDLE, 1, &(VkComputePipelineCreateInfo){
        .sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO, .layout = gpu.compute_layout,
        .stage = {.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
            .stage = VK_SHADER_STAGE_COMPUTE_BIT, .module = module, .pName = "main"}}, NULL, &pipeline),
        "cannot create visibility pipeline");
    vkDestroyShaderModule(gpu.device, module, NULL);
    return pipeline;
}

// Compile in parallel. Each worker takes the next pipeline of the program.
static int eng_compile_pipelines(void *next)
{
    enum { graphics = 2 * ENG_PIPELINES };
    for (int i; (i = SDL_AddAtomicInt(next, 1)) < graphics + 5;) {
        if (i < graphics) {
            if (eng_reachable(i / 2, i % 2))
                eng_pipelines[i / 2][i % 2] = eng_create_pipeline(i / 2, i % 2);
        } else if (i == graphics + 4) {
            if (eng_scene.dynamic) eng_deform_pipeline = eng_create_compute(ENG_CODE(eng_deform_comp));
        } else if (i == graphics + 3) {
            if (ENG_HIERARCHY) eng_glide_pipeline = eng_create_compute(ENG_CODE(eng_glide_comp));
        } else if (i == graphics + 2) {
            if (eng_scene.model_count)
                eng_pose_pipeline = eng_create_compute(ENG_CODE(eng_pose_comp));
        } else if (ENG_PERSISTENT) {
            if (i == graphics) {
                eng_reduce_pipeline = eng_create_compute(ENG_CODE(eng_hiz_comp));
                eng_cluster_pipeline = eng_create_compute(ENG_CODE(eng_clusters_comp));
            } else {
                eng_cull_pipeline = eng_create_compute(ENG_CODE(eng_cull_comp));
                if (ENG_ANCHORS) eng_placement_pipeline = eng_create_compute(ENG_CODE(eng_placements_comp));
            }
        }
    }
    return 0;
}

static void eng_create_pipelines(void)
{
    SDL_AtomicInt next = {0};
    SDL_Thread *threads[7];
    const int count = SDL_clamp(SDL_GetNumLogicalCPUCores() - 1, 0, 7);
    for (int i = 0; i < count; ++i)
        threads[i] = SDL_CreateThread(eng_compile_pipelines, "pipelines", &next);
    eng_compile_pipelines(&next);
    for (int i = 0; i < count; ++i)
        SDL_WaitThread(threads[i], NULL);
}

static void eng_destroy_pipelines(void)
{
    for (unsigned i = 0; i < ENG_PIPELINES; ++i)
        for (unsigned j = 0; j < 2; ++j)
            vkDestroyPipeline(gpu.device, eng_pipelines[i][j], NULL);
    vkDestroyPipeline(gpu.device, eng_reduce_pipeline, NULL);
    vkDestroyPipeline(gpu.device, eng_cluster_pipeline, NULL);
    vkDestroyPipeline(gpu.device, eng_cull_pipeline, NULL);
    vkDestroyPipeline(gpu.device, eng_placement_pipeline, NULL);
    vkDestroyPipeline(gpu.device, eng_pose_pipeline, NULL);
    vkDestroyPipeline(gpu.device, eng_glide_pipeline, NULL);
    vkDestroyPipeline(gpu.device, eng_deform_pipeline, NULL);
    memset(eng_pipelines, 0, sizeof(eng_pipelines));
    eng_reduce_pipeline = eng_cluster_pipeline = eng_cull_pipeline = eng_placement_pipeline = eng_pose_pipeline = eng_glide_pipeline = eng_deform_pipeline = VK_NULL_HANDLE;
}

static void eng_bind_pipeline(unsigned features, bool offscreen, bool cull)
{
    vkCmdBindPipeline(gpu.commands, VK_PIPELINE_BIND_POINT_GRAPHICS, eng_pipelines[features][offscreen]);
    vkCmdSetCullMode(gpu.commands, cull ? VK_CULL_MODE_BACK_BIT : VK_CULL_MODE_NONE);
    if (eng_takes_rate(features)) {
        const uint32_t side = eng_dense ? 2 : 1;
        vkCmdSetFragmentShadingRateKHR(gpu.commands, &(VkExtent2D){side, side}, (VkFragmentShadingRateCombinerOpKHR[]){
            VK_FRAGMENT_SHADING_RATE_COMBINER_OP_KEEP_KHR, VK_FRAGMENT_SHADING_RATE_COMBINER_OP_KEEP_KHR});
    }
}
#undef ENG_FORWARD_CASE
#undef ENG_VERTEX
#undef ENG_JOIN
#undef ENG_JOIN_INNER
#undef ENG_CODE
