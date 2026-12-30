#version 450
struct Quad { vec4 rect, radius, border, fill, stroke, uv; uvec4 meta; };
layout(binding=12) uniform sampler2D atlas;
layout(binding=0,std430) readonly buffer Items { Quad items[]; };
layout(location=0) flat in uint index;
layout(location=1) in vec2 pos;
layout(location=0) out vec4 color;
float distanceToBox(vec4 rect, vec4 radii){
    vec2 p=pos-rect.xy, d=rect.zw-p;
    // A single large radius may cross the centre of an asymmetric box.
    // Use distances from its own adjacent edges, not the nearest edges.
    if(max(p.x,p.y)<radii.x)return length(p-radii.x)-radii.x;
    if(max(d.x,p.y)<radii.y)return length(vec2(d.x,p.y)-radii.y)-radii.y;
    if(max(d.x,d.y)<radii.z)return length(d-radii.z)-radii.z;
    if(max(p.x,d.y)<radii.w)return length(vec2(p.x,d.y)-radii.w)-radii.w;
    return -min(min(p.x,p.y),min(d.x,d.y));
}
float inner(Quad q){
    vec4 b=q.border;
    vec4 rect=q.rect+vec4(b.wx,-b.w-b.y,-b.x-b.z);
    if(min(rect.z,rect.w)<=0)return 0;
    return clamp(0.5-distanceToBox(rect,max(vec4(0),q.radius-max(b,b.wxyz))),0,1);
}
void main(){
    Quad q=items[index];
    float mask=1;
    for(uint i=q.meta.x;i!=0;){
        Quad clip=items[i-1];
        mask*=inner(clip);i=clip.meta.x;
    }
    if(mask==0)discard;
    if(q.meta.y==1){
        vec2 uv=q.uv.xy+q.uv.zw*(pos-q.rect.xy)/q.rect.zw;
        color=texture(atlas,uv)*q.fill;
    }else if(q.uv.y>0){
        // A ring: `fill` over the share `uv.x`, clockwise from the top, `stroke` over the rest.
        vec2 p=pos-q.rect.xy-q.rect.zw*0.5;
        float r=(min(q.rect.z,q.rect.w)-q.uv.y)*0.5;
        float band=clamp(0.5+q.uv.y*0.5-abs(length(p)-r),0,1);
        float turn=atan(-p.x,p.y)+3.14159265;
        float part=q.uv.x>=1?1:clamp((q.uv.x*6.2831853-turn)*r+0.5,0,1);
        if(q.uv.x<=0)part=0;
        color=mix(q.stroke,q.fill,part)*band;
    }else{
        float d=distanceToBox(q.rect,q.radius);
        float blur=uintBitsToFloat(q.meta.z);
        if(blur>0)color=q.fill*smoothstep(-1.5,1.5,-d/blur);
        else {
            float outer=clamp(0.5-d,0,1);
            float inside=min(outer,inner(q));
            color=q.fill*inside+q.stroke*(outer-inside);
        }
    }
    color*=mask;
    if(q.meta.w!=0 && color.a>0){
        vec3 c=color.rgb/color.a;
        color.rgb=color.a*mix(12.92*c,1.055*pow(c,vec3(1./2.4))-.055,greaterThan(c,vec3(.0031308)));
    }
}
