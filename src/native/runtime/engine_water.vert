#version 450
#extension GL_GOOGLE_include_directive : require
#include "engine_waves.glsl"
layout(binding=3, std140) uniform View {
    mat4 projection_view;
    vec4 sun, sunlight, background, ambient_sky;
};
layout(binding=4, std140) uniform Surface {
    vec4 center, axis_x, axis_z, eye, waves, shallow, deep, foam, phase;
    uvec4 grid;
};
layout(location=0) out vec3 lit_color;
layout(location=1) out vec3 world_position;
layout(location=2) out vec3 world_normal;
layout(location=3) flat out uvec2 mesh_layers;
layout(location=4) flat out vec4 shallow_color;
layout(location=5) flat out vec4 foam_color;
layout(location=6) flat out vec4 camera;
layout(location=8) flat out vec4 light;
layout(location=9) flat out vec3 energy;
layout(location=10) flat out vec3 sea;
layout(location=11) flat out vec3 sky;
layout(location=7) flat out vec4 wave_phase;

// A snapped dense patch follows the view. Outer rows stretch to the edge.
float coordinate(float i, float n, vec4 axis) {
    float extent = length(axis.xyz);
    if (extent <= n * waves.y * 0.18) return i/n - 0.5;
    float step_size = waves.y * 0.16;
    float focus = round(dot(eye.xyz - center.xyz, axis.xyz) / (extent * step_size));
    float d = i - n*0.5;
    if (i == 0 || i == n) return sign(d)*0.5;
    float base = clamp(focus * step_size / extent, -0.5, 0.5);
    return clamp(base + d*step_size/extent,-0.5,0.5);
}
void main() {
    vec2 ij = vec2(gl_VertexIndex/2, gl_InstanceIndex + gl_VertexIndex%2);
    vec2 offset = vec2(coordinate(ij.x, grid.x, axis_x),coordinate(ij.y, grid.y, axis_z));
    vec3 p = center.xyz + offset.x*axis_x.xyz + offset.y*axis_z.xyz;
    p.y += displacement(p.xz,eye.xz,waves.xyz,phase);
    gl_Position = projection_view * vec4(p,1);
    world_position = p;
    world_normal = vec3(0,1,0);
    mesh_layers = grid.zw;
    lit_color = deep.rgb;
    shallow_color = shallow;
    foam_color = foam;
    camera = eye;

    light = sun;
    energy = sunlight.xyz;
    sea = waves.xyz;
    sky = ambient_sky.rgb;
    wave_phase = phase;
}
