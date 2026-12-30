// Prelude of one precompiled engine variant. The program object defines
// `eng_scene`, which carries the runtime configuration below.
#include <errno.h>
#include <float.h>
#include <limits.h>
#include <math.h>
#include <signal.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/select.h>
#include <time.h>
#include <unistd.h>

#define RECS_API __attribute__((visibility("hidden")))
RECS_API __attribute__((cold, noreturn)) void recs_fail(
    const char *code, const char *location, const char *message);
RECS_API uint64_t recs_now(void);

// Features fixed by the program. Bloom and compact motion change storage
// layouts and select the archive variant instead.
#define ENG_EFFECTS ((unsigned)eng_scene.effects)
#define ENG_INPUT ((unsigned)eng_scene.input)
#define ENG_HIERARCHY (eng_scene.hierarchy)
#define ENG_ANCHORS (eng_scene.anchors)
#define ENG_SCENE_INDEX (eng_scene.scene_index)
#define UI_CONTROL ((eng_scene.ui & 1u) != 0)
#define UI_WIDGETS ((eng_scene.ui & 2u) != 0)
#define UI_RESULTS ((eng_scene.ui & 4u) != 0)
#define UI_ROWS ((eng_scene.ui & 8u) != 0)
#define UI_EDIT ((eng_scene.ui & 16u) != 0)
#define UI_ATK ((eng_scene.ui & 32u) != 0)
#define UI_TEXT ((eng_scene.ui & 64u) != 0)
#define UI_IMAGE ((eng_scene.ui & 128u) != 0)
#define UI_ICON ((eng_scene.ui & 256u) != 0)
#define UI_STACK ((eng_scene.ui & 512u) != 0)
#define UI_WRAP ((eng_scene.ui & 1024u) != 0)
#define UI_ABSOLUTE ((eng_scene.ui & 2048u) != 0)
#define UI_HOVER_ENTER ((eng_scene.ui & 4096u) != 0)
#define UI_HOVER_LEAVE ((eng_scene.ui & 8192u) != 0)
