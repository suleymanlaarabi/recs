// Chooses the local lights of a view and sorts them into screen tiles.

static int eng_candidate_order(const void *first, const void *second)
{
    const eng_light_candidate *a = first, *b = second;
    if (a->light.priority != b->light.priority)
        return a->light.priority > b->light.priority ? -1 : 1;
    if (a->score != b->score)
        return a->score > b->score ? -1 : 1;
    if (a->light.compact != b->light.compact)
        return a->light.compact ? 1 : -1;
    return (a->light.id > b->light.id) - (a->light.id < b->light.id);
}

static int eng_light_depth_order(const void *first, const void *second)
{
    const eng_light_candidate *a = first, *b = second;
    return a->near != b->near ? (a->near > b->near) - (a->near < b->near) : eng_candidate_order(a, b);
}

static void eng_offer_light(eng_light_selection *selection, eng_light_candidate candidate)
{
    eng_light_candidate *heap = selection->candidates;
    unsigned index;
    if (selection->count < ENG_VIEW_LIGHTS) {
        index = selection->count++;
        while (index && eng_candidate_order(&candidate, &heap[(index - 1) / 2]) > 0) {
            heap[index] = heap[(index - 1) / 2];
            index = (index - 1) / 2;
        }
    } else {
        if (eng_candidate_order(&candidate, &heap[0]) >= 0)
            return;
        index = 0;
        while (index * 2 + 1 < selection->count) {
            unsigned child = index * 2 + 1;
            if (child + 1 < selection->count && eng_candidate_order(&heap[child], &heap[child + 1]) < 0)
                ++child;
            if (eng_candidate_order(&candidate, &heap[child]) >= 0)
                break;
            heap[index] = heap[child];
            index = child;
        }
    }
    heap[index] = candidate;
}

static unsigned eng_tile_edge(double ndc, unsigned pixels)
{
    const double position = fmin(1, fmax(0, ndc * 0.5 + 0.5)) * pixels;
    const unsigned last = (pixels - 1) / ENG_TILE;
    const unsigned tile = (unsigned)position / ENG_TILE;
    return tile < last ? tile : last;
}

static void eng_light_axis(double axis, double depth, double radius_squared, double projection,
    unsigned pixels, unsigned *low, unsigned *high)
{
    // The projected extrema are the slopes of the two tangents to the sphere.
    const double denominator = depth * depth - radius_squared;
    const double center = axis * depth;
    const double span = sqrt(radius_squared * (denominator + axis * axis));
    const double scale = projection / denominator;
    *low = eng_tile_edge((center - span) * scale, pixels);
    *high = eng_tile_edge((center + span) * scale, pixels);
}

static eng_light_rect eng_light_tiles(const eng_view *view, const eng_frustum *frustum, eng_local_light light)
{
    double x = (double)light.position.x - frustum->origin.x;
    double y = (double)light.position.y - frustum->origin.y;
    double z = (double)light.position.z - frustum->origin.z;
    double radius = light.range;
    if (light.angle > 0) {
        // Bound the spot's spherical sector with a sphere shifted down its axis.
        const double cosine = light.outer_cos;
        const double shift = radius * (cosine >= 0.7071067811865476 ? 0.5 / cosine : cosine);
        radius = cosine >= 0.7071067811865476 ? shift : radius * sqrt(1 - cosine * cosine);
        radius *= 1.00001;
        x += light.direction.x * shift;
        y += light.direction.y * shift;
        z += light.direction.z * shift;
    }

    eng_light_rect rect = {.right = (view->width - 1) / ENG_TILE, .bottom = (view->height - 1) / ENG_TILE};
    const float *m = frustum->matrix;
    const double depth = -(m[8]*x + m[9]*y + m[10]*z);
    if (depth - radius > view->lens.near) {
        const double right = m[0]*x + m[1]*y + m[2]*z;
        const double down = -(m[4]*x + m[5]*y + m[6]*z);
        eng_light_axis(right, depth, radius * radius, view->focal_x, view->width, &rect.left, &rect.right);
        eng_light_axis(down, depth, radius * radius, view->focal_y, view->height, &rect.top, &rect.bottom);
    }
    return rect;
}

