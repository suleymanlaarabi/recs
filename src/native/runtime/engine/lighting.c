// Lights, fog, contact shadows and views placed by the scene.

static void eng_place_light(uint64_t id, eng_pose pose, eng_color color, float intensity,
                          int32_t priority, uint64_t layers, bool shadows, float ambient,
                          float shadow_distance, eng_color sky, eng_color ground)
{
    if (!isfinite(intensity) || intensity < 0)
        eng_error("DirectionalLight intensity must be finite and nonnegative");
    if (!(ambient >= 0 && ambient <= 1))
        eng_error("DirectionalLight ambient must be between zero and one");
    if (!isfinite(shadow_distance) || shadow_distance <= 0)
        eng_error("DirectionalLight shadow_distance must be finite and positive");
    if (eng_hidden(id)) return;
    float rotation[16];
    eng_rotation_matrix(pose.rotation, rotation);
    eng_lights = eng_reserve(eng_lights, &eng_light_capacity, eng_light_count + 1, sizeof(*eng_lights));
    eng_lights[eng_light_count++] = (eng_light){
        id, layers, priority, {rotation[8], rotation[9], rotation[10]},
        {eng_linear(color.r) * intensity, eng_linear(color.g) * intensity, eng_linear(color.b) * intensity},
        ambient, {eng_linear(sky.r) * ambient, eng_linear(sky.g) * ambient, eng_linear(sky.b) * ambient},
        {eng_linear(ground.r) * ambient, eng_linear(ground.g) * ambient, eng_linear(ground.b) * ambient},
        shadow_distance, shadows && intensity > 0
    };
}

static eng_fog *eng_fogs;
static size_t eng_fog_count, eng_fog_capacity;

static void eng_place_fog(uint64_t id, eng_pose pose, uint64_t layers, eng_color color, float density, float height)
{
    if (!eng_finite_vec(pose.position) || !(density >= 0 && height >= 0) || !isfinite(density) || !isfinite(height))
        eng_error("Fog density and height must be finite and nonnegative");
    if (eng_hidden(id) || !density) return;
    eng_fogs = eng_reserve(eng_fogs, &eng_fog_capacity, eng_fog_count + 1, sizeof(*eng_fogs));
    eng_fogs[eng_fog_count++] = (eng_fog){
        id, layers, {eng_linear(color.r), eng_linear(color.g), eng_linear(color.b)},
        density, pose.position.y, height ? 1 / height : 0
    };
}

static eng_contact *eng_contacts;
static size_t eng_contact_count, eng_contact_capacity;

static void eng_place_contact(uint64_t id, uint64_t layers, float radius, float strength)
{
    if (!(radius > 0 && strength >= 0) || !isfinite(radius) || !isfinite(strength))
        eng_error("ContactShadow needs a finite positive radius and a finite nonnegative strength");
    if (eng_hidden(id) || !strength) return;
    eng_contacts = eng_reserve(eng_contacts, &eng_contact_capacity, eng_contact_count + 1, sizeof(*eng_contacts));
    eng_contacts[eng_contact_count++] = (eng_contact){id, layers, radius, strength};
}

static void eng_begin_lights(void)
{
    eng_light_count = eng_fog_count = eng_contact_count = 0;
    if (ENG_EFFECTS & 1) {
    eng_previous_local_count = eng_local_count;
    eng_local_count = 0;
    eng_local_changed = false;
    }
}

static void eng_finish_lights(void)
{
    if (ENG_EFFECTS & 1) {
    if (eng_local_changed || eng_local_count != eng_previous_local_count)
        ++eng_local_version;
    }
}

