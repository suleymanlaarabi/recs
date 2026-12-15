#version 450
layout(location = 0) in vec4 model_x;
layout(location = 1) in vec4 model_y;
layout(location = 2) in vec4 model_z;
layout(location = 3) in vec4 model_w;
layout(location = 4) in vec4 color;
layout(location = 0) flat out vec3 lit_color;
layout(set = 1, binding = 0, std140) uniform View {
    mat4 projection_view;
    vec4 light_direction;
    vec4 light_color;
    vec4 background;
};

const vec2 corners[6] = vec2[](vec2(-1, -1), vec2(1, -1), vec2(1, 1),
                               vec2(-1, -1), vec2(1, 1), vec2(-1, 1));
const vec3 axes[6] = vec3[](vec3(1, 0, 0), vec3(-1, 0, 0), vec3(0, 1, 0),
                            vec3(0, -1, 0), vec3(0, 0, 1), vec3(0, 0, -1));

void main() {
    if (background.w > 0) {
        vec2 point = vec2((gl_VertexIndex << 1) & 2, gl_VertexIndex & 2);
        gl_Position = vec4(point * 2 - 1, 1, 1);
        lit_color = background.rgb;
        return;
    }

    int face = gl_VertexIndex / 6;
    vec3 n = axes[face];
    vec3 a = axes[(face + 2) % 6];
    vec3 b = cross(n, a);
    vec2 uv = corners[gl_VertexIndex % 6];
    vec3 p = (n + a * uv.x + b * uv.y) * 0.5;
    mat4 model = mat4(model_x, model_y, model_z, model_w);
    gl_Position = projection_view * model * vec4(p, 1);
    vec3 normal = normalize(mat3(model) * n);
    float diffuse = max(dot(normal, light_direction.xyz), 0);
    lit_color = color.rgb * (vec3(light_direction.w) + light_color.rgb * diffuse);
}
