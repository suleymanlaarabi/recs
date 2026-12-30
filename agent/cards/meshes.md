words: mesh, Lathe, Extrude, Sweep, Surface, Polygons, bevel, model, shape, vehicle, car, tree, tool, furniture
# One object of many parts: `mesh`

```ecs
mesh Lamp(const arms: u32 = 3) {
    Lathe { profile: [{0, 0}, {0.3, 0}, {0.06, 0.12}, {0.05, 1.2}, {0, 1.2}] color: #394150 }
    for i in 0..arms {
        Spatial { rotation: rotation_euler(0, i as f32 * 360deg / arms as f32, 0)
            Sweep { path: [{0, 1.15, 0}, {0.3, 1.3, 0}, {0.5, 1.1, 0}] radius: 0.025 curve: true color: #394150 }
            Sphere { position: {0.5, 1.02, 0} scale: 0.18 color: #ffe8b0 }
        }
    }
}
mesh Sign { Extrude { outline: [{0, 0}, {1, 0}, {1.2, 0.2}, {1, 0.4}, {0, 0.4}] depth: 0.05 bevel: 0.01 color: #d1495b } }
street : Spatial { Lamp(arms: 4) {} Sign { position: {0.1, 0.6, 0.1} } }
```

- `Lathe`: radius, height, turned around Y. `facets: 8` is the number of sides of a round part. `Extrude`: outline in XY, centred on Z. `Sweep`: a tube along a path. `Cube` takes `bevel`.
- Parts overlap by 1 cm to join. Two colors never share a plane.
- Look at it with the tool `mesh`. Limits: 4,096 triangles and 1,024 parts. Variants by color are free, by parameter they are new meshes.
- A moving part is another mesh, in a prefab with the fixed one.
