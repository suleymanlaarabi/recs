words: scene, Cube, Sphere, Cylinder, Cone, Torus, Spatial, position, rotation, scale, color, level, room, building, decor, house
# Building a scene

```ecs
const WOOD: Color = #8a5a3c;
const CREAM: Color = #f3e6cb;
prefab Table : Spatial {
    for x in [-1, 1] { for z in [-1, 1] { Cube { position: {x * 0.6, 0.35, z * 0.35} scale: {0.08, 0.7, 0.08} color: WOOD } } }
    top : Cube { position: {0, 0.74, 0} scale: {1.5, 0.08, 1} color: CREAM }
}
hall : Spatial {
    for i in 0..3 { Table { position: {i * 2.5 - 2.5, 0, 0} } }
    lamp : Sphere { position: {0, 3, 0} scale: 0.3 color: #ffe8b0 PointLight: {range: 8} Bloom: {intensity: 0.6} }
}
sun : Spatial { DirectionalLight: {ambient: 0.4, shadows: true} rotation: {-50deg, 30deg, 0} }
```

- One unit is a metre, +Y is up, a camera looks towards -Z. Primitives are 1 wide and centred: half of the height is under `position`.
- **Two faces never share a plane.** A top overhangs its base or sits inside it by 1 cm on all sides, and starts where the base ends. A label or a stripe stands 5 mm proud.
- A part differs in lightness from what it rests on. Every interior has a `PointLight`.
- What moves, glows or is clicked alone is an entity. An object of many fixed parts is a `mesh`.
