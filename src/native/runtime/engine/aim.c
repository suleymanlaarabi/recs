// The entity drawn under a point of a window, for the inspector. It reads the
// tables of the renderer while that is idle, so asking costs a frame of delay
// and nothing else. Every row is visited: only a click asks.
enum { ENG_AIM_DEPTH = 32 };
static struct {
    uint64_t window;
    float x, y;
    bool asked;
    // The slot of the entity, then those of its ancestors.
    uint32_t count, slots[ENG_AIM_DEPTH];
} eng_aim;

typedef struct {
    eng_vec eye, ray;
    float near, depth;
    uint64_t layers;
    uint32_t slot; // UINT32_MAX for geometry without an entity
    bool met;
} eng_aim_ray;

ENG_API void ui_aim(uint64_t window, float x, float y)
{
    eng_aim.window = window;
    eng_aim.x = x;
    eng_aim.y = y;
    eng_aim.asked = true;
}

// The largest number without an answer, the one before while it is awaited.
ENG_API uint32_t ui_aimed(uint32_t depth)
{
    if (eng_aim.asked) return UINT32_MAX - 1;
    return depth < eng_aim.count ? eng_aim.slots[depth] : UINT32_MAX;
}

static void eng_aim_keep(eng_aim_ray *aim, float depth, uint32_t slot)
{
    if (!(depth < aim->depth)) return;
    aim->depth = depth;
    aim->slot = slot;
    aim->met = true;
}

static void eng_aim_mesh(eng_aim_ray *aim, eng_pose pose, uint16_t mesh, uint32_t slot)
{
    eng_aim_keep(aim, ui_meets(pose, mesh, eng_scene.meshes[mesh][0], aim->eye, aim->ray, aim->near, aim->depth), slot);
}

static void eng_aim_cell(eng_aim_ray *aim, const eng_set *set, eng_pose root, uint32_t slot)
{
    const eng_vec from = eng_sub3(root.position, aim->eye), s = root.scale;
    const float radius = set->radius * fmaxf(fabsf(s.x), fmaxf(fabsf(s.y), fabsf(s.z)));
    const float along = eng_dot3(from, aim->ray), outside = eng_dot3(from, from) - radius * radius * 1.0004f;
    if (outside > 0 && (along <= 0 || along * along < outside * eng_dot3(aim->ray, aim->ray))) return;
    for (uint32_t i = set->first_group; i < set->last_group; ++i) {
        const eng_group *group = &eng_scene.groups[i];
        if (!(group->layers & aim->layers)) continue;
        for (uint32_t j = 0; j < group->count; ++j)
            eng_aim_mesh(aim, eng_compose(root, ui_item_pose(&eng_scene.leaves[group->first - 1 + j])), group->mesh, slot);
    }
}

static void eng_aim_set(eng_aim_ray *aim, const eng_set *set)
{
    if (!set->count) return;
    if (set->anchors) {
        for (uint32_t i = 0; i < set->count; ++i) eng_aim_cell(aim, set, eng_drawn_pose(set->anchors[i]), set->anchors[i]);
    } else if (set->dimensions) {
        uint32_t index[32];
        for (unsigned i = 0; i < set->dimensions; ++i) index[i] = set->domain[i].lo;
        for (unsigned axis = 0; axis < set->dimensions;) {
            eng_pose pose = set->root;
            if (set->pose) set->pose(index, &pose);
            eng_aim_cell(aim, set, pose, UINT32_MAX);
            for (axis = 0; axis < set->dimensions && index[axis] == set->domain[axis].hi; ++axis)
                index[axis] = set->domain[axis].lo;
            if (axis < set->dimensions) {
                ++index[axis];
                axis = 0;
            }
        }
    } else {
        for (uint32_t row = 0; row < set->count; ++row) {
            float values[10];
            memcpy(values, &set->root, sizeof(values));
            for (unsigned axis = 0; axis < 10; ++axis)
                if (set->columns[axis]) memcpy(&values[axis], set->columns[axis] + (size_t)row * sizeof(float), sizeof(float));
            eng_pose pose;
            memcpy(&pose, values, sizeof(pose));
            eng_aim_cell(aim, set, pose, UINT32_MAX);
        }
    }
}

