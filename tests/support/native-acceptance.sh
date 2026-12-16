#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/../.."
[[ $(uname -sm) == 'Linux x86_64' ]]
[[ $(gcc -dumpfullversion) == '16.2.1' ]]
gcc --version | sed -n '1p'
ld --version | sed -n '1p'
getconf GNU_LIBC_VERSION
rustc --version

scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
flags=(-std=c11 -march=x86-64 -mtune=generic -fno-fast-math
       -ffp-contract=off -fexcess-precision=standard -fno-math-errno)

gcc "${flags[@]}" -O3 -c tests/support/native-toolchain.c -o "$scratch/smoke.o"
gcc "$scratch/smoke.o" -lm -o "$scratch/smoke"
"$scratch/smoke"

export CARGO_TARGET_DIR="$scratch/target"
cargo build --release --locked --offline
cargo test --release --locked --offline --all-targets
recs="$CARGO_TARGET_DIR/release/recs"
host=examples/native-host.ecs

PATH= "$recs" build "$host" --emit=c -o "$scratch/host.c"
for level in -O0 -O3; do
    "$recs" build "$host" "$level" -o "$scratch/host"
    "$recs" build "$host" "$level" --emit=obj -o "$scratch/host.o"
    gcc "$scratch/host.o" -lm -o "$scratch/from-object"
    gcc "${flags[@]}" "$level" -c "$scratch/host.c" -o "$scratch/from-c.o"
    gcc "$scratch/from-c.o" -lm -o "$scratch/from-c"
    for ticks in 0 5; do
        options=(--ticks "$ticks" --tick-period 8ms)
        "$recs" run "$host" "$level" "${options[@]}" > "$scratch/expected"
        for artifact in host from-object from-c; do
            "$scratch/$artifact" "${options[@]}" > "$scratch/actual"
            cmp "$scratch/expected" "$scratch/actual"
        done
    done
done

# Recompile a standalone translation unit that combines typed pairs,
# archetype migration, indexed cleanup, and compatible live borrows.
cat > "$scratch/pairs.ecs" <<'EOF'
struct Data(x: i32 = 1, y: i32 = 2)
relation Link(weight: i32 = 3)
prefab Seed { (Link, target) }
first : Seed {}
target { Data }
mut total = 0;
fn both(x: &mut i32, y: &mut i32) { x = 4; y = 5; }
system Queue in Startup {
    let next = spawn Seed {};
    next.add(Data);
    first.add((Link, next));
    despawn target;
}
system Read in Startup after Queue {
    for p: (Link, as to) {
        if let data = to[Data] {
            both(&mut data.x, &mut data.y);
            total += p.weight + data.x + data.y;
        }
    }
    if total != 12 { total = total / (total - total); }
}
EOF
PATH= "$recs" build "$scratch/pairs.ecs" --emit=c -o "$scratch/pairs.c"
for level in -O0 -O3; do
    "$recs" build "$scratch/pairs.ecs" "$level" -o "$scratch/pairs"
    gcc "${flags[@]}" "$level" "$scratch/pairs.c" -lm -o "$scratch/pairs-from-c"
    "$recs" run "$scratch/pairs.ecs" "$level" --ticks 0
    "$scratch/pairs" --ticks 0
    "$scratch/pairs-from-c" --ticks 0
done

# Reuse the differential fixtures, including their precise expected faults.
# A non-PIE executable gives ASan a fixed shadow mapping on Linux.
mkdir "$scratch/sanitize"
export RECS_ACCEPTANCE_GCC
RECS_ACCEPTANCE_GCC=$(command -v gcc)
cat > "$scratch/sanitize/gcc" <<'SH'
#!/bin/sh
exec "$RECS_ACCEPTANCE_GCC" -g -no-pie \
    -fsanitize=address,undefined,float-cast-overflow \
    -fno-sanitize-recover=all "$@"
SH
chmod +x "$scratch/sanitize/gcc"
PATH="$scratch/sanitize:$PATH" \
    ASAN_OPTIONS=detect_leaks=1:halt_on_error=1 \
    UBSAN_OPTIONS=halt_on_error=1 \
    cargo test --release --locked --offline --lib native::tests::
