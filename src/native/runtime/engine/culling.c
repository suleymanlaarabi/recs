// Levels of detail, the bounding tree and visible rows of each view.

// Largest projected radius, in pixels, whose silhouette stays within half a
// pixel of the curve at each level: 0.5 / (1 - cos(pi / segments)).
static const float eng_level_limits[ENG_LODS] = {INFINITY, 104.0f, 26.0f, 6.56f, 3.73f};

// Dense screens accept one pixel, less than one logical pixel. Shadows stay
// within half a texel: a texel covers several pixels.
static inline float eng_fineness(bool shadow)
{
    return eng_dense && !shadow ? 0.5f : 1;
}

// Levels that share their triangles share the finest number.
static inline unsigned eng_level(uint16_t mesh, float pixels)
{
    if (!mesh) return 0;
    unsigned level = 0;
    while (level + 1 < ENG_LODS && pixels <= eng_level_limits[level + 1])
        ++level;
    const eng_range *ranges = eng_scene.meshes[mesh];
    while (level && ranges[level].first == ranges[level - 1].first)
        --level;
    return level;
}

static eng_frustum eng_view_frustum(const eng_view *view)
{
    eng_frustum frustum = {.origin = view->transform.position, .near = view->lens.near, .far = view->lens.far};
    eng_rotation_matrix(view->transform.rotation, frustum.matrix);
    const float x = 1 / sqrtf(1 + view->focal_x * view->focal_x);
    const float y = 1 / sqrtf(1 + view->focal_y * view->focal_y);
    frustum.side_x = view->focal_x * x;
    frustum.side_y = view->focal_y * y;
    frustum.limit_x = x;
    frustum.limit_y = y;
    return frustum;
}

// Return the depth of the nearest point, or a negative value outside.
static inline float eng_visible_depth(const eng_frustum *f, float x, float y, float z, float radius)
{
    const float *m = f->matrix;
    x -= f->origin.x;
    y -= f->origin.y;
    z -= f->origin.z;
    const float right = fabsf(m[0]*x + m[1]*y + m[2]*z);
    const float up = fabsf(m[4]*x + m[5]*y + m[6]*z);
    const float depth = -(m[8]*x + m[9]*y + m[10]*z);
    if (ENG_EFFECTS & 2) {
    if (f->half_width > 0)
        return right > f->half_width + radius || up > f->half_width + radius
            || depth + radius < f->near || depth - radius > f->far ? -1 : 1;
    }
    const bool outside = (right * f->side_x - depth * f->limit_x > radius)
        | (up * f->side_y - depth * f->limit_y > radius)
        | (depth + radius < f->near) | (depth - radius > f->far);
    const float nearest = depth - radius > f->near ? depth - radius : f->near;
    return outside ? -1 : nearest;
}

static void eng_push_draw(eng_visibility *out, eng_draw draw)
{
    out->draws = eng_reserve(out->draws, &out->draw_capacity, out->draw_count + 1, sizeof(*out->draws));
    out->draws[out->draw_count++] = draw;
#if ENG_BLOOM_LAYOUT
    out->has_bloom |= draw.bloom;
#endif
}

enum { ENG_HIDDEN = UINT16_MAX, ENG_DEPTHS = 64 };

// Half-octave depth slices order cells from front to back.
static inline unsigned eng_slice(float depth)
{
    uint32_t bits;
    memcpy(&bits, &depth, sizeof(bits));
    const int slice = (int)(bits >> 22) - (127 * 2 - 16);
    return slice < 0 ? 0 : slice >= ENG_DEPTHS ? ENG_DEPTHS - 1 : (unsigned)slice;
}

static float eng_slice_start(unsigned slice)
{
    if (!slice)
        return 0;
    const uint32_t bits = (slice + (127 * 2 - 16)) << 22;
    float depth;
    memcpy(&depth, &bits, sizeof(depth));
    return depth;
}

typedef struct { eng_pose pose; uint32_t row; uint8_t slice; } eng_retained_cell;
static eng_retained_cell *eng_retained_cells;
static size_t eng_retained_count, eng_retained_capacity;