static void eng_aim_scene(eng_aim_ray *aim)
{
    for (uint32_t slot = 0; ENG_HIERARCHY && slot < eng_ref_capacity; ++slot) {
        const eng_instance_ref ref = eng_refs[slot];
        if (!ref.instance || ref.pass != eng_mesh_pass) continue;
        eng_pose base = eng_drawn_pose(slot);
        for (uint32_t k = 0; k < ref.count; ++k) {
            const eng_batch *batch = &eng_batches[eng_instance_batches[ref.instance - 1 + k]];
            if (!(batch->layers & aim->layers)) break;
            const eng_box_edit *edit = batch->mesh ? NULL : eng_find_box(slot);
            if (edit) {
                base.position = edit->position;
                base.scale = edit->scale;
            }
            eng_aim_mesh(aim, ref.glyphs ? eng_glyph_pose(base, eng_glyph_rows[ref.glyphs - 1 + k]) : base, batch->mesh, slot);
        }
    }
    // Rows that never change are not referenced again by later passes.
    for (const eng_run_rows *run = eng_runs; run; run = run->next) {
        const char *at = run->rows;
        for (uint32_t i = 0; i < run->count; ++i, at += ENG_POSED(eng_mesh_op)) {
            const eng_mesh_op *op = (const void *)at;
            if (!(op->layers & aim->layers)) continue;
            eng_pose pose = ENG_HIERARCHY ? eng_drawn_pose((uint32_t)op->id) : op->pose;
            const eng_box_edit *edit = op->mesh ? NULL : eng_find_box((uint32_t)op->id);
            if (edit) {
                pose.position = edit->position;
                pose.scale = edit->scale;
            }
            eng_aim_mesh(aim, pose, op->mesh, (uint32_t)op->id);
        }
    }
    for (size_t i = 0; i < eng_scene.set_count; ++i) eng_aim_set(aim, &eng_scene.sets[i]);
    // The box of an avatar, in its rest pose.
    for (size_t i = 0; i < eng_avatar_count; ++i) {
        const eng_avatar *avatar = &eng_avatars[i];
        if (!(avatar->layers & aim->layers)) continue;
        const eng_model_header *file = eng_models[avatar->model].file;
        const float high[3] = {file->low[0] + file->size[0], file->low[1] + file->size[1], file->low[2] + file->size[2]};
        eng_vec o, d;
        float start;
        if (ui_enters(avatar->pose, file->low, high, aim->eye, aim->ray, aim->near, aim->depth, &o, &d, &start))
            eng_aim_keep(aim, start, (uint32_t)avatar->id);
    }
    // The rest shape of a dynamic mesh.
    for (size_t i = 0; i < eng_placed_count; ++i) {
        const eng_placed *placed = &eng_placed_rows[i];
        if (placed->shape == UINT32_MAX || !(placed->layers & aim->layers)) continue;
        const eng_dynamic *mesh = &eng_dynamics[placed->shape];
        const float r = mesh->radius, *c = &mesh->center.x;
        const float low[3] = {c[0] - r, c[1] - r, c[2] - r}, high[3] = {c[0] + r, c[1] + r, c[2] + r};
        eng_vec o, d;
        float start;
        if (!ui_enters(placed->pose, low, high, aim->eye, aim->ray, aim->near, aim->depth, &o, &d, &start)) continue;
        const uint32_t *faces = (const void *)mesh->tables[ENG_FACES];
        const eng_vec *points = (const void *)mesh->tables[ENG_POINTS];
        for (uint32_t j = 0; j < mesh->counts[ENG_FACES]; ++j, faces += 3) {
            const float t = ui_crosses(o, d, points[faces[0]], points[faces[1]], points[faces[2]]);
            if (t >= aim->near) eng_aim_keep(aim, t, (uint32_t)placed->id);
        }
    }
}

static void eng_take_aim(void)
{
    eng_aim.asked = false;
    eng_aim.count = 0;
    const eng_window *window = eng_find_window(eng_aim.window);
    if (!window || !window->size.width || !window->size.height) return;
    const uint32_t width = window->size.pixel_width, height = window->size.pixel_height;
    const float x = eng_aim.x * (float)width / (float)window->size.width;
    const float y = eng_aim.y * (float)height / (float)window->size.height;
    // Later views draw over the earlier ones.
    for (size_t i = eng_view_count; i-- > 0;) {
        const eng_view *view = &eng_views[i];
        // What is drawn over the scene is a tool, not a part of it.
        if (view->window != window->id || view->overlay) continue;
        const eng_viewport part = view->rect;
        eng_rect area = {(uint32_t)((double)part.x * width), (uint32_t)((double)part.y * height), 0, 0};
        area.w = (uint32_t)((double)(part.x + part.width) * width) - area.x;
        area.h = (uint32_t)((double)(part.y + part.height) * height) - area.y;
        eng_target *canvas = eng_find_target(view->camera);
        if (canvas && canvas->id != window->id && area.w && area.h) area = eng_fit(canvas, area.x, area.y, area.w, area.h);
        const float u = x - (float)area.x, v = y - (float)area.y;
        if (u < 0 || v < 0 || u >= (float)area.w || v >= (float)area.h) continue;
        const float focal = 1 / tanf(view->lens.fov * (3.14159265358979323846f / 360));
        const float right = (2 * u / (float)area.w - 1) * (float)area.w / (float)area.h / focal;
        const float up = (1 - 2 * v / (float)area.h) / focal;
        float m[16];
        eng_rotation_matrix(view->transform.rotation, m);
        eng_aim_ray aim = {.eye = view->transform.position, .near = view->lens.near, .depth = view->lens.far,
            .ray = {right*m[0] + up*m[4] - m[8], right*m[1] + up*m[5] - m[9], right*m[2] + up*m[6] - m[10]},
            .layers = part.layers, .slot = UINT32_MAX};
        eng_aim_scene(&aim);
        if (aim.met && aim.slot != UINT32_MAX) {
            for (uint32_t slot = aim.slot; eng_aim.count < ENG_AIM_DEPTH;) {
                eng_aim.slots[eng_aim.count++] = slot;
                if (!ENG_HIERARCHY || !eng_nodes[slot].parent) break;
                slot = eng_nodes[slot].parent - 1;
            }
        }
        return;
    }
}

