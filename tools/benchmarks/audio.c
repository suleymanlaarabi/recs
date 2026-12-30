// clang -O3 -march=x86-64-v3 -Isrc/native/runtime tools/benchmarks/audio.c $(pkg-config --cflags --libs sdl3) -lm -pthread -o /tmp/recs-audio-probe
#include <assert.h>
#include <inttypes.h>
#include <time.h>

#include "../../src/native/runtime/audio/audio.c"
#include "../../src/native/runtime/audio/spatial.c"

const audio_clip recs_audio_clips[] = {{0, 4, 2}, {8, 4, 1}};
const int16_t recs_audio_pcm[] = {
    8192, -4096, 4096, 8192, 0, 0, 0, 0,
    8192, 4096, 16384, 2048,
};

static spatial_input scene[1001];
static const eng_pose identity = {{0, 0, 0}, {0, 0, 0, 1}, {1, 1, 1}};

static uint64_t handle(unsigned slot)
{
    return (UINT64_C(1) << 32) | slot;
}

static void read_scene(uint64_t id, spatial_input *input)
{
    *input = scene[(uint32_t)id];
}

static void test_audio(void)
{
    audio_enqueue(0);
    audio_enqueue(0);
    const float *out = audio_mix(4);
    assert(out[0] == 0.5f && out[1] == -0.25f && out[2] == 0.25f && out[3] == 0.5f);
    for (unsigned i = 0; i < AUDIO_VOICES + 1; ++i) audio_enqueue(0);
    assert(pending_count == AUDIO_VOICES && audio_rejected == 1);
    audio_mix(4);
    assert(shot_count == 0);

    // Drive the sample clock directly and inspect the scene's published targets.
    attempted = true;
    scene[0] = (spatial_input){.local = identity, .posed = true, .listener = true};
    scene[1] = (spatial_input){.local = identity, .posed = true};
    scene[2] = (spatial_input){.local = identity, .sound = {1, true, 0}, .parent = handle(1),
                                .posed = true, .source = true};
    scene[2].local.position.x = 1;
    recs_spatial_touch(handle(0), true, false);
    recs_spatial_touch(handle(2), true, false);
    assert(recs_spatial_sync(read_scene) == 1 && published_count == 1);
    assert(published[0].left == 0 && published[0].right == 1);
    const uint64_t start = published[0].start, initial_revision = published[0].revision;
    assert(recs_spatial_sync(read_scene) == 0);

    scene[1].local.position.x = -11;
    recs_spatial_touch(handle(1), false, false);
    assert(recs_spatial_sync(read_scene) == 1 && published[0].right == 0);
    assert(fabsf(published[0].left - 20.f / 29) < 1e-6f);
    scene[1].local.position.x = 40;
    recs_spatial_touch(handle(1), false, false);
    assert(recs_spatial_sync(read_scene) == 1 && published_count == 0);
    audio_mix(6);

    scene[2].parent = 0;
    recs_spatial_touch(handle(2), false, false);
    assert(recs_spatial_sync(read_scene) == 1 && published_count == 1);
    assert(published[0].start == start && published[0].revision == initial_revision);
    audio_set_targets(published, published_count);
    out = audio_mix(1);
    assert(out[0] == 0 && fabsf(out[1] - .5f / AUDIO_RAMP) < 1e-7f);
    audio_mix(AUDIO_RAMP - 1);

    scene[2].sound.gain_db = -6;
    recs_spatial_touch(handle(2), false, false);
    assert(recs_spatial_sync(read_scene) == 1 && published[0].revision == initial_revision);
    scene[2] = (spatial_input){0};
    recs_spatial_touch(handle(2), false, true);
    assert(recs_spatial_sync(read_scene) == 0 && published_count == 0);
    audio_set_targets(published, published_count);
    out = audio_mix(AUDIO_RAMP + 1);
    assert(out[1] > 0 && out[AUDIO_RAMP * 2 + 1] == 0);

    for (unsigned i = 1; i <= 65; ++i) {
        scene[i] = (spatial_input){.local = identity, .sound = {1, true, -24},
                                    .posed = true, .source = true};
        recs_spatial_touch(handle(i), true, false);
    }
    assert(recs_spatial_sync(read_scene) == 65 && published_count == AUDIO_VOICES);
    assert(published[63].entity == handle(64));
    scene[65].sound.gain_db = -20;
    recs_spatial_touch(handle(65), false, false);
    assert(recs_spatial_sync(read_scene) == 1 && published[0].entity == handle(65));

    scene[65].sound.loop = false;
    const uint64_t revision = published[0].revision;
    recs_spatial_touch(handle(65), false, false);
    assert(recs_spatial_sync(read_scene) == 1 && published[0].revision != revision);
    audio_mix(4);
    assert(recs_spatial_sync(read_scene) == 0 && published[0].entity == handle(1));
}

static uint64_t ns(void)
{
    struct timespec time;
    clock_gettime(CLOCK_MONOTONIC, &time);
    return (uint64_t)time.tv_sec * 1000000000 + time.tv_nsec;
}

static int compare(const void *left, const void *right)
{
    const uint64_t a = *(const uint64_t *)left, b = *(const uint64_t *)right;
    return (a > b) - (a < b);
}

static void measure(const char *label, unsigned voices, bool moving)
{
    enum { BLOCKS = 10000 };
    static uint64_t times[BLOCKS];
    audio_set_targets(published, voices);
    audio_mix(AUDIO_BLOCK);
    audio_target targets[AUDIO_VOICES];
    memcpy(targets, published, voices * sizeof(*targets));
    for (unsigned i = 0; i < BLOCKS; ++i) {
        if (moving) {
            for (unsigned j = 0; j < voices; ++j)
                targets[j].left = published[j].left * (i % 2 ? .99f : 1);
            audio_set_targets(targets, voices);
        }
        uint64_t before = ns();
        audio_mix(AUDIO_BLOCK);
        times[i] = ns() - before;
    }
    qsort(times, BLOCKS, sizeof(*times), compare);
    printf("%s (%u spatial voices): P99 %" PRIu64 " ns / 256 frames\n",
           label, voices, times[BLOCKS * 99 / 100 - 1]);
}

int main(void)
{
    test_audio();
    for (unsigned i = 1; i <= 1000; ++i) {
        scene[i] = (spatial_input){.local = identity, .sound = {1, true, -24},
                                    .posed = true, .source = true};
        scene[i].local.position.x = i <= 20 ? i : 100 + i;
        recs_spatial_touch(handle(i), true, false);
    }
    assert(recs_spatial_sync(read_scene) == 1000 && published_count == 20);
    assert(recs_spatial_sync(read_scene) == 0);
    measure("Fixed listener", 20, false);
    measure("Silent scene", 0, false);
    scene[0].local.position.z += 1;
    recs_spatial_touch(handle(0), false, false);
    assert(recs_spatial_sync(read_scene) == 1000 && published_count == 20);
    measure("Moving listener", 20, true);
    recs_spatial_shutdown();
}
