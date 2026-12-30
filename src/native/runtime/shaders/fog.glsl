// The fog of the view. Its density is zero without one.
layout(binding=7,std140) uniform Fog {
    vec4 fog_color;    // Linear color and density at the base.
    vec4 fog_shape;    // Base height, inverse height of the falloff, encode.
    vec4 fog_eye, fog_right, fog_up, fog_forward, fog_viewport;
};

// The share of light that crosses the fog from a point to the eye.
float fog_clarity(vec3 ray) {
    float k = ray.y*fog_shape.y;
    float mean = abs(k) < 1e-3 ? 1-0.5*k : (1-exp(-clamp(k,-30,30)))/k;
    float base = exp(clamp((fog_shape.x-fog_eye.y)*fog_shape.y,-30,30));
    return exp(-fog_color.w*base*mean*length(ray));
}
vec3 fogged(vec3 color, vec3 position) {
    return mix(fog_color.rgb, color, fog_clarity(position-fog_eye.xyz));
}