// The box around an entity and what is below it, for the editor: its center,
// then half its size. Asked and answered as `ui_aim`.
static struct {
    uint32_t slot;
    bool asked, found;
    float low[3], high[3];
} eng_frame;

ENG_API void ui_frame(uint64_t id)
{
    eng_frame.slot = (uint32_t)id;
    eng_frame.asked = true;
}

// Not a number while the answer is awaited, or when nothing is drawn.
ENG_API float ui_framed(uint32_t index)
{
    if (eng_frame.asked || !eng_frame.found || index > 5) return NAN;
    const float low = eng_frame.low[index % 3], high = eng_frame.high[index % 3];
    return index < 3 ? (low + high) * 0.5f : (high - low) * 0.5f;
}

static bool eng_framed_slot(uint32_t slot)
{
    while (slot != eng_frame.slot) {
        if (!ENG_HIERARCHY || !eng_nodes[slot].parent) return false;
        slot = eng_nodes[slot].parent - 1;
    }
    return true;
}

static void eng_frame_box(eng_pose pose, const float *low, const float *high)
{
    float m[16];
    eng_rotation_matrix(pose.rotation, m);
    const float scale[3] = {pose.scale.x, pose.scale.y, pose.scale.z}, *at = &pose.position.x;
    for (unsigned axis = 0; axis < 3; ++axis) {
        float middle = at[axis], half = 0;
        for (unsigned i = 0; i < 3; ++i) {
            const float side = m[4*i + axis] * scale[i];
            middle += side * (low[i] + high[i]) * 0.5f;
            half += fabsf(side) * (high[i] - low[i]) * 0.5f;
        }
        eng_frame.low[axis] = fminf(eng_frame.low[axis], middle - half);
        eng_frame.high[axis] = fmaxf(eng_frame.high[axis], middle + half);
    }
    eng_frame.found = true;
}

static void eng_take_frame(void)
{
    eng_frame.asked = eng_frame.found = false;
    for (unsigned i = 0; i < 3; ++i) eng_frame.low[i] = INFINITY, eng_frame.high[i] = -INFINITY;
    for (uint32_t slot = 0; ENG_HIERARCHY && slot < eng_ref_capacity; ++slot) {
        const eng_instance_ref ref = eng_refs[slot];
        if (!ref.instance || ref.pass != eng_mesh_pass || !eng_framed_slot(slot)) continue;
        const eng_pose base = eng_drawn_pose(slot);
        for (uint32_t k = 0; k < ref.count; ++k) {
            const eng_shape *shape = &eng_scene.shapes[eng_batches[eng_instance_batches[ref.instance - 1 + k]].mesh];
            eng_frame_box(ref.glyphs ? eng_glyph_pose(base, eng_glyph_rows[ref.glyphs - 1 + k]) : base, shape->low, shape->high);
        }
    }
    for (const eng_run_rows *run = eng_runs; run; run = run->next) {
        const char *at = run->rows;
        for (uint32_t i = 0; i < run->count; ++i, at += ENG_POSED(eng_mesh_op)) {
            const eng_mesh_op *op = (const void *)at;
            if (!eng_framed_slot((uint32_t)op->id)) continue;
            const eng_shape *shape = &eng_scene.shapes[op->mesh];
            eng_frame_box(ENG_HIERARCHY ? eng_drawn_pose((uint32_t)op->id) : op->pose, shape->low, shape->high);
        }
    }
    for (size_t i = 0; i < eng_avatar_count; ++i) {
        const eng_avatar *avatar = &eng_avatars[i];
        if (!eng_framed_slot((uint32_t)avatar->id)) continue;
        const eng_model_header *file = eng_models[avatar->model].file;
        const float high[3] = {file->low[0] + file->size[0], file->low[1] + file->size[1], file->low[2] + file->size[2]};
        eng_frame_box(avatar->pose, file->low, high);
    }
    for (size_t i = 0; i < eng_placed_count; ++i) {
        const eng_placed *placed = &eng_placed_rows[i];
        if (placed->shape == UINT32_MAX || !eng_framed_slot((uint32_t)placed->id)) continue;
        const eng_dynamic *mesh = &eng_dynamics[placed->shape];
        const float r = mesh->radius, *c = &mesh->center.x;
        eng_frame_box(placed->pose, (float[]){c[0] - r, c[1] - r, c[2] - r}, (float[]){c[0] + r, c[1] + r, c[2] + r});
    }
}
