words: DirectionalLight, PointLight, SpotLight, Bloom, Fog, ContactShadow, night, light, lamp, sky, weather, rain, snow, dark, day
# Light and weather

```ecs
sun : Spatial {
    DirectionalLight: {intensity: 0.9, ambient: 0.35, shadows: true, ambient_sky: #a9c7ff, ambient_ground: #7a6a55}
    ContactShadow rotation: {-50deg, 30deg, 0}
}
lamp : Sphere { position: {0, 3, 0} scale: 0.25 color: #ffd9a0 PointLight: {color: #ffd9a0, range: 7} Bloom: {intensity: 0.8} }
spot : Spatial { SpotLight: {range: 12, outer_angle_degrees: 40, shadows: true, volumetric: 0.4} position: {4, 5, 0} rotation: {-90deg, 0, 0} }
mist : Spatial { Fog: {color: #9fb4c8, density: 0.02, height: 4} }
snow : ParticleVolume { scale: {40, 20, 40} follow_view: true count: 9000 velocity: {0.6, -1.5, 0} turbulence: 0.6 size: 0.045 }
system Dim { if key_pressed(Key.N) { if let l = sun[DirectionalLight] { l.intensity = 0.1; l.ambient = 0.12; } } }
```

- Lights shine along their -Z: turn the entity. Keep `ambient` under 0.5, or shapes look flat.
- Budget per view: 256 local lights, shadows from one `DirectionalLight` and two `SpotLight`.
- `Bloom` makes a mesh glow without lighting others: add a `PointLight`.