typedef struct {
    const eng_frustum *frustum;
    const eng_set *set;
    float focal, radius;
    float light_range;
    void (*visit)(void *context, eng_pose pose, uint32_t row);
    void *context;
    // Moving cells are drawn from their own rows, so only these are kept.
    uint32_t *kept;
    uint8_t *slices;
    uint32_t total;
    uint64_t occupied;
    uint32_t counts[ENG_DEPTHS];
} eng_cell_cull;

static void eng_retain_cell(eng_cell_cull *cull, eng_pose pose, uint32_t row)
{
    const float x = fabsf(pose.scale.x), y = fabsf(pose.scale.y), z = fabsf(pose.scale.z);
    const float xy = x > y ? x : y, scale = xy > z ? xy : z;
    if (ENG_EFFECTS & 1) {
    if (cull->visit) {
        if (eng_visible_depth(cull->frustum, pose.position.x, pose.position.y, pose.position.z,
                              scale * cull->radius + cull->light_range) >= 0)
            cull->visit(cull->context, pose, row);
        return;
    }
    }
    const float depth = eng_visible_depth(cull->frustum, pose.position.x, pose.position.y,
                                          pose.position.z, scale * cull->set->radius);
    if (depth < 0)
        return;
    const unsigned slice = (ENG_EFFECTS & 2) && cull->frustum->half_width > 0
        ? eng_slice(1 / scale) : eng_slice(depth / scale);
    if (cull->radius * cull->focal / eng_slice_start(slice) < 0.5f)
        return;
    cull->occupied |= UINT64_C(1) << slice;
    ++cull->counts[slice];
    if (ENG_ANCHORS) {
    if (cull->kept) {
        cull->kept[cull->total] = cull->set->first_anchor + row;
        cull->slices[cull->total++] = (uint8_t)slice;
        return;
    }
    }
    if (eng_retained_count >= UINT32_MAX / sizeof(eng_item))
        eng_error("visible cells exceed GPU buffer capacity");
    eng_retained_cells = eng_reserve(eng_retained_cells, &eng_retained_capacity,
                                     eng_retained_count + 1, sizeof(*eng_retained_cells));
    eng_retained_cells[eng_retained_count++] = (eng_retained_cell){pose, row, (uint8_t)slice};
}

// Bound the projection of the box onto the camera axes. Double precision
// keeps the enclosure stable for large or narrow world-coordinate ranges.
static bool eng_box_visible(const eng_frustum *f, const eng_interval *box, double bound,
                            const eng_cell_cull *cull)
{
    const float origin[] = {f->origin.x, f->origin.y, f->origin.z};
    double center[3], half[3], pad = 0;
    for (unsigned i = 0; i < 3; ++i) {
        center[i] = ((double)box[i].lo + box[i].hi) * 0.5 - origin[i];
        half[i] = ((double)box[i].hi - box[i].lo) * 0.5;
        pad += (fabs(center[i]) + half[i]) * (16 * 0x1p-23);
    }
    double position[3] = {0}, extent[3] = {0};
    for (unsigned i = 0; i < 3; ++i)
        for (unsigned j = 0; j < 3; ++j) {
            const double axis = f->matrix[4*i + j];
            position[i] += axis * center[j];
            extent[i] += fabs(axis) * half[j];
        }
    if (!cull && (pad > FLT_MAX * 0x1p-24 || !isfinite(bound))) return true;
    const double radius = bound + pad;
    const double farthest = -position[2] + extent[2], nearest = -position[2] - extent[2];
    if (farthest + radius < f->near || nearest - radius > f->far)
        return false;
    if (ENG_EFFECTS & 2) {
    if (f->half_width > 0)
        return fabs(position[0]) - extent[0] <= f->half_width + radius
            && fabs(position[1]) - extent[1] <= f->half_width + radius;
    }
    if ( (fabs(position[0]) - extent[0]) * f->side_x - farthest * f->limit_x > radius
        || (fabs(position[1]) - extent[1]) * f->side_y - farthest * f->limit_y > radius)
        return false;
    if (ENG_EFFECTS & 1) {
    if (cull && cull->visit)
        return true;
    }
    if (!cull) return true;
    const double depth = nearest - radius > f->near ? nearest - radius : f->near;
    const unsigned slice = eng_slice((float)(depth / cull->set->max_scale));
    return cull->radius * cull->focal / eng_slice_start(slice) >= 0.5f;
}