static void eng_consider_light(eng_light_selection *selection, eng_local_light light)
{
    const eng_view *view = selection->view;
    const eng_frustum *frustum = selection->frustum;
    const eng_vec p = light.position;
    const double radius = light.range;
    light.layers &= view->rect.layers;
    if (!light.layers || !light.energy
        || eng_visible_depth(frustum, p.x, p.y, p.z, light.range) < 0)
        return;

    const double x = (double)p.x - frustum->origin.x;
    const double y = (double)p.y - frustum->origin.y;
    const double z = (double)p.z - frustum->origin.z;
    eng_offer_light(selection, (eng_light_candidate){
        .light = light,
        .score = light.energy * fmin(1, radius * radius / fmax(1e-12, x*x + y*y + z*z)),
    });
}

static void eng_consider_cell_lights(void *context, eng_pose parent, uint32_t row)
{
    eng_light_selection *selection = context;
    const eng_set *set = selection->set;
    float rotation[16];
    eng_rotation_matrix(parent.rotation, rotation);
    for (uint32_t i = set->first_light; i < set->last_light; ++i) {
        eng_local_light light = eng_scene.light_leaves[i];
        if (!light.energy || !(light.layers & selection->view->rect.layers))
            continue;
        light.id = ((uint64_t)i << 32) | row;
        light.compact = true;
        const float x = parent.scale.x * light.position.x;
        const float y = parent.scale.y * light.position.y;
        const float z = parent.scale.z * light.position.z;
        light.position = (eng_vec){
            parent.position.x + rotation[0]*x + rotation[4]*y + rotation[8]*z,
            parent.position.y + rotation[1]*x + rotation[5]*y + rotation[9]*z,
            parent.position.z + rotation[2]*x + rotation[6]*y + rotation[10]*z,
        };
        if (light.angle > 0) {
            const eng_vec d = light.direction;
            light.direction = (eng_vec){
                rotation[0]*d.x + rotation[4]*d.y + rotation[8]*d.z,
                rotation[1]*d.x + rotation[5]*d.y + rotation[9]*d.z,
                rotation[2]*d.x + rotation[6]*d.y + rotation[10]*d.z,
            };
        }
        eng_consider_light(selection, light);
    }
}

static void eng_collect_lights(eng_light_selection *selection)
{
    for (size_t i = 0; i < eng_local_count; ++i)
        eng_consider_light(selection, eng_local_lights[i]);
    for (size_t i = 0; i < eng_scene.set_count; ++i) {
        const eng_set *set = &eng_scene.sets[i];
        if (!(set->light_layers & selection->view->rect.layers))
            continue;
        selection->set = set;
        eng_cell_cull cull = {
            .frustum = selection->frustum, .set = set,
            .radius = set->light_radius, .light_range = set->light_range,
            .visit = eng_consider_cell_lights, .context = selection,
        };
        eng_cull_cells(&cull);
    }
}

static void eng_release_view_lights(eng_view_lights *local)
{
    gpu_retire(&local->tiles);
    gpu_retire(&local->lights);
}

