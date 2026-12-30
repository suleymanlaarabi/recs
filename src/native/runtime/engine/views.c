// Order, dirty state and matrices of the views.

static void eng_begin_views(void)
{
    eng_panel_count = eng_view_count = 0;
    eng_interactive = false;
    for (size_t i = 0; i < eng_target_count; i++) eng_targets[i].has_scene = false;
}

static void eng_finish_views(void)
{
    if (eng_view_count > 1)
        qsort(eng_views, eng_view_count, sizeof(*eng_views), eng_view_order);
}

static void eng_update_lighting(void)
{
    for (size_t i = 0; i < eng_target_count; i++)
        eng_targets[i].scene_dirty = true;
    for (size_t i = 0; i < eng_view_count; ++i) {
        eng_view *view = &eng_views[i];
        const eng_light *light = NULL;
        for (size_t j = 0; j < eng_light_count; ++j) {
            const eng_light *candidate = &eng_lights[j];
            if ((candidate->layers & view->rect.layers) && (!light || candidate->priority > light->priority
                || (candidate->priority == light->priority && candidate->id < light->id)))
                light = candidate;
        }
        if (ENG_EFFECTS & 2) {
        view->sun = light;
        }
        if (light) {
            view->uniforms.light_direction[0] = light->direction.x;
            view->uniforms.light_direction[1] = light->direction.y;
            view->uniforms.light_direction[2] = light->direction.z;
            view->uniforms.light_direction[3] = light->ambient;
            memcpy(view->uniforms.light_color, light->color, sizeof(light->color));
            memcpy(view->uniforms.ambient_sky, light->sky, sizeof(light->sky));
            memcpy(view->uniforms.ambient_ground, light->ground, sizeof(light->ground));
        } else {
            memset(view->uniforms.light_color, 0, sizeof(view->uniforms.light_color));
            view->uniforms.light_direction[3] = 1;
            for (unsigned j = 0; j < 3; ++j)
                view->uniforms.ambient_sky[j] = view->uniforms.ambient_ground[j] = 1;
        }
        view->fog = NULL;
        for (size_t j = 0; j < eng_fog_count; ++j)
            if ((eng_fogs[j].layers & view->rect.layers) && (!view->fog || eng_fogs[j].id < view->fog->id))
                view->fog = &eng_fogs[j];
        view->contact = NULL;
        for (size_t j = 0; j < eng_contact_count; ++j)
            if ((eng_contacts[j].layers & view->rect.layers) && (!view->contact || eng_contacts[j].id < view->contact->id))
                view->contact = &eng_contacts[j];
    }
}

// Scene views use reversed depth (near 1, far 0): float depth then keeps
// nearly constant relative precision, so thin coplanar layers stay apart
// at any distance. Spot shadow maps keep forward depth for their UNORM maps.
static void eng_view_matrix(eng_view *view, uint32_t width, uint32_t height, bool reversed)
{
    if (view->width == width && view->height == height)
        return;
    view->width = width;
    view->height = height;
    view->stale = true;
    float rotation[16];
    eng_rotation_matrix(view->transform.rotation, rotation);
    const eng_vec p = view->transform.position;
    view->uniforms.eye_or_clear[0] = p.x;
    view->uniforms.eye_or_clear[1] = p.y;
    view->uniforms.eye_or_clear[2] = p.z;
    const float a = 1 / tanf(view->lens.fov * (3.14159265358979323846f / 360));
    const float b = a * (float)height / (float)width;
    view->focal_x = b;
    view->focal_y = a;
    const float near = view->lens.near, far = view->lens.far;
    const float f = reversed ? near / (far - near) : far / (near - far);
    const float offset = reversed ? f * far : f * near;
    float *matrix = view->uniforms.matrix;
    for (int i = 0; i < 3; ++i) {
        matrix[4*i] = b * rotation[i];
        matrix[4*i + 1] = a * rotation[i + 4];
        matrix[4*i + 2] = f * rotation[i + 8];
        matrix[4*i + 3] = -rotation[i + 8];
    }
    matrix[12] = -(matrix[0]*p.x + matrix[4]*p.y + matrix[8]*p.z);
    matrix[13] = -(matrix[1]*p.x + matrix[5]*p.y + matrix[9]*p.z);
    matrix[14] = -(matrix[2]*p.x + matrix[6]*p.y + matrix[10]*p.z) + offset;
    matrix[15] = -(matrix[3]*p.x + matrix[7]*p.y + matrix[11]*p.z);
}
