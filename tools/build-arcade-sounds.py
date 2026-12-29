"""Write the sounds of `scenes/libs/arcade`: synthesized, so free of any license."""
import math
import random
import struct
import wave
from pathlib import Path

RATE = 22050
OUT = Path(__file__).parent.parent / "scenes/libs/arcade/sounds"


def shape(kind, phase):
    phase %= 1.0
    if kind == "square":
        return 0.6 if phase < 0.5 else -0.6
    if kind == "pulse":
        return 0.6 if phase < 0.25 else -0.6
    if kind == "saw":
        return 0.7 * (2 * phase - 1)
    if kind == "triangle":
        return 4 * abs(phase - 0.5) - 1
    return math.sin(2 * math.pi * phase)


def tone(out, start, length, f0, f1=None, kind="sine", gain=0.5, attack=0.004, power=2.0):
    """A note that slides from f0 to f1 and dies out."""
    f1, phase = f1 or f0, 0.0
    first, count = int(start * RATE), int(length * RATE)
    out.extend([0.0] * (first + count - len(out)))
    for i in range(count):
        x = i / count
        phase += f0 * (f1 / f0) ** x / RATE
        out[first + i] += shape(kind, phase) * gain * min(1, i / RATE / attack) * (1 - x) ** power


def noise(out, start, length, low, high=None, gain=0.6, power=2.0, seed=1):
    """Filtered noise: the cutoff slides from `low` to `high`."""
    source, high, a, b = random.Random(seed), high or low, 0.0, 0.0
    first, count = int(start * RATE), int(length * RATE)
    out.extend([0.0] * (first + count - len(out)))
    for i in range(count):
        x = i / count
        k = 1 - math.exp(-2 * math.pi * low * (high / low) ** x / RATE)
        a += k * (source.uniform(-1, 1) - a)
        b += k * (a - b)
        out[first + i] += b * gain * min(1, i / 60) * (1 - x) ** power * 2


def save(name, data, peak=0.7):
    top = max(map(abs, data)) or 1
    frames = b"".join(struct.pack("<h", int(32767 * peak * math.tanh(1.3 * v / top) / math.tanh(1.3))) for v in data)
    with wave.open(str(OUT / f"{name}.wav"), "wb") as file:
        file.setnchannels(1)
        file.setsampwidth(2)
        file.setframerate(RATE)
        file.writeframes(frames)


def effects():
    def make(name, peak=0.7):
        data = []
        yield data
        save(name, data, peak)

    for d in make("coin"):
        tone(d, 0, 0.09, 988, kind="square", gain=0.4, power=0.6)
        tone(d, 0.08, 0.3, 1319, kind="square", gain=0.4)
        tone(d, 0.08, 0.3, 2637, gain=0.2)
    for d in make("pickup"):
        for i, f in enumerate([660, 880, 1320]):
            tone(d, i * 0.045, 0.16, f, gain=0.5)
    for d in make("power"):
        for i, f in enumerate([392, 523, 659, 784, 1047]):
            tone(d, i * 0.06, 0.22, f, kind="triangle", gain=0.5)
            tone(d, i * 0.06, 0.22, f * 2, gain=0.15)
    for d in make("shoot", 0.5):
        tone(d, 0, 0.14, 1100, 180, kind="pulse", gain=0.5)
        noise(d, 0, 0.06, 6000, 1500, gain=0.4)
    for d in make("hit"):
        tone(d, 0, 0.12, 320, 90, kind="triangle", gain=0.8)
        noise(d, 0, 0.09, 4000, 800, gain=0.7, seed=2)
    for d in make("hurt"):
        tone(d, 0, 0.32, 420, 110, kind="saw", gain=0.5, power=1.2)
        noise(d, 0, 0.12, 2500, 500, gain=0.5, seed=3)
    for d in make("explosion", 0.85):
        noise(d, 0, 0.9, 3200, 120, gain=1.0, power=2.4, seed=4)
        tone(d, 0, 0.6, 130, 34, gain=0.9)
    for d in make("jump", 0.5):
        tone(d, 0, 0.18, 260, 620, kind="triangle", gain=0.6, power=1.2)
    for d in make("bounce", 0.6):
        tone(d, 0, 0.1, 520, 380, kind="triangle", gain=0.7)
    for d in make("place"):
        tone(d, 0, 0.1, 190, 120, gain=0.9)
        noise(d, 0, 0.05, 2200, gain=0.5, seed=5)
    for d in make("click", 0.4):
        tone(d, 0, 0.04, 1500, 900, kind="triangle", gain=0.6)
    for d in make("alarm", 0.5):
        for i in range(3):
            tone(d, i * 0.17, 0.15, 740, kind="square", gain=0.4, power=0.5)
    for d in make("win"):
        for i, f in enumerate([523, 659, 784, 1047]):
            last = i == 3
            tone(d, i * 0.12, 0.7 if last else 0.2, f, kind="square", gain=0.3)
            tone(d, i * 0.12, 0.7 if last else 0.2, f / 2, kind="triangle", gain=0.4)
            if last:
                tone(d, i * 0.12, 0.7, 784, kind="triangle", gain=0.3)
    for d in make("lose"):
        for i, f in enumerate([392, 370, 349, 262]):
            tone(d, i * 0.17, 0.8 if i == 3 else 0.22, f, f * 0.97, kind="triangle", gain=0.6, power=1.4)


