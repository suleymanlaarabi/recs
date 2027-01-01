// Sound playback on an SDL stream.
#include "audio.h"
#include <SDL3/SDL.h>
#include <stdatomic.h>
#include <stdio.h>
#include <string.h>

extern const int16_t recs_audio_pcm[];

typedef struct {
    audio_target target;
    float left, right;
    unsigned ramp;
} audio_voice;

static SDL_AudioStream *stream;
static bool attempted, initialized;
static _Atomic uint64_t clock_frames;
static uint32_t pending[AUDIO_VOICES];
static unsigned pending_count;
static uint64_t audio_rejected;
static audio_voice shots[AUDIO_VOICES];
static unsigned shot_count;

typedef struct {
    audio_voice voices[AUDIO_VOICES];
    float release[2 * AUDIO_RAMP];
    unsigned count, release_frames;
    audio_target targets[AUDIO_VOICES];
    unsigned target_count;
    bool changed;
} audio_spatial;

static audio_spatial spatial_storage;
static audio_spatial *spatial;
static float samples[2 * AUDIO_BLOCK];

uint64_t recs_audio_clock(void)
{
    return atomic_load_explicit(&clock_frames, memory_order_relaxed);
}

static bool audio_mix_voice(audio_voice *voice, float *output, unsigned frames,
                            uint64_t now, bool positional)
{
    const audio_target *target = &voice->target;
    const audio_clip clip = recs_audio_clips[target->clip];
    const int16_t *pcm = recs_audio_pcm + clip.offset;
    uint64_t phase = now - target->start;
    if (target->loop) phase %= clip.frames;
    float left = voice->left, right = voice->right;
    unsigned ramp = voice->ramp;
    const float dl = ramp ? (target->left - left) / ramp : 0;
    const float dr = ramp ? (target->right - right) / ramp : 0;
    for (unsigned i = 0; i < frames; ++i) {
        if (phase == clip.frames) {
            if (!target->loop) return false;
            phase = 0;
        }
        if (ramp) {
            left += dl;
            right += dr;
            if (!--ramp) {
                left = target->left;
                right = target->right;
            }
        }
        const int16_t *frame = pcm + phase++ * clip.channels;
        float a = frame[0] * (1.0f / 32768);
        float b = frame[clip.channels - 1] * (1.0f / 32768);
        if (positional) a = b = (a + b) * 0.5f;
        output[2 * i] += a * left;
        output[2 * i + 1] += b * right;
    }
    voice->left = left;
    voice->right = right;
    voice->ramp = ramp;
    return target->loop || phase < clip.frames;
}

static bool same_start(const audio_target *a, const audio_target *b)
{
    return a->entity == b->entity && a->start == b->start &&
           a->revision == b->revision;
}

static void audio_apply_snapshot(audio_spatial *state, uint64_t now)
{
    audio_voice next[AUDIO_VOICES];
    unsigned count = 0;
    for (unsigned i = 0; i < state->target_count; ++i) {
        const audio_target target = state->targets[i];
        if (!target.loop && now - target.start >= recs_audio_clips[target.clip].frames)
            continue;
        audio_voice voice = {.target = target, .ramp = AUDIO_RAMP};
        for (unsigned j = 0; j < state->count; ++j) {
            audio_voice *old = &state->voices[j];
            if (!same_start(&old->target, &target)) continue;
            voice = *old;
            if (voice.target.left != target.left || voice.target.right != target.right)
                voice.ramp = AUDIO_RAMP;
            voice.target = target;
            old->target.entity = 0;
            break;
        }
        next[count++] = voice;
    }
    for (unsigned i = 0; i < state->count; ++i) {
        audio_voice voice = state->voices[i];
        if (!voice.target.entity || (!voice.left && !voice.right)) continue;
        voice.target.left = voice.target.right = 0;
        voice.ramp = AUDIO_RAMP;
        audio_mix_voice(&voice, state->release, AUDIO_RAMP, now, true);
        state->release_frames = AUDIO_RAMP;
    }
    memcpy(state->voices, next, count * sizeof(*next));
    state->count = count;
    state->changed = false;
}

