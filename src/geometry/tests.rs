use super::vector::*;
use super::*;

fn part(shape: Shape) -> Part {
    Part {
        shape,
        matrix: Matrix::IDENTITY,
        color: None,
        material: 0,
        occlusion: 0.,
        facets: None,
        smooth: 30f64.to_radians(),
    }
}

fn wave() -> Grid {
    let steps = [64, 64];
    Grid {
        steps,
        points: (0..=64)
            .flat_map(|u| {
                (0..=64).map(move |v| {
                    let (u, v) = (u as f64 / 64., v as f64 / 64.);
                    [u * 4., (u * 6.).sin() * 0.3 + v * v, v * 3.]
                })
            })
            .collect(),
    }
}

fn ball() -> Grid {
    use std::f64::consts::{PI, TAU};
    let steps = [32, 32];
    Grid {
        steps,
        points: (0..=32)
            .flat_map(|u| {
                (0..=32).map(move |v| {
                    let (s, c) = (PI * u as f64 / 32.).sin_cos();
                    let (z, x) = (TAU * v as f64 / 32.).sin_cos();
                    [s * x, c, s * z]
                })
            })
            .collect(),
    }
}

/// Every builder, with the closed ones first.
fn shapes() -> Vec<(&'static str, Shape, bool)> {
    let star: Vec<V2> = (0..10)
        .map(|i| {
            let (s, c) = (std::f64::consts::TAU * i as f64 / 10.).sin_cos();
            let r = if i % 2 == 0 { 1. } else { 0.5 };
            [c * r, s * r]
        })
        .collect();
    let cube = |bevel| Shape::Cube {
        half: [0.5, 1., 0.3],
        bevel,
    };
    let path = vec![[0.; 3], [1., 0.5, 0.], [2., 0., 1.], [2., 2., 1.]];
    let sweep = |section, closed, curve| Shape::Sweep {
        path: path.clone(),
        section,
        closed,
        curve,
    };
    let square = vec![[-0.1, -0.2], [0.1, -0.2], [0.1, 0.2], [-0.1, 0.2]];
    let vase = vec![[0., 0.], [0.5, 0.], [0.7, 0.6], [0.2, 1.2], [0.3, 1.5]];
    vec![
        ("cube", cube(0.), true),
        ("bevel", cube(0.1), true),
        ("cylinder", Shape::Cylinder, true),
        ("sphere", Shape::Sphere, true),
        ("cone", Shape::Cone, true),
        ("torus", Shape::Torus, true),
        ("prism", Shape::Prism, true),
        (
            "lathe",
            Shape::Lathe {
                profile: vase.clone(),
                curve: false,
            },
            true,
        ),
        (
            "vase",
            Shape::Lathe {
                profile: vase.iter().rev().copied().collect(),
                curve: true,
            },
            true,
        ),
        (
            "rim",
            Shape::Lathe {
                profile: vec![[1., 0.], [1.2, 0.], [1.2, 0.3], [1., 0.3], [1., 0.]],
                curve: false,
            },
            true,
        ),
        (
            "star",
            Shape::Extrude {
                outline: star.clone(),
                depth: 0.4,
                bevel: 0.,
                curve: false,
            },
            true,
        ),
        (
            "soft star",
            Shape::Extrude {
                outline: star.iter().rev().copied().collect(),
                depth: 0.4,
                bevel: 0.05,
                curve: false,
            },
            true,
        ),
        (
            "blob",
            Shape::Extrude {
                outline: star,
                depth: 0.4,
                bevel: 0.,
                curve: true,
            },
            true,
        ),
        ("pipe", sweep(Section::Radius(0.1), false, false), true),
        ("cable", sweep(Section::Radius(0.1), false, true), true),
        (
            "loop",
            Shape::Sweep {
                path: vec![[0.; 3], [2., 0., 0.], [2., 1., 2.], [0., 0., 2.]],
                section: Section::Radius(0.1),
                closed: true,
                curve: true,
            },
            true,
        ),
        (
            "frame",
            Shape::Sweep {
                path: vec![[0.; 3], [2., 0., 0.], [2., 1., 2.], [0., 0., 2.]],
                section: Section::Outline(square.clone()),
                closed: true,
                curve: false,
            },
            true,
        ),
        (
            "hairpin",
            sweep(Section::Outline(square), true, false),
            true,
        ),
        ("ball", Shape::Surface(ball()), true),
        (
            "tetrahedron",
            Shape::Polygons {
                points: vec![[0.; 3], [1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
                faces: vec![0, 1, 2, -1, 0, 2, 3, -1, 0, 3, 1, -1, 1, 3, 2],
                colors: Vec::new(),
            },
            true,
        ),
        ("wave", Shape::Surface(wave()), false),
        (
            "sheet",
            Shape::Polygons {
                points: vec![[0.; 3], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]],
                faces: vec![0, 1, 2, 3],
                colors: Vec::new(),
            },
            false,
        ),
    ]
}

fn matrices() -> Vec<Matrix> {
    let q = {
        let l = (0.3f64 * 0.3 + 0.5 * 0.5 + 0.1 * 0.1 + 0.8 * 0.8).sqrt();
        [0.3 / l, 0.5 / l, 0.1 / l, 0.8 / l]
    };
    vec![
        Matrix::IDENTITY,
        Matrix::pose([20., -3., 7.], q, [1.; 3]),
        Matrix::pose([0.; 3], q, [-1., 1., 1.]),
        Matrix::pose([1., 2., 3.], q, [0.01, 3., 1.]),
        Matrix::pose([0.; 3], q, [1e-3; 3]),
        Matrix::pose([0.; 3], q, [1e3, 1e3, -1e3]),
        Matrix::pose([0.; 3], q, [1., 3., 0.5]).then(&Matrix::pose([1., 0., 0.], q, [2., 1., 1.])),
    ]
}

fn levels(parts: &[Part]) -> Vec<Mesh> {
    let first = fine(parts).unwrap();
    let mut out = vec![first.mesh.clone()];
    out.extend(coarse(parts, &first.mesh).into_iter().flatten());
    out
}

fn check(name: &str, mesh: &Mesh, closed: bool, turned: usize) {
    let at = |i: u16| &mesh.vertices[i as usize];
    for v in &mesh.vertices {
        let n = v.normal.iter().map(|n| n * n).sum::<f32>().sqrt();
        assert!((n - 1.).abs() < 1e-3, "{name}: normal {:?}", v.normal);
        assert!(v.position.iter().all(|p| p.is_finite()), "{name}");
        assert_eq!(
            unpack_position(pack_position(v.position)),
            v.position,
            "{name}"
        );
    }
    let mut against = 0;
    for t in mesh.indices.chunks_exact(3) {
        let [a, b, c] = [t[0], t[1], t[2]].map(|i| at(i).position.map(f64::from));
        let n = unit(cross(sub(b, a), sub(c, a)));
        let mean = t
            .iter()
            .fold([0.; 3], |s, &i| add(s, at(i).normal.map(f64::from)));
        against += usize::from(dot(n, mean) < -1e-3);
    }
    assert!(
        against <= turned,
        "{name}: {against} of {} triangles are inside out",
        mesh.triangles()
    );
    if closed {
        let mut ids = HashMap::default();
        let mut id = |i: u16| {
            let next = ids.len() as u32;
            *ids.entry(pack_position(at(i).position)).or_insert(next)
        };
        let triangles: Vec<_> = mesh
            .indices
            .chunks_exact(3)
            .map(|t| [id(t[0]), id(t[1]), id(t[2])])
            .collect();
        // Folded surfaces can repeat a triangle, and one copy closes them.
        let edges: std::collections::HashSet<_> = triangles
            .iter()
            .flat_map(|t| (0..3).map(|k| (t[k], t[(k + 1) % 3])))
            .collect();
        assert!(
            edges.iter().all(|&(a, b)| edges.contains(&(b, a))),
            "{name} is open"
        );
    }
}

#[test]
fn every_builder_makes_sound_levels() {
    for (name, shape, closed) in shapes() {
        for (m, matrix) in matrices().into_iter().enumerate() {
            let parts = [Part {
                matrix,
                ..part(shape.clone())
            }];
            let all = levels(&parts);
            assert_eq!(all, levels(&parts), "{name} changes between runs");
            for (level, mesh) in all.iter().enumerate() {
                // Clustering can turn a sliver around, and so can a hundredfold
                // squeeze of a smooth shape. Other built levels cannot.
                let turned = match (level, m) {
                    (_, 3) => usize::MAX,
                    // The inner side of a sharp turn folds.
                    (0, _) if name != "hairpin" => 0,
                    _ => mesh.triangles() / 8,
                };
                check(&format!("{name} {m} level {level}"), mesh, closed, turned);
            }
            for pair in all.windows(2) {
                assert!(pair[1].triangles() * 4 <= pair[0].triangles() * 3);
            }
        }
    }
}

#[test]
fn round_shapes_stay_within_the_error_of_their_level() {
    for (level, _) in LEVELS.iter().enumerate() {
        for size in [0.05, 1., 40.] {
            let ball = |scale: f64, at: f64| Part {
                matrix: Matrix::pose([at, 0., 0.], [0., 0., 0., 1.], [scale; 3]),
                ..part(Shape::Sphere)
            };
            // A small ball on a large one gets fewer sides.
            let parts = [ball(size, 0.), ball(size * 0.2, size)];
            let whole = extent(&parts, 1).unwrap();
            let soup = assemble(
                &parts,
                whole,
                whole * tolerance(level),
                whole * tolerance(level),
                1,
            )
            .unwrap();
            for (t, p) in &soup.triangles {
                let (center, radius) = if *p == 0 {
                    (0., size * 0.5)
                } else {
                    (size, size * 0.1)
                };
                let corners = t.map(|i| soup.points[soup.corners[i as usize].point as usize]);
                let middle = mul(corners.iter().fold([0.; 3], |s, &p| add(s, p)), 1. / 3.);
                let miss = radius - length(sub(middle, [center, 0., 0.]));
                // Both directions of a sphere bend inside one triangle.
                assert!(miss <= 2.2 * whole * tolerance(level), "{level}: {miss}");
            }
        }
    }
}

#[test]
fn what_a_closed_part_hides_is_removed() {
    let inner = Part {
        matrix: Matrix::pose([0.; 3], [0., 0., 0., 1.], [0.2; 3]),
        ..part(Shape::Sphere)
    };
    let cube = part(Shape::Cube {
        half: [0.5; 3],
        bevel: 0.,
    });
    let hidden = fine(&[cube.clone(), inner.clone()]).unwrap();
    assert_eq!(hidden.share, [12, 0]);
    let mut out = inner;
    out.matrix = Matrix::pose([0.5, 0., 0.], [0., 0., 0., 1.], [0.2; 3]);
    let shown = fine(&[cube, out]).unwrap();
    assert!(shown.share[1] > 0);
    // Half of it, plus the ring that crosses the face.
    let alone = LEVELS[0];
    assert!(shown.share[1] < alone * alone);
}

#[test]
fn limits_and_mistakes_name_their_part() {
    let good = part(Shape::Sphere);
    let bad = |shape| match fine(&[good.clone(), part(shape)]) {
        Err(Failure::Part(1, fault)) => fault,
        other => panic!("{other:?}"),
    };
    let square = vec![[0.; 3], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]];
    let polygons = |faces: &[i32]| Shape::Polygons {
        points: square.clone(),
        faces: faces.to_vec(),
                colors: Vec::new(),
    };
    assert_eq!(bad(polygons(&[0, 1, 9])).element, Some(2));
    assert!(
        bad(polygons(&[0, 1, 2, -1, 0, 1, 3]))
            .message
            .contains("winds against")
    );
    let mut bent = square.clone();
    bent[2][2] = 0.5;
    assert!(
        bad(Shape::Polygons {
            points: bent,
            faces: vec![0, 1, 2, 3],
                colors: Vec::new(),
        })
        .message
        .contains("not flat")
    );
    let bow = vec![[0., 0.], [1., 1.], [1., 0.], [0., 1.]];
    let extrude = |outline, depth, bevel| Shape::Extrude {
        outline,
        depth,
        bevel,
        curve: false,
    };
    assert!(bad(extrude(bow, 1., 0.)).message.contains("crosses itself"));
    let unit = vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]];
    assert!(bad(extrude(unit.clone(), 0., 0.)).message.contains("depth"));
    assert!(
        bad(extrude(unit.clone(), 2., 0.6))
            .message
            .contains("bevel")
    );
    assert!(
        bad(extrude(vec![[f64::NAN; 2]; 3], 1., 0.))
            .message
            .contains("finite")
    );
    assert!(
        bad(Shape::Lathe {
            profile: vec![[-1., 0.], [1., 1.]],
            curve: false
        })
        .element
            == Some(0)
    );
    assert!(
        bad(Shape::Sweep {
            path: vec![[0.; 3]; 4],
            section: Section::Radius(1.),
            closed: false,
            curve: true
        })
        .message
        .contains("two points")
    );
    let mut flat = good.clone();
    flat.matrix = Matrix::pose([0.; 3], [0., 0., 0., 1.], [1., 0., 1.]);
    assert!(matches!(fine(&[flat]), Err(Failure::Part(0, _))));
    let many: Vec<_> = (0..8)
        .map(|i| Part {
            matrix: Matrix::pose([i as f64, 0., 0.], [0., 0., 0., 1.], [1.; 3]),
            facets: Some(64),
            ..good.clone()
        })
        .collect();
    assert!(matches!(fine(&many), Err(Failure::Triangles(share)) if share.len() == 8));
}