static void eng_cull_range(eng_cell_cull *cull, uint32_t *lo, uint32_t *hi)
{
    const eng_set *set = cull->set;
    eng_interval box[3];
    if (set->bounds) {
        set->bounds(lo, hi, box);
    } else {
        const eng_vec p = set->root.position;
        box[0] = (eng_interval){p.x, p.x};
        box[1] = (eng_interval){p.y, p.y};
        box[2] = (eng_interval){p.z, p.z};
    }
    double bound = cull->set->max_scale * cull->set->radius;
    if (ENG_EFFECTS & 1) {
    if (cull->visit)
        bound = (double)cull->set->max_scale * cull->radius + cull->light_range;
    }
    if (!eng_box_visible(cull->frustum, box, bound, cull))
        return;

    unsigned split = 0;
    uint32_t width = 0;
    for (unsigned axis = 0; axis < set->dimensions; ++axis) {
        if (hi[axis] - lo[axis] > width) {
            split = axis;
            width = hi[axis] - lo[axis];
        }
    }
    if (!width) {
        uint32_t row = 0;
        if (ENG_EFFECTS & 1) {
        if (cull->visit)
            for (unsigned axis = 0; axis < set->dimensions; ++axis)
                row = row * (set->domain[axis].hi - set->domain[axis].lo + 1)
                    + (lo[axis] - set->domain[axis].lo);
        }
        eng_pose pose;
        if (set->pose)
            set->pose(lo, &pose);
        else
            pose = set->root;
        eng_retain_cell(cull, pose, row);
        return;
    }
    const uint32_t first = lo[split], last = hi[split], mid = first + width / 2;
    hi[split] = mid;
    eng_cull_range(cull, lo, hi);
    hi[split] = last;
    lo[split] = mid + 1;
    eng_cull_range(cull, lo, hi);
    lo[split] = first;
}

static eng_bounds eng_anchor_bounds(const eng_set *set, eng_pose pose)
{
    const eng_vec p = pose.position, s = pose.scale;
    return (eng_bounds){p.x, p.y, p.z, set->radius * fmaxf(fabsf(s.x), fmaxf(fabsf(s.y), fabsf(s.z)))};
}

static void eng_refit_node(eng_volume *tree, uint8_t *dirty, size_t base, size_t i, const eng_set *set)
{
    if (!dirty[i]) return;
    dirty[i] = 0;
    eng_volume *v = &tree[i];
    if (i >= base) {
        const size_t first = (i - base) * 8;
        const size_t count = set ? set->count : eng_instance_count;
        *v = (eng_volume){0};
        for (size_t row = first; row < first + 8 && row < count; ++row) {
            eng_bounds b;
            if ((ENG_HIERARCHY) && (set)) {
                b = eng_anchor_bounds(set, eng_drawn_pose(set->anchors[row]));
                eng_glide_span span;
                if (eng_read_span(set->anchors[row], &span)) b = eng_cover_bounds(eng_anchor_bounds(set, span.from), b);
            } else
                b = eng_instance_bounds[row];
            const float p[] = {b.x, b.y, b.z};
            for (unsigned j = 0; j < 3; ++j) {
                if (row == first || p[j] < v->box[j].lo) v->box[j].lo = p[j];
                if (row == first || p[j] > v->box[j].hi) v->box[j].hi = p[j];
            }
            v->radius = fmaxf(v->radius, b.radius);
        }
        return;
    }
    eng_refit_node(tree, dirty, base, 2*i, set);
    eng_refit_node(tree, dirty, base, 2*i+1, set);
    const eng_volume *a = &tree[2*i], *b = a+1;
    for (unsigned j = 0; j < 3; ++j) {
        v->box[j].lo = fminf(a->box[j].lo, b->box[j].lo);
        v->box[j].hi = fmaxf(a->box[j].hi, b->box[j].hi);
    }
    v->radius = fmaxf(a->radius, b->radius);
}

static void eng_prepare_tree(void)
{
    if (eng_instance_count < 128) return;
    if (!eng_base) {
        eng_base = 1;
        while (eng_base * 8 < eng_instance_count) eng_base *= 2;
        eng_tree = eng_reserve(eng_tree, &eng_tree_capacity, 2*eng_base, sizeof(*eng_tree));
        eng_refit = eng_reserve(eng_refit, &eng_refit_capacity, 2*eng_base, 1);
        memset(eng_refit, 1, 2*eng_base);
    }
    eng_refit_node(eng_tree, eng_refit, eng_base, 1, NULL);
}

