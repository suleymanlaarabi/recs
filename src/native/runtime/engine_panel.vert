#version 450
layout(binding=3,std140) uniform View { mat4 projection_view; };
layout(binding=4,std140) uniform Panel { vec4 center, right, down; };
layout(location=0) out vec2 uv;
void main() {
    int i = gl_VertexIndex;
    uv = vec2(i==1 || i==4 || i==5, i==2 || i==3 || i==5);
    vec3 world = center.xyz + (uv.x-0.5)*right.xyz + (uv.y-0.5)*down.xyz;
    gl_Position = projection_view * vec4(world,1);
    gl_Position.z += 0.000001*gl_Position.w;
}