#[test]
fn flat_overlaps_of_two_colors_are_reported() {
    let slab = |x: f64, color| Part {
        matrix: Matrix::pose([x, 0., 0.], [0., 0., 0., 1.], [1.; 3]),
        color: Some(color),
        material: 0,
        occlusion: 0.,
        ..part(Shape::Cube {
            half: [0.5; 3],
            bevel: 0.,
        })
    };
    let found = fine(&[slab(0., [1; 3]), slab(0.5, [2; 3])])
        .unwrap()
        .overlaps;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].parts, [0, 1]);
    assert!(
        fine(&[slab(0., [1; 3]), slab(0.5, [1; 3])])
            .unwrap()
            .overlaps
            .is_empty()
    );
    assert!(
        fine(&[slab(0., [1; 3]), slab(1., [2; 3])])
            .unwrap()
            .overlaps
            .is_empty()
    );
}

#[test]
fn outlines_with_bays_are_filled_exactly() {
    let comb: Vec<V2> = (0..40)
        .map(|i| [f64::from((i + 1) / 2), if i % 4 < 2 { 0. } else { 3. }])
        .chain([[20., 5.], [0., 5.]])
        .collect();
    assert!(polygon::crossing(&comb).is_none());
    let total: f64 = polygon::triangulate(&comb)
        .iter()
        .map(|t| {
            let [a, b, c] = t.map(|i| comb[i as usize]);
            let area = cross2(sub2(b, a), sub2(c, a)) * 0.5;
            assert!(area >= 0.);
            area
        })
        .sum();
    assert!((total - polygon::area(&comb)).abs() < 1e-9);
}