// At each block boundary visit the largest untested aligned subtree.
// Rejecting it skips all its descendants. No stack or explicit links.
static size_t eng_next_block(const eng_frustum *f, const eng_volume *tree,
                             size_t base, size_t row, size_t count)
{
    size_t block = row / 8;
    while (block * 8 < count) {
        size_t width = block ? block & -block : base;
        size_t i = (base + block) / width;
        while (eng_box_visible(f, tree[i].box, tree[i].radius, NULL)) {
            if (width == 1) return block * 8;
            width /= 2;
            i *= 2;
        }
        block += width;
    }
    return count;
}

static int eng_compare_row(const void *a, const void *b)
{
    const uint32_t x = *(const uint32_t *)a, y = *(const uint32_t *)b;
    return (x > y) - (x < y);
}

// Preserve source order for depth ties. For a dense result it is cheaper
// to run the exact test in column order than to sort the candidate list.
static uint32_t eng_static_candidates(const eng_set *set, const eng_frustum *f)
{
    uint32_t count = 0;
    eng_candidates = eng_reserve(eng_candidates, &eng_candidate_capacity, set->count, sizeof(*eng_candidates));
    for (uint32_t i = 0; i < set->base;) {
        const eng_static_node *node = &set->tree[i];
        if (!eng_box_visible(f, node->volume.box, node->volume.radius, NULL)) {
            i = node->skip;
            continue;
        }
        ++i;
        if (!node->count) continue;
        if (count + node->count > set->count / 2) return set->count;
        memcpy(eng_candidates + count, set->ordinals + node->first, node->count * sizeof(uint32_t));
        count += node->count;
    }
    if (count > 1) qsort(eng_candidates, count, sizeof(uint32_t), eng_compare_row);
    return count;
}

// `first` is a multiple of eight, like every block of the tree.
static void eng_cull_anchors(eng_cell_cull *cull, uint32_t first, uint32_t last)
{
    const eng_set *set = cull->set;
    for (uint32_t row = first; row < last; ++row) {
        if (set->base && !(row & 7)) {
            row = (uint32_t)eng_next_block(cull->frustum, set->dynamic, set->base, row, set->count);
            if (row >= last) break;
        }
        const eng_pose pose = eng_hide(set->anchors[row], eng_shown_pose(set->anchors[row]));
        if (pose.scale.x && pose.scale.y && pose.scale.z)
            eng_retain_cell(cull, pose, row);
    }
}

// Moving cells of one selection, split so that workers share large sets too.
enum { ENG_ANCHOR_BLOCK = 512 };
typedef struct { uint32_t set, first, last; } eng_anchor_block;
static eng_anchor_block *eng_anchor_blocks;
static eng_cell_cull *eng_anchor_culls;
static uint32_t *eng_anchor_kept;
static uint8_t *eng_anchor_slices;
static size_t eng_anchor_block_capacity, eng_anchor_cull_capacity, eng_anchor_kept_capacity, eng_anchor_slice_capacity;

static void eng_refit_anchors(uint32_t first, uint32_t last, void *unused)
{
    (void)unused;
    for (uint32_t i = first; i < last; ++i) {
        const eng_anchor_block block = eng_anchor_blocks[i];
        const eng_set *set = &eng_scene.sets[block.set];
        if (!block.first && set->base) eng_refit_node(set->dynamic, set->dirty, set->base, 1, set);
    }
}

static void eng_cull_anchor_blocks(uint32_t first, uint32_t last, void *context)
{
    const eng_cell_cull *base = context;
    for (uint32_t i = first; i < last; ++i) {
        const eng_anchor_block block = eng_anchor_blocks[i];
        const eng_set *set = &eng_scene.sets[block.set];
        const size_t row = set->first_anchor + block.first;
        eng_cell_cull cull = {
            .frustum = base->frustum, .set = set, .focal = base->focal, .radius = set->radius,
            .kept = eng_anchor_kept + row, .slices = eng_anchor_slices + row,
        };
        eng_cull_anchors(&cull, block.first, block.last);
        eng_anchor_culls[i] = cull;
    }
}

