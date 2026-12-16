#version 450
layout(location = 0) out vec4 pixel;
layout(set = 2, binding = 0) uniform sampler2D source;
#if COMPOSE
layout(set = 2, binding = 1) uniform sampler2D blurred_glow;
#endif
layout(set = 3, binding = 0, std140) uniform Output {
    vec4 target; // Inverse width and height, pixel origin.
    vec4 filter_options; // Pixel step x/y, encode.
};

void main() {
    vec2 uv = (gl_FragCoord.xy - target.zw) * target.xy;
    vec2 step_size = filter_options.xy;
#if COMPOSE
    vec3 glow = texture(blurred_glow, uv).rgb;
    // Compress the halo in linear light while preserving its hue.
    glow /= 1 + max(glow.r, max(glow.g, glow.b));
    vec3 color = clamp(texture(source, uv).rgb + glow, 0, 1);
    if (filter_options.z > 0)
        color = mix(1.055 * pow(color, vec3(1.0 / 2.4)) - 0.055,
                    color * 12.92, lessThanEqual(color, vec3(0.0031308)));
#elif BLUR
    // Each bilinear fetch combines two adjacent taps of a 13-tap Gaussian.
    vec2 inner = step_size * 1.440286, middle = step_size * 3.363547, outer = step_size * 5.293178;
    vec3 color = 0.161003 * texture(source, uv).rgb;
    color += 0.265537 * (texture(source, uv + inner).rgb + texture(source, uv - inner).rgb);
    color += 0.123134 * (texture(source, uv + middle).rgb + texture(source, uv - middle).rgb);
    color += 0.030827 * (texture(source, uv + outer).rgb + texture(source, uv - outer).rgb);
#else
    vec3 color = 0.25 * (
        texture(source, uv + step_size * vec2(-1, -1)).rgb +
        texture(source, uv + step_size * vec2(1, -1)).rgb +
        texture(source, uv + step_size * vec2(-1, 1)).rgb +
        texture(source, uv + step_size * vec2(1, 1)).rgb);
#endif
    pixel = vec4(color, 1);
}
