#version 450
layout(location = 0) flat in vec3 lit_color;
layout(location = 0) out vec4 pixel;
layout(set = 3, binding = 0, std140) uniform Output {
    vec4 output_options;
};

void main() {
    vec3 color = clamp(lit_color, vec3(0), vec3(1));
    if (output_options.x > 0) {
        color = mix(1.055 * pow(color, vec3(1.0 / 2.4)) - 0.055,
                    color * 12.92, lessThanEqual(color, vec3(0.0031308)));
    }
    pixel = vec4(color, 1);
}
