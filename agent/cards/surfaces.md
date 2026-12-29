words: surface, Material, material, texture, rock, snow, grass, metal, noise, fbm, look
# Materials: `surface`

```ecs
surface Rock(tint: Color = #707680, moss: f32 = 0.4) {
    let grain = fbm(p, 2);
    let top = smoothstep(0.5, 0.7, p.normal.y * moss + 0.2 * grain + 0.3);
    return Material { color: lerp(tint * (1 + 0.4 * grain), #4c6a34, top), bump: 0.12 * grain, roughness: 0.8 };
}
surface Lava { let c = cells(p, 1); return Material { color: #30120c, glow: smoothstep(0.1, 0, c) * 2 }; }
hill : Sphere { Rock: {moss: 0.8} scale: {6, 3, 6} }
pool : Cube { Lava position: {5, 0, 0} scale: {3, 0.2, 3} }
```

- A surface is a component: systems can write its fields.
- `p` has `position local normal color distance time uv`. `Material` has `color bump roughness metallic glow sparkle toon rim`.
- `noise(p, size)`, `fbm(p, size)`, `cells(p, size)`: the size of the pattern in metres. `bump` stays under a tenth of it.
- Two `fbm` over the whole screen cost 2 ms on a small GPU.
