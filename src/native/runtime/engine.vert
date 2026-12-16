#version 450
layout(location = 0) in vec4 model_x;
layout(location = 1) in vec4 model_y;
layout(location = 2) in vec4 model_z;
layout(location = 3) in vec4 model_w;
layout(location = 4) in vec4 color;
layout(location = 5) in vec3 position;
layout(location = 6) in vec3 surface_normal;
layout(location = 0) out vec3 lit_color;
layout(set = 1, binding = 0, std140) uniform View {
    mat4 projection_view;
    vec4 light_direction;
    vec4 light_color;
    vec4 background;
};

void main() {
    if (background.w > 0) {
        vec2 point = vec2((gl_VertexIndex << 1) & 2, gl_VertexIndex & 2);
        gl_Position = vec4(point * 2 - 1, 1, 1);
        lit_color = background.rgb;
        return;
    }

    mat4 model = mat4(model_x, model_y, model_z, model_w);
    gl_Position = projection_view * model * vec4(position, 1);
    // TRS has orthogonal basis columns. Apply inverse scale to the normal.
    vec3 x = model_x.xyz, y = model_y.xyz, z = model_z.xyz;
    vec3 inverse_squared = 1.0 / vec3(dot(x, x), dot(y, y), dot(z, z));
    vec3 normal = normalize(mat3(x, y, z) * (surface_normal * inverse_squared));
    float diffuse = max(dot(normal, light_direction.xyz), 0);
    lit_color = color.rgb * (vec3(light_direction.w) + light_color.rgb * diffuse);
}
