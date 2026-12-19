#version 450
struct Quad { vec4 rect, radius, border, fill, stroke, uv; uvec4 meta; };
layout(set=0,binding=0,std430) readonly buffer Items { Quad items[]; };
layout(set=1,binding=0) uniform View { vec2 viewport; uint first; };
layout(location=0) flat out uint index;
layout(location=1) out vec2 pos;
void main(){
    index=first+gl_InstanceIndex;
    Quad q=items[index];
    vec2 p=vec2((gl_VertexIndex==1 || gl_VertexIndex>=4)?1:0,
                (gl_VertexIndex==2 || gl_VertexIndex==3 || gl_VertexIndex==5)?1:0);
    float extra=uintBitsToFloat(q.meta.z)*2;
    pos=q.rect.xy+p*q.rect.zw+(2*p-1)*extra;
    gl_Position=vec4((pos/viewport*2-1)*vec2(1,-1),0,1);
}
