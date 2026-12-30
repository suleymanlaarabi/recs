// Shared by playback and spatial sound.
#ifndef RECS_AUDIO_H
#define RECS_AUDIO_H

#include <stdbool.h>
#include <stdint.h>

enum { AUDIO_VOICES = 64, AUDIO_BLOCK = 256, AUDIO_RAMP = 240 };

typedef struct { uint32_t offset, frames, channels; } audio_clip;
extern const audio_clip recs_audio_clips[];

typedef struct {
    uint64_t entity, start, revision;
    uint32_t clip;
    bool loop;
    float left, right;
} audio_target;

uint64_t recs_audio_clock(void);
void recs_audio_snapshot(const audio_target *targets, unsigned count);

#endif
