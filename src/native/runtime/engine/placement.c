// Places poses, visibility, displays and anchors into the tree.

static void eng_queue_branch(eng_motion *node, uint32_t slot)
{
    if (node->queued) return;
    node->queued = true;
    eng_updates = eng_reserve(eng_updates, &eng_update_capacity, eng_update_count + 1, sizeof(*eng_updates));
    eng_updates[eng_update_count++] = slot;
}

static void eng_place_local(uint64_t id, const eng_pose *pose)
{
    const uint32_t slot = (uint32_t)id;
    eng_motion *node = eng_node_at(slot);
#if ENG_COMPACT
    if (!node || node->layout) return;
    eng_pose *local = (eng_pose *)(eng_scene.locals + node->offset);
#else
    if (!node) return;
    eng_pose *local = &node->local;
#endif
    if (eng_cadence_count) {
        const uint32_t motion = eng_nodes[slot].motion;
        eng_reserve_glide(motion);
        eng_glide_local(id, motion, local, pose);
    }
    if (!memcmp(local, pose, sizeof(*pose))) return;
    *local = *pose;
    eng_queue_branch(node, slot);
}

// Poses of one run belong to different entities. In a fixed tree nothing
// needs to grow, so workers share them.
typedef struct { const eng_local_op *ops; size_t updates; } eng_local_run;

static void eng_place_locals(uint32_t first, uint32_t last, void *context)
{
    eng_local_run *run = context;
    uint32_t queued[64], count = 0;
    for (uint32_t i = first; i < last; ++i) {
        const eng_local_op *op = &run->ops[i];
        const uint32_t slot = (uint32_t)op->id;
        eng_motion *node = eng_motion_at(slot);
#if ENG_COMPACT
        if (!node || node->layout) continue;
        eng_pose *local = (eng_pose *)(eng_scene.locals + node->offset);
#else
        if (!node) continue;
        eng_pose *local = &node->local;
#endif
        if (eng_cadence_count) eng_glide_local(op->id, eng_nodes[slot].motion, local, &op->pose);
        if (!memcmp(local, &op->pose, sizeof(op->pose))) continue;
        *local = op->pose;
        if (node->queued) continue;
        node->queued = true;
        queued[count++] = slot;
        if (count == 64) {
            memcpy(eng_updates + __atomic_fetch_add(&run->updates, count, __ATOMIC_RELAXED), queued, sizeof(queued));
            count = 0;
        }
    }
    if (count)
        memcpy(eng_updates + __atomic_fetch_add(&run->updates, count, __ATOMIC_RELAXED), queued, count * sizeof(*queued));
}

static void eng_place_run(const eng_local_op *ops, uint32_t count)
{
    if (!eng_scene.node_count || count < 1024) {
        for (uint32_t i = 0; i < count; ++i) eng_place_local(ops[i].id, &ops[i].pose);
        return;
    }
    if (eng_cadence_count) eng_reserve_glide(eng_scene.node_count);
    eng_updates = eng_reserve(eng_updates, &eng_update_capacity, eng_update_count + count, sizeof(*eng_updates));
    eng_local_run run = {ops, eng_update_count};
    recs_parallel_range(eng_place_locals, 0, count, 512, &run);
    eng_update_count = run.updates;
}

static void eng_place_visibility(uint64_t id, bool shown)
{
    const uint32_t slot = (uint32_t)id;
    eng_motion *node = eng_node_at(slot);
    if (!node || (node->hidden & 1) == !shown) return;
    node->hidden ^= 1;
    eng_queue_branch(node, slot);
}

static inline bool eng_hidden(uint64_t id)
{
    if (!(ENG_EFFECTS & ENG_VISIBLE)) return false;
    const eng_motion *node = eng_motion_at((uint32_t)id);
    return node && node->hidden & 2;
}

static void eng_place_display(uint64_t id, eng_pose pose, uint64_t camera, uint8_t face, bool interactive, uint64_t layers)
{
    if (eng_hidden(id)) return;
    eng_panels = eng_reserve(eng_panels,&eng_panel_capacity,eng_panel_count+1,sizeof(*eng_panels));
    eng_panels[eng_panel_count++] = (eng_panel){id,camera,layers,pose,face,interactive};
    eng_interactive |= interactive;
}

