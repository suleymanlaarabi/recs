#version 450
#extension GL_GOOGLE_include_directive : require
#include "engine_fog.glsl"
layout(binding=12) uniform sampler2D scene_depth;
layout(binding=5,std140) uniform Beam {
    vec4 right_axis, up_axis, forward_axis, offset, axis, radiance, viewport;
};
layout(location=0) out vec4 pixel;
void main() {
    vec2 uv = (gl_FragCoord.xy - viewport.xy) * viewport.zw;
    vec3 ray = forward_axis.xyz + right_axis.xyz * (2*uv.x-1) + up_axis.xyz * (1-2*uv.y);
    float depth = texelFetch(scene_depth, ivec2(gl_FragCoord.xy), 0).r;
    float near = right_axis.w, far = up_axis.w;
    float end = near * far / mix(near, far, depth);
    vec3 v = normalize(ray), p = offset.xyz, n = axis.xyz;
    float h = dot(p,n), d = dot(v,n), r = offset.w;
    // Clip the viewing segment to the range sphere and positive half-cone.
    float b = dot(p,v), disc = b*b + r*r - dot(p,p);
    if (disc <= 0) discard;
    float lo = max(near * length(ray), -b-sqrt(disc));
    float hi = min(end * length(ray), -b+sqrt(disc));
    if (d > 0) lo = max(lo,-h/d);
    else if (d < 0) hi = min(hi,-h/d);
    else if (h <= 0) discard;
    if (hi <= lo) discard;
    float k = axis.w * axis.w;
    float A = d*d-k, B = h*d-k*b, C = h*h-k*dot(p,p);
    float D = B*B-A*C;
    if (abs(A)<1e-6) {
        if (B>0) lo=max(lo,-C/(2*B));
        else if (B<0) hi=min(hi,-C/(2*B));
        else if (C<0) discard;
    } else if (D>0) {
        float mid=-B/A, half_width=sqrt(D)/abs(A);
        if (A<0) { lo=max(lo,mid-half_width); hi=min(hi,mid+half_width); }
        else if (d>0) lo=max(lo,mid+half_width);
        else hi=min(hi,mid-half_width);
    } else if (A<0) discard;
    if (hi<=lo) discard;
    vec3 q=p+v*((lo+hi)*0.5);
    float fade=max(0,1-dot(q,q)/(r*r));
    float edge=smoothstep(axis.w, mix(axis.w,1,0.46), dot(normalize(q),n));
    vec3 light=radiance.rgb * (edge * fade * fade * (hi-lo)/r * fog_clarity(v*((lo+hi)*0.5)));
    pixel=vec4(radiance.w>0 ? pow(light,vec3(1.0/2.2)) : light,0);
}
