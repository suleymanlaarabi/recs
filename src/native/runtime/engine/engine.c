// One variant of the engine, compiled as a single unit. The build sets:
//   ENG_BLOOM_LAYOUT  rows that carry bloom
//   ENG_COMPACT       compact motion storage
//   ENG_UI            interface, which needs Pango and ATK
// Every other feature is runtime configuration in `eng_scene`, see unit.h.
//
// The order matters: each file uses the ones above it.
#define _POSIX_C_SOURCE 200809L
#define RECS_SPLIT_ENGINE
#include "unit.h"

// Shared with the program.
#include "math.c"
#include "api.c"
#if ENG_UI
#include "ui/api.c"
#endif

// GPU layer and shaders.
#include <SDL3/SDL.h>
#include <float.h>
#ifdef __wasm__
#include "gpu_web.c"
#include "generated/engine_shaders_web.inc"
#else
#include "gpu.c"
#include "generated/engine_shaders.inc"
#endif
#if ENG_UI
#include "generated/ui_shaders.inc"
#endif

// Simulation side: windows, input and what the scene places.
#include "state.c"
#include "packet.c"
#include "script.c"
#include "window.c"
#include "color.c"
#include "pose.h"
#include "nodes.c"
#include "glide.c"
#include "placement.c"
#include "materials.c"
#include "rows.c"
#include "text.c"
#include "lighting.c"
#include "styles.c"
#include "propagation.c"
#include "views.c"

// Rendering.
#include "pipelines.c"
#include "upload.c"
#include "culling.c"
#include "draw.c"
#include "panels.c"
#include "avatars.c"
#include "simplify.c"
#include "dynamic.c"
#include "effect_state.c"
#include "light_tiles.c"
#include "shadows.c"
#include "atmosphere.c"
#include "effects.c"
#include "cache.c"
#include "surfaces.c"
#include "post.c"

// Interface.
#if ENG_UI
#include "ui/ui.c"
#include "ui/input.c"
#include "ui/widgets.c"
#include "ui/editor.c"
#include "control.c"
#include "ui/rows.c"
#include "ui/access.c"
#include "generated/ui_icons.inc"
#include "ui/gpu.c"
#endif

// Frames.
#include "targets.c"
#include "device.c"
#include "frame.c"
#include "replay.c"
#include "capture.c"
