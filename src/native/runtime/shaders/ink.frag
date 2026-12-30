#version 450
// Ink contour of an avatar, as in the studio of mz2.
layout(binding = 12) uniform sampler2D atlas;
layout(location = 0) in vec2 uv;
layout(location = 4) in vec2 strand;
layout(location = 8) flat in uint flags;
layout(location = 9) flat in vec4 hair;
layout(location = 10) flat in vec4 tips;
layout(location = 11) flat in vec4 ink;
layout(binding = 5, std140) uniform Output {
    vec4 output_options;
    vec4 light_direction;
    vec4 light_color;
};
layout(location = 0) out vec4 pixel;
#if GLOW
layout(location = 1) out vec3 glow_pixel;
#endif

void main() {
    vec3 color = texture(atlas, uv).rgb;
    if ((flags & 8u) != 0)
        color = mix(hair.rgb, tips.rgb, strand.x >= 1.5 ? clamp(strand.y * 2 - 1, 0, 1) * tips.w : 0);
    color = (hair.w == 3 ? vec3(1) : color * 0.5) * ink.rgb;
    color *= min(light_direction.w + light_color.rgb, vec3(1));
#if GLOW
    glow_pixel = vec3(0);
#else
    if (output_options.x > 0)
        color = mix(1.055 * pow(color, vec3(1.0 / 2.4)) - 0.055,
                    color * 12.92, lessThanEqual(color, vec3(0.0031308)));
#endif
    pixel = vec4(color, 1);
}
