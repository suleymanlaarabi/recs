// Return elevation and the two slopes of a world-space triangular facet.
// Independent phases at shared corners keep adjacent facets continuous.
vec3 waveBand(vec2 p, vec2 phase) {
    vec2 cell = floor(p), f = fract(p);
    bool lower = f.x > f.y;
    uvec2 c = uvec2(ivec2(cell));
    uvec3 h = (c.x*0x8da6b343u + c.y*0xd8163841u) +
        uvec3(0u,lower ? 0x8da6b343u : 0xd8163841u,0x65bceb84u);
    h ^= h >> 16;
    h *= 0x7feb352du;
    h ^= h >> 15;
    h *= 0x846ca68bu;
    // Two signed coefficients encode amplitude and phase. The draw shares
    // a single sine/cosine pair for every vertex and fragment in the band.
    vec3 v = (vec3(h>>16)-32768.0)*(phase.x/32768.0)
           + (vec3(h&65535u)-32768.0)*(phase.y/32768.0);
    vec2 slope = v.yz-v.xy;
    if (!lower) slope = slope.yx;
    return vec3(v.x+dot(f,slope),slope);
}

// Both bands use the same coordinates at every viewing distance.
// Only frequencies approaching the pixel footprint lose contrast.
vec3 waveField(vec2 p, vec3 wave, vec4 phase, float footprint) {
    vec2 uv = p/wave.y;
    uv += sin(mat2(0.61,0.22,-0.27,0.56)*uv + phase.xy*0.31)*0.43;
    vec3 a = waveBand(mat2(1.42,0.64,-0.83,1.93)*uv, phase.xy);
    vec3 b = waveBand(mat2(-2.01,4.23,3.54,1.36)*uv, phase.zw);
    a.yz = a.yz*mat2(1.42,0.64,-0.83,1.93);
    b.yz = b.yz*mat2(-2.01,4.23,3.54,1.36);
    return 0.73*a*(1-smoothstep(0.09,0.69,footprint))
         + 0.27*b*(1-smoothstep(0.035,0.26,footprint));
}

float displacement(vec2 p, vec2 eye, vec3 wave, vec4 phase) {
    float fade = 1-smoothstep(4,8,length(p-eye)/wave.y);
    return waveField(p,wave,phase,0).x*wave.x*fade;
}
