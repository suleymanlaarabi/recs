// Appended to a temporary copy of main.ecs by tools/recs-perf.py.
mut bench_step: u32 = 0;
mut bench_frames: Buffer<f64> = [];

system BenchShots in Physics after Tally {
    bench_step += 1u32;
    if bench_step == 20u32 || bench_step == 35u32 || bench_step == 50u32 {
        let x: f32 = if bench_step == 20u32 { 0.0 } else if bench_step == 35u32 { -4.0 } else { 4.0 };
        spawn Ball(at: {x, 0.5, 6}, speed: {0, 0, -BALL_SPEED}) {};
        shots += 1u32;
    }
}

system BenchFrames {
    if bench_step >= 20u32 {
        bench_frames.push(time.delta.seconds() * 1000.0);
    }
    if bench_step >= 180u32 { stop; }
}

system BenchReport in Shutdown {
    println("bench-result {bench_step} {shots} {score} {BLOCK_COUNT}");
    mut i: u32 = 0;
    while i < bench_frames.count {
        println("bench-frame {bench_frames[i]}");
        i += 1u32;
    }
}
