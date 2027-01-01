// Appended to a temporary copy of main.ecs by tools/recs-perf.py.
mut bench_step: u32 = 0;
mut bench_shots: u32 = 0;
mut bench_displaced: u32 = 0;
mut bench_frames: Buffer<f64> = [];

system BenchTally in Physics after EndPhysics {
    for tile: Block, at: Transform3d {
        let d = at.position - tile.origin;
        if !tile.counted && dot(d, d) > 1 {
            tile.counted = true;
            bench_displaced += 1u32;
        }
    }
}

system BenchShots in Physics after BenchTally {
    bench_step += 1u32;
    if bench_step == 20u32 || bench_step == 35u32 || bench_step == 50u32 {
        let x: f32 = if bench_step == 20u32 { 0.0 } else if bench_step == 35u32 { -4.0 } else { 4.0 };
        spawn Ball(at: {x, 0.5, 6}, speed: {0, 0, -BALL_SPEED}) {};
        bench_shots += 1u32;
    }
}

system BenchFrames {
    if bench_step >= 20u32 {
        bench_frames.push(time.delta.seconds() * 1000.0);
    }
    if bench_step >= 180u32 { stop; }
}

system BenchReport in Shutdown {
    println("bench-result {bench_step} {bench_shots} {bench_displaced} {BLOCK_COUNT}");
    mut i: u32 = 0;
    while i < bench_frames.count {
        println("bench-frame {bench_frames[i]}");
        i += 1u32;
    }
}