static unsigned eng_prepare_local(const eng_view *view, eng_view_lights *local)
{
    if (local->version == eng_local_version && local->layers == view->rect.layers
        && local->width == view->width && local->height == view->height
        && !memcmp(local->matrix, view->uniforms.matrix, sizeof(local->matrix)))
        return local->count;
    local->version = eng_local_version;
    local->layers = view->rect.layers;
    local->width = view->width;
    local->height = view->height;
    memcpy(local->matrix, view->uniforms.matrix, sizeof(local->matrix));

    const eng_frustum frustum = eng_view_frustum(view);
    eng_light_selection selection = {.view = view, .frustum = &frustum};
    eng_collect_lights(&selection);
    local->count = selection.count;
    local->beam_count = 0;
    if (ENG_EFFECTS & 2) {
    local->spot_count = 0;
    }
    if (!selection.count)
        return 0;
    qsort(selection.candidates, selection.count, sizeof(*selection.candidates), eng_candidate_order);
    const uint32_t columns = (view->width - 1) / ENG_TILE + 1;
    const uint32_t rows = (view->height - 1) / ENG_TILE + 1;
    const uint32_t words = (selection.count - 1) / 32 + 1;
    const uint64_t bytes = (ENG_LIGHT_HEADER + (uint64_t)columns * rows * words) * sizeof(uint32_t);
    if (bytes > UINT32_MAX)
        eng_error("view light tiles exceed GPU buffer capacity");
    local->columns = columns;
    // Beams and shadow maps go to the best lights, before sorting by depth.
    const float *m = frustum.matrix;
    float nearest = FLT_MAX, farthest = 0;
    for (unsigned i = 0; i < selection.count; ++i) {
        eng_light_candidate *candidate = &selection.candidates[i];
        const eng_local_light light = candidate->light;
        if (light.volume > 0 && local->beam_count < 4)
            local->beams[local->beam_count++] = light;
        candidate->slot = -1;
        if (ENG_EFFECTS & 2) {
        if (light.shadows && light.angle > 0 && light.range * 0.005f > 0
            && local->spot_count < 2) {
            candidate->slot = (float)(2 + local->spot_count);
            local->spots[local->spot_count++] = light;
        }
        }
        const float depth = -(m[8]*(light.position.x - frustum.origin.x)
            + m[9]*(light.position.y - frustum.origin.y) + m[10]*(light.position.z - frustum.origin.z));
        candidate->near = fminf(fmaxf(depth - light.range, 0), view->lens.far);
        candidate->far = fminf(fmaxf(depth + light.range, 0), view->lens.far);
        nearest = fminf(nearest, candidate->near);
        farthest = fmaxf(farthest, candidate->far);
    }
    qsort(selection.candidates, selection.count, sizeof(*selection.candidates), eng_light_depth_order);
    // Tile construction reads and updates entries many times. Mapped
    // memory may be write-combined and is used only for the final copy.
    eng_tile_scratch = eng_reserve(eng_tile_scratch, &eng_tile_scratch_capacity,
                                  (size_t)bytes / sizeof(*eng_tile_scratch), sizeof(*eng_tile_scratch));
    uint32_t *tiles = eng_tile_scratch;
    memset(tiles, 0, (size_t)bytes);
    const float scale = (ENG_LIGHT_BINS - 1) / fmaxf(farthest - nearest, 1e-6f);
    tiles[0] = words;
    memcpy(&tiles[1], &scale, sizeof(scale));
    memcpy(&tiles[2], &nearest, sizeof(nearest));
    uint32_t *bins = tiles + 3, *masks = tiles + ENG_LIGHT_HEADER;
    for (unsigned bin = 0; bin < ENG_LIGHT_BINS; ++bin)
        bins[bin] = 1; // First light in the low half, last in the high half: empty.
    eng_gpu_light *records = gpu_rewrite(&local->lights, selection.count * sizeof(*records));
    for (unsigned i = 0; i < selection.count; ++i) {
        const eng_light_candidate *candidate = &selection.candidates[i];
        const eng_local_light light = candidate->light;
        // The slack covers the rounding of the depth interpolated per pixel.
        const unsigned first = (unsigned)fmaxf((candidate->near - nearest) * scale - 0.05f, 0);
        const unsigned last = (unsigned)fminf((candidate->far - nearest) * scale + 0.05f, ENG_LIGHT_BINS - 1);
        for (unsigned bin = first; bin <= last; ++bin)
            bins[bin] = (bins[bin] == 1 ? i : bins[bin] & 0xffff) | i << 16;
        const eng_light_rect rect = eng_light_tiles(view, &frustum, light);
        for (unsigned y = rect.top; y <= rect.bottom; ++y) {
            uint32_t *mask = masks + words * ((size_t)y * columns + rect.left) + i / 32;
            for (unsigned x = rect.left; x <= rect.right; ++x, mask += words)
                *mask |= UINT32_C(1) << (i % 32);
        }
        const double radius = light.range;
        records[i] = (eng_gpu_light){
            {light.position.x, light.position.y, light.position.z,
             (float)fmin(1 / (radius * radius), FLT_MAX)},
            {light.color[0], light.color[1], light.color[2], candidate->slot},
            {light.direction.x, light.direction.y, light.direction.z, light.outer_cos},
            {(uint32_t)light.layers, (uint32_t)(light.layers >> 32)},
            light.blend_scale, 0,
        };
    }
    memcpy(gpu_rewrite(&local->tiles, (size_t)bytes), tiles, (size_t)bytes);
    return selection.count;
}