static eng_local_light eng_make_local_light(uint64_t id, eng_pose pose, eng_color color,
    float intensity, float range, int32_t priority, uint64_t layers, float angle, bool shadows)
{
    eng_local_light light = {0};
    light.id = id;
    light.position = pose.position;
    light.layers = layers;
    light.range = range;
    light.angle = angle;
    light.priority = priority;
    light.shadows = shadows;
    light.color[0] = eng_linear(color.r) * intensity;
    light.color[1] = eng_linear(color.g) * intensity;
    light.color[2] = eng_linear(color.b) * intensity;
    light.energy = fmaxf(light.color[0], fmaxf(light.color[1], light.color[2]));
    if (angle > 0) {
        float rotation[16];
        eng_rotation_matrix(pose.rotation, rotation);
        light.direction = (eng_vec){-rotation[8], -rotation[9], -rotation[10]};
        const double half_angle = (double)angle * (3.14159265358979323846 / 360);
        light.outer_cos = (float)cos(half_angle);
        light.blend_scale = (float)(1 / fmax(cos(0.8 * half_angle) - cos(half_angle), 1e-10));
    }
    return light;
}

static void eng_place_local_light(uint64_t id, eng_pose pose, eng_color color, float intensity,
                                 float range, int32_t priority, uint64_t layers, float angle,
                                 bool shadows, bool spot, float volume)
{
    if (!isfinite(intensity) || intensity < 0 || !isfinite(range) || range <= 0
        || !eng_finite_vec(pose.position))
        eng_error("Local light needs a finite position, nonnegative intensity and positive range");
    if (spot && !(angle > 0 && angle < 180))
        eng_error("SpotLight outer_angle_degrees must be between zero and 180");
    if (!(volume >= 0 && volume <= 1)) eng_error("SpotLight volumetric must be between zero and one");
    if (!layers || !intensity || eng_hidden(id))
        return;
    eng_local_light light = eng_make_local_light(id, pose, color, intensity, range, priority,
                                                 layers, angle, shadows);
    light.volume = volume;
    if (!eng_local_changed && eng_local_count < eng_previous_local_count) {
        const eng_local_light *before = &eng_local_lights[eng_local_count];
        eng_local_changed = before->id != id || before->layers != layers || before->priority != priority
            || before->range != range || before->volume != volume || before->angle != angle || before->shadows != shadows
            || memcmp(&before->position, &light.position, sizeof(light.position))
            || memcmp(&before->direction, &light.direction, sizeof(light.direction))
            || memcmp(before->color, light.color, sizeof(light.color));
    }
    eng_local_lights = eng_reserve(eng_local_lights, &eng_local_capacity, eng_local_count + 1,
                                    sizeof(*eng_local_lights));
    eng_local_lights[eng_local_count++] = light;
}

static void eng_place_view(uint64_t window, uint64_t camera, eng_pose pose, eng_lens lens, eng_viewport rect, bool overlay)
{
    if (!(rect.x >= 0 && rect.y >= 0 && rect.width > 0 && rect.height > 0
          && rect.x + rect.width <= 1 && rect.y + rect.height <= 1))
        eng_error("View rectangle must be nonempty and inside the normalized Window");
    if (!(lens.fov > 0 && lens.fov < 180 && lens.near > 0 && lens.far > lens.near && isfinite(lens.far))
        || !eng_finite_vec(pose.position))
        eng_error("Camera3d needs finite parameters, 0 < fov_y_degrees < 180 and 0 < near < far");
    if (window == camera) {
        eng_target *canvas = eng_find_target(camera);
        if (canvas) canvas->has_scene = true;
    }
    eng_views = eng_reserve(eng_views, &eng_view_capacity, eng_view_count + 1, sizeof(*eng_views));
    eng_views[eng_view_count++] = (eng_view){.window = window, .camera = camera,
        .transform = pose, .lens = lens, .rect = rect, .overlay = overlay, .stale = true};
}

static int eng_view_order(const void *left, const void *right)
{
    const eng_view *a = left, *b = right;
    if (a->window != b->window)
        return (a->window > b->window) - (a->window < b->window);
    if (a->rect.order != b->rect.order)
        return (a->rect.order > b->rect.order) - (a->rect.order < b->rect.order);
    return (a->camera > b->camera) - (a->camera < b->camera);
}

static void eng_stale_views(void)
{
    for (size_t i = 0; i < eng_target_count; i++)
        eng_targets[i].scene_dirty = true;
    for (size_t i = 0; i < eng_view_count; ++i)
        eng_views[i].stale = true;
}