#[test]
fn detail_gives_way_before_the_limit() {
    let ball = |i: usize| Part {
        matrix: Matrix::pose([i as f64 * 0.4, 0., 0.], [0., 0., 0., 1.], [1.; 3]),
        ..part(Shape::Sphere)
    };
    // A treetop: together they would need far more than the limit.
    let parts: Vec<_> = (0..8).map(ball).collect();
    let tree = fine(&parts).unwrap();
    assert!(tree.mesh.triangles() <= TRIANGLES[0]);
    let radius = extent(&parts, 1).unwrap();
    let finest = assemble(&parts, radius, radius * tolerance(0), radius * tolerance(0), 1).unwrap();
    assert!(finest.triangles.len() > TRIANGLES[0]);
}

#[test]
fn polygons_blend_the_colors_of_their_points() {
    const N: i32 = 30;
    let mut points = Vec::new();
    let mut colors = Vec::new();
    let mut faces = Vec::new();
    for z in 0..=N {
        for x in 0..=N {
            points.push([f64::from(x), 0.2 * (f64::from(x * z) * 0.05).sin(), f64::from(z)]);
            colors.push([(x * 6) as u8, 0, (z * 6) as u8]);
            if x < N && z < N {
                let a = z * (N + 1) + x;
                faces.extend([a, a + N + 1, a + 1, -1, a + 1, a + N + 1, a + N + 2, -1]);
            }
        }
    }
    let shape = |colors| part(Shape::Polygons {
        points: points.clone(),
        faces: faces.clone(),
        colors,
    });
    // An open sheet has two sides: keep it within the limit of one mesh.
    let sheet = [Part {
        smooth: std::f64::consts::PI,
        ..shape(colors.clone())
    }];
    let close = |mesh: &Mesh, error: f32| {
        for v in &mesh.vertices {
            let [r, g, b] = v.color.unwrap().map(f32::from);
            assert!((r - v.position[0] * 6.).abs() <= error && g == 0.);
            assert!((b - v.position[2] * 6.).abs() <= error);
        }
    };
    let fine = match fine(&sheet) {
        Ok(fine) => fine,
        Err(Failure::Triangles(_)) => panic!("too many triangles"),
        Err(other) => panic!("{other:?}"),
    };
    close(&fine.mesh, 1.);
    let mut levels = 0;
    for mesh in coarse(&sheet, &fine.mesh).iter().flatten() {
        levels += 1;
        close(mesh, 60.);
        // Neighbors keep one vertex per side, so no seam appears.
        let mut seen = std::collections::HashSet::new();
        for v in &mesh.vertices {
            assert!(seen.insert((v.position.map(f32::to_bits), v.normal[1] > 0.)));
        }
    }
    assert!(levels > 0);
    colors.pop();
    let message = match super::fine(&[shape(colors)]) {
        Err(Failure::Part(0, fault)) => fault.message,
        other => panic!("{other:?}"),
    };
    assert_eq!(message, "the shape has 961 points and 960 colors");
}

#[test]
fn occlusion_darkens_the_corners_of_a_mesh_only() {
    let block = |x: f64, occlusion| Part {
        color: Some([200; 3]),
        occlusion,
        matrix: Matrix::pose([x, 0., 0.], [0., 0., 0., 1.], [1.; 3]),
        ..part(Shape::Cube { half: [0.5; 3], bevel: 0. })
    };
    let tones = |parts: &[Part]| {
        let mesh = super::fine(parts).unwrap().mesh;
        let tones: Vec<_> = mesh.vertices.iter().map(|v| v.color.unwrap()[0]).collect();
        (*tones.iter().min().unwrap(), *tones.iter().max().unwrap())
    };
    assert_eq!(tones(&[block(0., 1.)]), (200, 200));
    assert_eq!(tones(&[block(0., 0.), block(1.2, 0.)]), (200, 200));
    let (dark, light) = tones(&[block(0., 1.), block(1.2, 1.)]);
    assert!(dark < 192 && light == 200, "{dark} {light}");
}