def song(name, beat, chords, lead, drums, peak):
    """A loop: bass, broken chords, a melody and drums, on sixteenths."""
    step, data = beat / 4, []
    for bar, (root, third, fifth) in enumerate(chords):
        hz = lambda note: 440 * 2 ** ((note - 69) / 12)
        for s in range(16):
            at = (bar * 16 + s) * step
            if s in ((0, 3, 6, 8, 11, 14) if drums else (0, 8)):
                tone(data, at, step * (2.4 if drums else 7), hz(root - 24), kind="triangle", gain=0.5, power=1.2)
            if drums or s % 2 == 0:
                note = [root, third, fifth, root + 12][(s if drums else s // 2) % 4]
                tone(data, at, step * 2, hz(note), kind="pulse" if drums else "sine", gain=0.1 if drums else 0.24)
            note = lead[(bar * 16 + s) % len(lead)]
            if note:
                tone(data, at, step * 4, hz(note), kind="square" if drums else "triangle", gain=0.17, attack=0.01, power=1.3)
            if drums:
                if s % 8 == 0:
                    tone(data, at, 0.13, 150, 45, gain=0.9)
                if s % 8 == 4:
                    noise(data, at, 0.12, 5000, 1800, gain=0.45, seed=bar * 16 + s)
                if s % 2 == 0:
                    noise(data, at, 0.03, 9000, gain=0.22, seed=s)
    # The tail of the last notes sounds under the first ones: no gap in the loop.
    end = int(len(chords) * 16 * step * RATE)
    for i, value in enumerate(data[end:]):
        data[i] += value
    save(name, data[:end], peak)


def music():
    _ = None
    am, f, c, g = (57, 60, 64), (53, 57, 60), (48, 52, 55), (55, 59, 62)
    song("music_action", 60 / 138, [am, f, c, g, am, f, g, am],
         [76, _, _, 76, _, 74, 72, _, 74, _, _, 72, _, 69, _, _, 72, _, _, 72, _, 74, 76, _, 72, _, _, 69, _, _, _, _,
          79, _, _, 79, _, 76, 74, _, 76, _, _, 74, _, 72, _, _, 74, _, 71, _, 67, _, 71, _, 74, _, _, _, _, _, _, _], True, 0.42)
    em, dm = (52, 55, 59), (50, 53, 57)
    song("music_calm", 60 / 92, [c, em, f, g, am, em, dm, g],
         [76, _, _, _, _, _, 79, _, _, _, _, _, 74, _, _, _, 71, _, _, _, _, _, 74, _, _, _, _, _, _, _, _, _,
          72, _, _, _, _, _, 76, _, _, _, _, _, 69, _, _, _, 67, _, _, _, _, _, 71, _, _, _, _, _, _, _, _, _], False, 0.36)


OUT.mkdir(parents=True, exist_ok=True)
effects()
music()
