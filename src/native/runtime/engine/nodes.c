// The motion tree: links between entities and their local poses.

static void eng_recall_locals(void);
static void eng_clear_tree(void)
{
    eng_recall_locals();
    if (eng_node_capacity)
        memset(eng_nodes, 0, eng_node_capacity * sizeof(*eng_nodes));
    // A step of this packet may have queued nodes. Every pose follows again.
    eng_update_count = 0;
}

static eng_motion *eng_motion_at(uint32_t slot)
{
    const uint32_t index = eng_nodes[slot].motion;
    return index ? &eng_motions[index - 1] : NULL;
}

static eng_motion *eng_node_at(uint32_t slot)
{
#if !ENG_COMPACT
    if (!eng_scene.node_count && slot >= eng_node_capacity) {
        size_t old = eng_node_capacity;
        eng_nodes = eng_reserve(eng_nodes, &eng_node_capacity, (size_t)slot + 1, sizeof(*eng_nodes));
        eng_motions = eng_reserve(eng_motions, &eng_motion_capacity, eng_node_capacity, sizeof(*eng_motions));
        memset(eng_nodes + old, 0, (eng_node_capacity - old) * sizeof(*eng_nodes));
    }
    eng_node *node = &eng_nodes[slot];
    if (!node->motion && !eng_scene.node_count) {
        node->motion = slot + 1;
        node->world = (eng_pose){{0,0,0}, {0,0,0,1}, {1,1,1}};
        eng_motions[slot] = (eng_motion){.local = node->world};
    }
#endif
    return eng_motion_at(slot);
}

static void eng_place_link(uint64_t id, uint64_t parent)
{
    uint32_t slot = (uint32_t)id, target = (uint32_t)parent;
    eng_node_at(slot);
    eng_node_at(target);
    eng_node *node = &eng_nodes[slot];
    if (node->parent)
        eng_error("a scene entity cannot have multiple parents");
    node->parent = target + 1;
    eng_motion *parent_node = eng_motion_at(target);
    eng_motion_at(slot)->sibling = parent_node->child;
    parent_node->child = slot + 1;
}

#if ENG_COMPACT
static eng_pose eng_read_local(const eng_motion *node)
{
    eng_pose pose;
    const unsigned mask = node->layout;
    if (mask) {
        pose = (eng_pose){{0,0,0}, {0,0,0,1}, {1,1,1}};
        if (mask == 1) return pose;
        const unsigned char *p = eng_scene.locals + node->offset;
        if (mask & 2) { memcpy(&pose.position, p, 12); p += 12; }
        if (mask & 4) { memcpy(&pose.rotation, p, 16); p += 16; }
        if (mask & 8) {
            memcpy(&pose.scale.x, p, 4);
            pose.scale.y = pose.scale.z = pose.scale.x;
        } else if (mask & 16) memcpy(&pose.scale, p, 12);
        return pose;
    }
    memcpy(&pose, eng_scene.locals + node->offset, sizeof pose);
    return pose;
}
#endif