static void eng_select_anchors(const eng_frustum *frustum, float focal, uint64_t layers, bool shadow)
{
    uint32_t count = 0;
    bool dirty = false;
    for (uint32_t i = 0; i < eng_scene.set_count; ++i) {
        const eng_set *set = &eng_scene.sets[i];
        if (!set->anchors || !((shadow ? set->caster_layers : set->layers) & layers)) continue;
        dirty |= set->base && set->dirty[1];
        for (uint32_t row = 0; row < set->count; row += ENG_ANCHOR_BLOCK) {
            eng_anchor_blocks = eng_reserve(eng_anchor_blocks, &eng_anchor_block_capacity, count + 1, sizeof(*eng_anchor_blocks));
            const uint32_t left = set->count - row;
            eng_anchor_blocks[count++] = (eng_anchor_block){i, row, row + (left < ENG_ANCHOR_BLOCK ? left : ENG_ANCHOR_BLOCK)};
        }
    }
    if (!count) return;
    eng_anchor_culls = eng_reserve(eng_anchor_culls, &eng_anchor_cull_capacity, count, sizeof(*eng_anchor_culls));
    eng_anchor_kept = eng_reserve(eng_anchor_kept, &eng_anchor_kept_capacity, eng_scene.route_count, sizeof(*eng_anchor_kept));
    eng_anchor_slices = eng_reserve(eng_anchor_slices, &eng_anchor_slice_capacity, eng_scene.route_count, 1);
    eng_cell_cull base = {.frustum = frustum, .focal = focal};
    if (dirty) recs_parallel_range(eng_refit_anchors, 0, count, 4, NULL);
    recs_parallel_range(eng_cull_anchor_blocks, 0, count, 4, &base);
}

static void eng_cull_cells(eng_cell_cull *cull)
{
    const eng_set *set = cull->set;
    if (ENG_HIERARCHY && ENG_ANCHORS) {
    if (set->anchors) {
        if (set->base) eng_refit_node(set->dynamic, set->dirty, set->base, 1, set);
        eng_cull_anchors(cull, 0, set->count);
        return;
    }
    }
    if (set->dimensions) {
        // At most 31 dimensions can have two or more elements in a u32 count.
        uint32_t lo[32], hi[32];
        for (unsigned i = 0; i < set->dimensions; ++i) {
            lo[i] = set->domain[i].lo;
            hi[i] = set->domain[i].hi;
        }
        eng_cull_range(cull, lo, hi);
        return;
    }
    uint32_t count = set->count;
    if (ENG_SCENE_INDEX) {
    if (set->tree && set->base) count = eng_static_candidates(set, cull->frustum);
    }
    for (uint32_t i = 0; i < count; ++i) {
        uint32_t row = i;
        if (ENG_SCENE_INDEX) {
        if (count != set->count) row = eng_candidates[i];
        }
        float values[10];
        memcpy(values, &set->root, sizeof(values));
        for (unsigned axis = 0; axis < 10; ++axis)
            if (set->columns[axis])
                memcpy(&values[axis], set->columns[axis] + (size_t)row * sizeof(float), sizeof(float));
        eng_pose pose;
        memcpy(&pose, values, sizeof(pose));
        eng_retain_cell(cull, pose, row);
    }
}

static void eng_draw_cells(eng_visibility *out, const eng_set *set, uint64_t layers, float focal,
                           const uint32_t *starts, uint64_t occupied, bool shadow)
{
    for (uint32_t i = set->first_group; i < set->last_group; ++i) {
        const eng_group *group = &eng_scene.groups[i];
        if (!(group->layers & layers) || (shadow && !group->casts))
            continue;
        // Shadow maps often occupy just one depth slice. Skip empty
        // slices without paying a projected-size test per draw for each.
        uint64_t remaining_slices = occupied;
        unsigned slice = __builtin_ctzll(remaining_slices);
        while (remaining_slices) {
            const float pixels = group->radius * focal / eng_slice_start(slice);
            if (pixels < 0.5f)
                break;
            const unsigned level = eng_level(group->mesh, pixels * eng_fineness(shadow)), first = slice;
            do {
                remaining_slices &= remaining_slices - 1;
                slice = remaining_slices ? __builtin_ctzll(remaining_slices) : ENG_DEPTHS;
            } while (remaining_slices && group->radius * focal / eng_slice_start(slice) >= 0.5f
                   && eng_level(group->mesh, group->radius * focal / eng_slice_start(slice) * eng_fineness(shadow)) == level);
            for (uint32_t row = starts[first]; row < starts[slice];) {
                const uint32_t remaining = starts[slice] - row;
                const uint32_t limit = UINT32_MAX / group->count;
                const uint32_t count = remaining < limit ? remaining : limit;
                eng_push_draw(out, (eng_draw){group->first, group->count, row, count,
                                             group->mesh, (uint8_t)level,
                                             ENG_ANCHORS && set->anchors ? ENG_ANCHOR_ROWS : ENG_CELL_ROWS,
                                             group->layers & layers
#if ENG_BLOOM_LAYOUT
                                             , group->bloom
#endif
                                             });
                row += count;
            }
        }
    }
}