static const float *audio_mix(unsigned frames)
{
    const uint64_t now = recs_audio_clock();
    for (unsigned i = 0; i < pending_count; ++i) {
        shots[shot_count++] = (audio_voice){
            .target = {.start = now, .clip = pending[i], .left = 1, .right = 1},
            .left = 1, .right = 1,
        };
    }
    pending_count = 0;
    memset(samples, 0, frames * 2 * sizeof(*samples));
    unsigned live = 0;
    for (unsigned i = 0; i < shot_count; ++i)
        if (audio_mix_voice(&shots[i], samples, frames, now, false))
            shots[live++] = shots[i];
    shot_count = live;

    if (spatial) {
        if (spatial->changed) audio_apply_snapshot(spatial, now);
        live = 0;
        for (unsigned i = 0; i < spatial->count; ++i)
            if (audio_mix_voice(&spatial->voices[i], samples, frames, now, true))
                spatial->voices[live++] = spatial->voices[i];
        spatial->count = live;
        unsigned release = frames < spatial->release_frames ? frames : spatial->release_frames;
        for (unsigned i = 0; i < 2 * release; ++i)
            samples[i] += spatial->release[i];
        if (release) {
            spatial->release_frames -= release;
            memmove(spatial->release, spatial->release + 2 * release,
                    2 * spatial->release_frames * sizeof(float));
            memset(spatial->release + 2 * spatial->release_frames, 0,
                   2 * release * sizeof(float));
        }
    }
    for (unsigned i = 0; i < 2 * frames; ++i) {
        if (samples[i] > 1) samples[i] = 1;
        if (samples[i] < -1) samples[i] = -1;
    }
    atomic_store_explicit(&clock_frames, now + frames, memory_order_relaxed);
    return samples;
}

static void SDLCALL audio_callback(void *user, SDL_AudioStream *output, int additional, int total)
{
    (void)user;
    (void)total;
    while (additional > 0) {
        const int stride = 2 * sizeof(float);
        unsigned frames = (unsigned)(additional - 1) / stride + 1;
        if (frames > AUDIO_BLOCK) frames = AUDIO_BLOCK;
        const float *block = audio_mix(frames);
        if (!SDL_PutAudioStreamData(output, block, frames * stride)) return;
        additional -= frames * stride;
    }
}

static bool audio_open(void)
{
    if (attempted) return stream != NULL;
    attempted = true;
    const SDL_AudioSpec format = {.format = SDL_AUDIO_F32, .channels = 2, .freq = 48000};
    initialized = SDL_InitSubSystem(SDL_INIT_AUDIO);
    if (initialized) {
        stream = SDL_OpenAudioDeviceStream(SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK, &format, audio_callback, NULL);
        if (stream && SDL_ResumeAudioStreamDevice(stream)) return true;
    }
    fprintf(stderr, "RECS audio unavailable: %s\n", SDL_GetError());
    if (stream) SDL_DestroyAudioStream(stream);
    stream = NULL;
    return false;
}

static void audio_enqueue(uint32_t clip)
{
    if (pending_count + shot_count == AUDIO_VOICES) ++audio_rejected;
    else pending[pending_count++] = clip;
}

// Opening the device takes several milliseconds: it belongs to the loading, not
// to the frame of the first sound.
void recs_audio_start(void)
{
    audio_open();
}

void recs_audio_play(uint32_t clip)
{
    if (!audio_open()) return;
    SDL_LockAudioStream(stream);
    audio_enqueue(clip);
    SDL_UnlockAudioStream(stream);
}

static void audio_set_targets(const audio_target *targets, unsigned count)
{
    spatial = &spatial_storage;
    memcpy(spatial->targets, targets, count * sizeof(*targets));
    spatial->target_count = count;
    spatial->changed = true;
}

void recs_audio_snapshot(const audio_target *targets, unsigned count)
{
    if (!audio_open()) return;
    SDL_LockAudioStream(stream);
    audio_set_targets(targets, count);
    SDL_UnlockAudioStream(stream);
}

uint64_t recs_audio_shutdown(void)
{
    if (stream) SDL_DestroyAudioStream(stream);
    if (initialized) SDL_QuitSubSystem(SDL_INIT_AUDIO);
    return audio_rejected;
}
