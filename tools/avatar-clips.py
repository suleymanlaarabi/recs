#!/usr/bin/env python3
"""Export the motions of the `characters` library from an mz2 checkout.

    python3 tools/avatar-clips.py ../mz2 assets/characters/motions

mz2 has no clip for carrying, chairs, swimming and so on. A `.ranim` stores the
accumulated rotation of every bone, so those combine the legs of one motion with
the arms of another, or turn a limb around X (negative swings it forward).
"""
import math, struct, subprocess, sys, tempfile
from pathlib import Path

BONES, FRAME = 52, 53 * 8
TORSO, L_LEG, L_ARM, R_LEG, R_ARM = range(0, 6), range(6, 10), range(10, 29), range(29, 33), range(33, 52)
LEGS, ARMS = [0, *L_LEG, *R_LEG], [*L_ARM, *R_ARM]
# Bones 12 and 35 are the elbows, 7 and 30 the knees.
FOREARMS = [*range(12, 29), *range(35, 52)]
# Puts the hips of a seated avatar at the hip joint of a `Figure`.
CHAIR = -0.135


def read(path):
    data = path.read_bytes()
    count, duration = struct.unpack('<If', data[8:16])
    frames = []
    for k in range(count):
        row = struct.unpack_from('<208hf', data, 16 + k * FRAME)
        frames.append(([[v / 32767 for v in row[4 * b:4 * b + 4]] for b in range(BONES)], row[208]))
    return duration, frames


def write(path, duration, frames):
    out, before = bytearray(struct.pack('<4sIIf', b'RANM', 1, len(frames), duration)), None
    for pose, lift in frames:
        turned = []
        for b, q in enumerate(pose):
            size = math.sqrt(sum(v * v for v in q))
            if before and sum(x * y for x, y in zip(q, before[b])) < 0:
                size = -size
            turned.append([v / size for v in q])
        before = turned
        out += struct.pack('<208hfi', *(round(v * 32767) for q in turned for v in q), lift, 0)
    path.write_bytes(out)


def sample(clip, u):
    """Pose at the fraction `u` of a clip."""
    _, frames = clip
    at = u * (len(frames) - 1)
    k = min(int(at), len(frames) - 2)
    (a, la), (b, lb) = frames[k], frames[k + 1]
    t, pose = at - k, []
    for p, q in zip(a, b):
        s = -1 if sum(x * y for x, y in zip(p, q)) < 0 else 1
        pose.append([x + (s * y - x) * t for x, y in zip(p, q)])
    return pose, la + (lb - la) * t


def turn(pose, bones, degrees):
    s, c = math.sin(math.radians(degrees) / 2), math.cos(math.radians(degrees) / 2)
    for b in bones:
        x, y, z, w = pose[b]
        pose[b] = [c * x + s * w, c * y - s * z, c * z + s * y, c * w - s * x]


def ease(t):
    t = min(1, max(0, t))
    return t * t * (3 - 2 * t)


def main(mz2, target):
    target.mkdir(parents=True, exist_ok=True)

    def export(name, motion):
        path = target / f'{name}.ranim'
        subprocess.run([mz2 / 'target/tool/mz2', 'export', 'motion', motion, path.resolve()], cwd=mz2, check=True)
        return read(path)

    idle = export('idle', 'kawaii-idle-01')
    export('talk', 'kawaii-idle-05')
    walk = export('walk', 'studio-239')
    run = export('run', 'studio-208')
    export('wave', 'studio-237')
    with tempfile.TemporaryDirectory() as scratch:
        def source(motion):
            path = Path(scratch) / f'{motion}.ranim'
            subprocess.run([mz2 / 'target/tool/mz2', 'export', 'motion', motion, path], cwd=mz2, check=True)
            return read(path)
        chair, hold = source('studio-184'), source('studio-263')

    def bake(name, duration, legs, arms, edit=lambda pose, u: None, lift=0, cycles=1):
        """Legs and arms repeat `cycles` times. `edit` then changes the pose at `u`."""
        count, frames = max(2, round(duration * 30) + 1), []
        for k in range(count):
            u = k / (count - 1)
            v = 1 if k == count - 1 else u * cycles % 1
            low, height = sample(legs, v)
            pose = sample(arms, v)[0]
            for b in LEGS:
                pose[b] = low[b]
            edit(pose, u)
            frames.append((pose, height + lift))
        write(target / f'{name}.ranim', duration, frames)

    def breathing(pose, u):
        turn(pose, [2, 3, *ARMS], 1.2 * math.sin(2 * math.pi * u))

    def eat(pose, u):
        bite = 0.5 - 0.5 * math.cos(2 * math.pi * u)
        turn(pose, R_ARM, -38 - 14 * bite)
        turn(pose, range(35, 52), -45 - 45 * bite)
        turn(pose, [5], 8 * (1 - bite))

    def cheer(pose, u):
        turn(pose, ARMS, -95 - 60 * (0.5 - 0.5 * math.cos(2 * math.pi * u)))

    def reach(pose, u):
        turn(pose, R_ARM, -62 - 5 * math.sin(2 * math.pi * u))
        turn(pose, range(35, 52), -12)

    def kick(pose, u):
        back, out = ease(u / 0.25) * (1 - ease((u - 0.25) / 0.2)), ease((u - 0.25) / 0.2) * (1 - ease((u - 0.55) / 0.45))
        turn(pose, R_LEG, 28 * back - 62 * out)
        turn(pose, range(30, 33), 55 * back)
        turn(pose, L_ARM, -30 * out)
        turn(pose, R_ARM, 25 * out)

    def shoot(pose, u):
        turn(pose, ARMS, -138)
        turn(pose, FOREARMS, -18)

    def dribble(pose, u):
        turn(pose, R_ARM, -28)
        turn(pose, range(35, 52), -42 + 22 * math.cos(4 * math.pi * u))

    def swim(pose, u):
        for limb, side in ((L_ARM, 1), (R_ARM, -1)):
            turn(pose, limb, 360 * u + 90 * side)
        for limb, side in ((L_LEG, 1), (R_LEG, -1)):
            turn(pose, limb, 14 * side * math.sin(6 * math.pi * u))
        turn(pose, [5], -50)

    def lounge(pose, u):
        turn(pose, [*TORSO, *ARMS], -58)
        turn(pose, [*L_LEG, *R_LEG], -88)
        breathing(pose, u)

    bake('sit', idle[0], chair, idle, lift=CHAIR)
    bake('eat', 2.25, chair, idle, eat, lift=CHAIR)
    bake('cheer', 1, chair, idle, cheer, lift=CHAIR)
    bake('carry', 3, idle, hold, breathing)
    bake('carry-walk', walk[0], walk, hold)
    bake('reach', 2, idle, idle, reach)
    bake('kick', 0.75, idle, idle, kick)
    bake('shoot', 2, idle, idle, shoot)
    bake('dribble', 1, run, run, dribble)
    bake('swim', 1.3, idle, idle, swim)
    bake('lounge', 4, idle, idle, lounge)


if len(sys.argv) != 3:
    sys.exit(__doc__)
main(Path(sys.argv[1]).resolve(), Path(sys.argv[2]))