// Hidden geometry keeps its packed row and draws nothing.
static inline eng_pose eng_hide(uint32_t slot, eng_pose pose)
{
    if (eng_hidden(slot)) pose.scale = (eng_vec){0, 0, 0};
    return pose;
}

static inline eng_pose eng_drawn_pose(uint32_t slot)
{
    return eng_hide(slot, eng_nodes[slot].world);
}

static void eng_stale_views(void);
static size_t eng_mirrored_anchors;
static eng_item *eng_anchor_items;
static gpu_mirror eng_anchor_mirror;
static gpu_slice eng_anchor_gpu;
static eng_item eng_pose_item(eng_pose pose);

// All views and shadow cascades reference the same placement rows.
static void eng_place_anchor(uint32_t row, eng_pose pose)
{
    eng_anchor_items[row] = eng_pose_item(pose);
    gpu_touch(&eng_anchor_mirror, row);
}

static bool eng_anchor_reversed(eng_vec s)
{
    return (s.x < 0) ^ (s.y < 0) ^ (s.z < 0);
}

static void eng_check_anchor(const eng_set *set, eng_pose pose)
{
    (void)eng_unit_quat(pose.rotation);
    if (!eng_finite_vec(pose.position) || !eng_finite_vec(pose.scale))
        eng_error("Mesh position and scale must be finite");
    const eng_vec p = pose.position, s = pose.scale;
    if (fabsf(p.x) < 1e19f && fabsf(p.y) < 1e19f && fabsf(p.z) < 1e19f &&
        fabsf(s.x) < 1e19f && fabsf(s.y) < 1e19f && fabsf(s.z) < 1e19f) return;
    // A finite parent can still overflow a child. Check before culling,
    // including headless frames and invisible placements.
    for (uint32_t i = set->first_group; i < set->last_group; ++i) {
        const eng_group g = eng_scene.groups[i];
        for (uint32_t j = 0; j < g.count; ++j) {
            const eng_item *item = &eng_scene.leaves[g.first - 1 + j];
            eng_pose local;
            memcpy(&local.position, item->position, sizeof local.position);
            memcpy(&local.rotation, item->rotation, sizeof local.rotation);
            memcpy(&local.scale, item->scale, sizeof local.scale);
            eng_pose world = eng_compose(pose, local);
            if (!eng_finite_vec(world.position) || !eng_finite_vec(world.scale))
                eng_error("Mesh position and scale must be finite");
        }
    }
}

static void eng_consume_pose(uint32_t slot, uint8_t consumer)
{
    eng_motion *node = eng_motion_at(slot);
    // Avoid dirtying the motion line once the consumer is registered.
    if (node && !(node->consumers & consumer)) node->consumers |= consumer;
}

static void eng_bind_anchors(void)
{
    static bool bound;
    if (bound) return;
    if (!eng_virtual) {
        eng_anchor_items = calloc(eng_scene.route_count, sizeof(*eng_anchor_items));
        if (!eng_anchor_items) eng_error("cannot allocate engine storage");
        for (uint32_t i = 0; i < eng_scene.route_count; ++i)
            eng_place_anchor(i, eng_drawn_pose(eng_scene.anchor_slots[i]));
    }
    for (size_t i = 0; i < eng_scene.set_count; ++i) {
        const eng_set *set = &eng_scene.sets[i];
        if (!set->anchors) continue;
        if (set->dirty) memset(set->dirty, 1, 2 * (size_t)set->base);
        for (uint32_t j = 0; j < set->count; ++j) {
            uint32_t slot = set->anchors[j];
            eng_consume_pose(slot, ENG_ANCHOR);
            const eng_pose drawn = eng_drawn_pose(slot);
            eng_check_anchor(set, drawn);
            eng_mirrored_anchors += eng_anchor_reversed(drawn.scale);
        }
    }
    bound = true;
}
