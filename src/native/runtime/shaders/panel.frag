#version 450
layout(binding=12) uniform sampler2D canvas;
layout(location=0) in vec2 uv;
layout(location=0) out vec4 pixel;
#if GLOW
layout(location=1) out vec4 emission;
#endif
void main() {
    pixel = texture(canvas,uv);
#if GLOW
    emission = vec4(0);
#endif
}
