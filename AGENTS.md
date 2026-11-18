# Project rules

## Language and documentation

- Always write code, identifiers, comments, diagnostics, tests, and project documentation in English. Use short examples, simple sentences, and scannable lists.
- The RFC describes the final language. Every feature it presents must have defined syntax and behavior. Resolve design alternatives and semantic questions before adding them. Keep version splits and speculative extensions out of the specification.
- The roadmap describes the complete implementation in four phases. Keep language guarantees separate from implementation status.

## Design

- Consider ergonomics, ease of learning and use, and performance together. Prefer simple and predictable rules that avoid implicit work, allocation, and traversal. Explain tradeoffs briefly.
- Consider concrete uses, diagnostic quality, and costs at small and large scales. Reflect the chosen contract in the RFC and its validation in the roadmap. Distinguish legitimate work from repeated execution caused by a loop.

## Code and performance

- Question and review existing code at any level of complexity. For every change, addition, or fix, consider whether it exposes a deeper problem. When justified, review and refactor the affected code to improve reuse, performance, readability, modularity, or how responsibilities are divided.
- Treat every RECS executable as a closed world for types. Resolve component, tag and relation identities, layouts, lifecycle operations, hook routes and fixed dependencies during AOT compilation. Emit constants, typed operations and direct calls wherever the compiler knows the target. Use internal IDs only where they serve an actual lookup or dispatch. Never require a component registry, runtime type registration, reflection, or a lookup of a known type's size, alignment or behavior in the execution path.
- Apply this rule from the first native implementation. Lower assignments, component access, `spawn`, `add`, `remove` and `despawn` to code specialized on the facts available. Bind copy, move, drop, hook and notification work during lowering and omit work proved unnecessary. Preserve observable order, errors and effects. Use the facts valid at execution or publication, including preceding commands.
- Keep dynamic work proportional to the world data actually touched. Resolve liveness, presence, active state and other facts only where needed. Precompute known table layouts and transitions, bind new table and transition plans once, and reuse them. Resolve query columns and invariant predicates outside row loops. Use contiguous typed kernels for known data and share kernels with bound column parameters to control code size.
- Omit runtime services and their state when program effects prove they are unused. Keep compiler tables, diagnostics and any explicitly designed tooling interface out of the normal execution path.
- Inspect generated C and release machine code from GCC, including helper bodies, before accepting a generated path. Use Clang-generated LLVM IR as an optional inspection aid. Account for branches, calls, lookups, copies and allocations that remain. Compare with equivalent direct native code on matched workloads and measure compile time and binary size when adding variants.
- Lay out hot data around what each pass reads together. Favor contiguous tables, typed IDs, and slices. Avoid pointer chasing, per-item allocation, and redundant copies.
- Account for branches, cache misses, repeated scans, and allocations on hot paths. Keep diagnostics and formatting in cold paths. Prepare shared data once when several passes use it.
- Reuse logic and representations that enforce the same invariant. Keep types explicit and indexed access direct. Check the cost of each abstraction used in a hot loop.
- Measure optimization proposals in release builds with reproducible inputs and matched workloads. Check cycles, branch misses, and cache misses when counters are available. Distinguish measured results from expectations and preserve readability and language guarantees.

## Tests

- Keep the suite small. Each test must protect an explicit contract or a concrete regression. Group related cases and assert a specific observable result.
- Use real examples and high-risk boundaries. Check diagnostic codes and source locations. Avoid duplicate tests and full snapshots of internal structures.