// Scatter into reusable CPU memory. Motion often leaves the entire draw order unchanged.
static uint32_t *eng_row_scratch;
static size_t eng_row_capacity;

static uint32_t *eng_visible_rows(uint32_t used, uint32_t added)
{
    if (added > UINT32_MAX / sizeof(uint32_t) - used)
        eng_error("visible rows exceed GPU buffer capacity");
    eng_row_scratch = eng_reserve(eng_row_scratch, &eng_row_capacity, used + added, sizeof(uint32_t));
    return eng_row_scratch;
}

// The GROUPS selections keep only the cells that never move, for views whose
// other rows are selected on the GPU.
typedef enum { ENG_CAMERA, ENG_GROUPS, ENG_SHADOW_ALL, ENG_STATIONARY, ENG_MOBILE, ENG_SHADOW_GROUPS } eng_selection;

// Each block tests its own rows and keeps their order. The caller then
// merges short survivor lists instead of testing every instance itself.
enum { ENG_CULL_BLOCK = 1024 };
typedef struct {
    const eng_frustum *frustum;
    uint16_t *keys;
    const uint32_t *subset;
    uint64_t layers;
    size_t count;
    float focal;
    unsigned bins;
    bool shadow, mobile, reuse, stationary, skip;
} eng_instance_cull;

static void eng_cull_blocks(uint32_t first, uint32_t last, void *context)
{
    const eng_instance_cull cull = *(const eng_instance_cull *)context;
    for (size_t block = first; block < last; ++block) {
        const size_t start = block * ENG_CULL_BLOCK;
        const size_t end = start + ENG_CULL_BLOCK < cull.count ? start + ENG_CULL_BLOCK : cull.count;
        uint32_t *kept = eng_survivors + start, n = 0;
        for (size_t j = start; j < end; ++j) {
            if (ENG_SCENE_INDEX) {
            if (cull.skip && !(j & 7)) {
                j = eng_next_block(cull.frustum, eng_tree, eng_base, j, cull.count);
                if (j >= end) break;
            }
            }
            const size_t i = cull.subset ? cull.subset[j] : j;
            if (cull.mobile) {
            if (cull.reuse && !eng_mobile[i]) {
                eng_marks[i] = cull.keys[i];
                if (eng_marks[i] != ENG_HIDDEN) kept[n++] = (uint32_t)i;
                continue;
            }
            if (cull.stationary && eng_mobile[i]) continue;
            }
            const eng_bounds bounds = eng_instance_bounds[i];
            const uint16_t batch = eng_instance_batches[i];
            const float depth = eng_visible_depth(cull.frustum, bounds.x, bounds.y, bounds.z, bounds.radius);
            const float pixels = bounds.radius * cull.focal / depth;
            if (depth < 0 || pixels < 0.5f || !(eng_batches[batch].layers & cull.layers)
                || (cull.shadow && !eng_batches[batch].casts))
                continue;
            const unsigned bin = cull.bins == 1 ? 0 : (unsigned)fminf(31, 32 * (depth / (depth + 32)));
            eng_marks[i] = (uint16_t)((batch * ENG_LODS + eng_level(eng_batches[batch].mesh, pixels * eng_fineness(cull.shadow))) * cull.bins + bin);
            if (cull.keys && !cull.reuse) cull.keys[i] = eng_marks[i];
            kept[n++] = (uint32_t)i;
        }
        eng_block_survivors[block] = n;
    }
}

