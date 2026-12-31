// Smooth waves from four directions. A slow warp bends the crests, so that
// the sum never shows a grid. Returns elevation in [-1, 1] and both slopes.
// `phase` holds one angle per wave. Only the vertices use it: the pixels of water
// read the tile of engine/ripples.c.
vec3 waveField(vec2 p, vec3 wave, vec4 phase, float footprint) {
    vec2 uv = p * (1.7/wave.y);
    uv += 0.55*sin(uv.yx*0.61 + phase.xy*vec2(1,-1));
    const vec4 kx = vec4(1.31,-0.74,2.63,-2.17), ky = vec4(0.58,1.62,-1.49,-2.91);
    // Waves narrower than a few pixels fade out instead of shimmering.
    vec4 weight = vec4(0.40,0.31,0.17,0.12)
        * (1-smoothstep(vec4(0.22,0.18,0.10,0.08),vec4(0.75,0.62,0.36,0.28),vec4(footprint)));
    vec4 angle = kx*uv.x + ky*uv.y + phase;
    vec4 s = weight*cos(angle);
    return vec3(dot(weight,sin(angle)),dot(s,kx),dot(s,ky));
}

float displacement(vec2 p, vec2 eye, vec3 wave, vec4 phase) {
    float fade = 1-smoothstep(4,8,length(p-eye)/wave.y);
    return waveField(p,wave,phase,0).x*wave.x*fade;
}
