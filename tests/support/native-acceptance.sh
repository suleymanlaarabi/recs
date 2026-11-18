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