static void eng_cull_geometry(const eng_frustum *frustum, float focal,
                              uint64_t layers, eng_visibility *out, eng_selection selection)
{
    const bool shadow = selection >= ENG_SHADOW_ALL;
    const uint32_t *subset = NULL;
    const bool groups = selection == ENG_GROUPS || selection == ENG_SHADOW_GROUPS;
    size_t count = groups ? 0 : eng_instance_count;
    if ((ENG_EFFECTS & 2) && ENG_HIERARCHY) {
    if (selection == ENG_MOBILE) {
        subset = eng_mobile_rows;
        count = eng_mobile_count;
    }
    }
    uint32_t used = 0, *rows = NULL;
    out->draw_count = 0;
#if ENG_BLOOM_LAYOUT
    out->has_bloom = false;
#endif
    eng_marks = eng_reserve(eng_marks, &eng_mark_capacity, eng_instance_count, sizeof(*eng_marks));

    eng_retained_count = 0;
    const eng_cell_cull *moving = NULL;
    if (ENG_HIERARCHY && ENG_ANCHORS) {
    if (!groups && selection != ENG_STATIONARY) {
        eng_select_anchors(frustum, focal, layers, shadow);
        moving = eng_anchor_culls;
    }
    }
    for (size_t i = 0; i < eng_scene.set_count; ++i) {
        const eng_set *set = &eng_scene.sets[i];
        // Reject entire templates before reading any per-draw descriptors.
        // Only anchors can move after the stationary shadow image is built.
        if (((groups || selection == ENG_STATIONARY) && set->anchors) ||
            (selection == ENG_MOBILE && !set->anchors) ||
            !((shadow ? set->caster_layers : set->layers) & layers)) continue;
        eng_cell_cull cull = {.frustum = frustum, .set = set, .focal = focal, .radius = set->radius};
        const size_t first = eng_retained_count;
        const uint32_t parts = ENG_ANCHORS && set->anchors ? (set->count + ENG_ANCHOR_BLOCK - 1) / ENG_ANCHOR_BLOCK : 0;
        if (parts) {
            for (uint32_t part = 0; part < parts; ++part) {
                cull.total += moving[part].total;
                cull.occupied |= moving[part].occupied;
                for (uint64_t bits = moving[part].occupied; bits; bits &= bits - 1) {
                    const unsigned slice = __builtin_ctzll(bits);
                    cull.counts[slice] += moving[part].counts[slice];
                }
            }
        } else
            eng_cull_cells(&cull);
        const uint32_t total = parts ? cull.total : (uint32_t)(eng_retained_count - first);
        if (total) {
            uint32_t starts[ENG_DEPTHS + 1], cursor[ENG_DEPTHS];
            rows = eng_visible_rows(used, total);
            for (uint64_t bits = cull.occupied; bits; bits &= bits - 1) {
                const unsigned slice = __builtin_ctzll(bits);
                starts[slice] = cursor[slice] = used;
                used += cull.counts[slice];
            }
            starts[ENG_DEPTHS] = used;
            for (uint32_t part = 0; part < parts; ++part)
                for (uint32_t k = 0; k < moving[part].total; ++k)
                    rows[cursor[moving[part].slices[k]]++] = moving[part].kept[k];
            for (size_t row = first; row < eng_retained_count; ++row)
                rows[cursor[eng_retained_cells[row].slice]++] = (uint32_t)row;
            eng_draw_cells(out, set, layers, focal, starts, cull.occupied, shadow);
        }
        moving += parts;
    }

    if (eng_retained_count) {
        if (eng_interactive && !shadow) {
            out->pick_cells = eng_reserve(out->pick_cells,&out->pick_capacity,eng_retained_count,sizeof(eng_pose));
            for (size_t i = 0; i < eng_retained_count; i++)
                out->pick_cells[i] = eng_retained_cells[i].pose;
        }
        eng_item *items = gpu_rewrite(&out->cells, eng_retained_count * sizeof(*items));
        for (size_t i = 0; i < eng_retained_count; ++i)
            items[i] = eng_pose_item(eng_retained_cells[i].pose);
    }

    if (count) {
        // Bucket front to back inside each draw, retaining one draw per
        // batch and LOD. Leave space for the hidden sentinel in a 16-bit key.
        const size_t batches = eng_batch_count * ENG_LODS;
        const unsigned bins = !shadow && count >= 4096 && batches <= UINT16_MAX / 32 ? 32 : 1;
        const size_t keys = batches * bins;
        static uint32_t *counts;
        static size_t count_capacity;
        counts = eng_reserve(counts, &count_capacity, keys, sizeof(*counts));
        memset(counts, 0, keys * sizeof(*counts));
        uint32_t total = 0;
        const bool mobile = (ENG_EFFECTS & 2) && ENG_HIERARCHY;
        bool reuse = false, cache = false;
        if (mobile) {
        cache = selection == ENG_CAMERA && eng_mobile_count && eng_mobile_count < count / 2;
        if (cache) {
            reuse = out->partition == eng_stationary_version && out->layers == layers
                && out->focal == focal && !memcmp(&out->frustum, frustum, sizeof(*frustum));
            if (!reuse) {
                out->keys = eng_reserve(out->keys, &out->key_capacity, count, sizeof(*out->keys));
                memset(out->keys, 0xff, count * sizeof(*out->keys));
                out->partition = eng_stationary_version;
                out->layers = layers;
                out->frustum = *frustum;
                out->focal = focal;
            }
        }
        }
        if (ENG_SCENE_INDEX) {
        if (!subset && !reuse) eng_prepare_tree();
        }
        const size_t blocks = (count - 1) / ENG_CULL_BLOCK + 1;
        eng_survivors = eng_reserve(eng_survivors, &eng_survivor_capacity, count, sizeof(*eng_survivors));
        eng_block_survivors = eng_reserve(eng_block_survivors, &eng_block_capacity, blocks, sizeof(*eng_block_survivors));
        eng_instance_cull cull = {
            .frustum = frustum, .keys = cache ? out->keys : NULL, .subset = subset,
            .layers = layers, .count = count, .focal = focal, .bins = bins,
            .shadow = shadow, .mobile = mobile, .reuse = reuse,
            .stationary = selection == ENG_STATIONARY,
            .skip = ENG_SCENE_INDEX && !subset && !reuse && eng_base,
        };
        recs_parallel_range(eng_cull_blocks, 0, (uint32_t)blocks, 2, &cull);
        for (size_t block = 0; block < blocks; ++block) {
            const uint32_t *kept = eng_survivors + block * ENG_CULL_BLOCK;
            const uint32_t n = eng_block_survivors[block];
            for (uint32_t j = 0; j < n; ++j) ++counts[eng_marks[kept[j]]];
            total += n;
        }
        if (total) {
            rows = eng_visible_rows(used, total);
            for (size_t key = 0; key < batches; ++key) {
                uint32_t count = 0;
                for (unsigned bin = 0; bin < bins; ++bin) {
                    const size_t index = key * bins + bin;
                    const uint32_t n = counts[index];
                    counts[index] = used + count;
                    count += n;
                }
                if (count) {
                    const eng_batch *batch = &eng_batches[key / ENG_LODS];
                    eng_push_draw(out, (eng_draw){0, 1, used, count, batch->mesh,
                        (uint8_t)(key % ENG_LODS), ENG_MESH_ROWS, batch->layers & layers
#if ENG_BLOOM_LAYOUT
                        , batch->bloom
#endif
                    });
                }
                used += count;
            }
            for (size_t block = 0; block < blocks; ++block) {
                const uint32_t *kept = eng_survivors + block * ENG_CULL_BLOCK;
                const uint32_t n = eng_block_survivors[block];
                for (uint32_t j = 0; j < n; ++j) rows[counts[eng_marks[kept[j]]]++] = kept[j];
            }
        }
    }

    const uint32_t bytes = used * (uint32_t)sizeof(uint32_t);
    if (!used || (used == out->visible_count && !memcmp(rows, out->visible_rows, bytes)))
        return;
    memcpy(gpu_rewrite(&out->visible, bytes), rows, bytes);
    out->visible_count = used;
    uint32_t *previous = out->visible_rows;
    const size_t capacity = out->row_capacity;
    out->visible_rows = rows;
    out->row_capacity = eng_row_capacity;
    eng_row_scratch = previous;
    eng_row_capacity = capacity;
}

static void eng_cull_view(eng_view *view, eng_visibility *out)
{
    const eng_frustum frustum = eng_view_frustum(view);
    eng_cull_geometry(&frustum, view->focal_y * view->height * 0.5f,
                      view->rect.layers, out, ENG_CAMERA);
    view->stale = false;
}
