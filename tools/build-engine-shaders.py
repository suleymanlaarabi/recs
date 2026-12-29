"""Regenerate the shaders embedded in the native compiler: SPIR-V for Vulkan and
WGSL for WebGPU, from the same sources. WGSL needs `naga` (cargo install
naga-cli) and spirv-opt."""
import pathlib
import re
import concurrent.futures
import os
import struct
import subprocess
import tempfile


def compile(output, source, *flags, **defines):
    subprocess.run(
        ["glslangValidator", "-V", *flags, *(f"-D{k}={v}" for k, v in defines.items()),
         source, "-o", output],
        check=True,
        cwd=ROOT,
    )
    subprocess.run(["spirv-val", output], check=True)


# Bindings of the WGSL modules, read by engine_gpu_web.c.
READ, WRITE, UNIFORM, FILTERED, FETCHED, INTEGER, DEPTH, SAMPLER, COMPARISON = range(9)
CONSTANTS, SAMPLERS = 31, 32
# Images that shaders read texel by texel: their formats cannot be filtered.
UNFILTERED = {"depth", "depths", "scene_depth", "cell_depth"}


def patch_spirv(path):
    """Number samplers after images, and allow reads of write-only buffers."""
    words = list(struct.unpack(f"<{path.stat().st_size // 4}I", path.read_bytes()))
    out, at, samplers, pointers, variables, names = words[:5], 5, set(), {}, {}, {}
    instructions = []
    while at < len(words):
        size = words[at] >> 16
        instructions.append(words[at:at + size])
        at += size
    for word in instructions:
        op = word[0] & 0xffff
        if op == 26:
            samplers.add(word[1])
        elif op == 32:
            pointers[word[1]] = word[3]
        elif op == 59:
            variables[word[2]] = word[1]
    for word in instructions:
        op = word[0] & 0xffff
        if (op == 71 and word[2] == 25) or (op == 72 and word[3] == 25):
            continue
        if op == 71 and word[2] == 33 and pointers.get(variables.get(word[1])) in samplers:
            word[3] += SAMPLERS
        out += word
    path.write_bytes(struct.pack(f"<{len(out)}I", *out))


def wgsl(folder, source, **defines):
    spirv, text = folder / "web.spv", folder / "web.wgsl"
    compile(spirv, source, WEB=1, **defines)
    # naga cannot follow a shadow map through a parameter, so inline first.
    subprocess.run(["spirv-opt", "--inline-entry-points-exhaustive", "--eliminate-dead-functions",
                    "--split-combined-image-sampler", spirv, "-o", spirv],
                   check=True, stderr=subprocess.DEVNULL)
    patch_spirv(spirv)
    result = subprocess.run([os.environ.get("NAGA", "naga"), "--keep-coordinate-space", spirv, text],
                            capture_output=True, text=True)
    if result.returncode:
        raise SystemExit(f"{source} {defines}: {result.stdout}{result.stderr}")
    # Draw constants travel in a uniform buffer.
    code = re.sub(r"var<(immediate|push_constant)>", f"@group(0) @binding({CONSTANTS}) var<uniform>", text.read_text())
    code = "diagnostic(off, derivative_uniformity);\n" + code
    bindings = []
    for binding, space, name, kind in re.findall(
            r"@group\(0\) @binding\((\d+)\)\s*var(<[^>]*>)?\s*(\w+): ([^;]+);", code):
        if space:
            use = UNIFORM if "uniform" in space else WRITE if "write" in space else READ
        elif kind.startswith("sampler"):
            use = COMPARISON if "comparison" in kind else SAMPLER
        else:
            use = (DEPTH if "depth" in kind else INTEGER if "u32" in kind
                   else FETCHED if name.rstrip("_") in UNFILTERED else FILTERED)
        bindings.append(int(binding) | use << 8)
    return code, sorted(bindings)


def emit_web(lines, folder, module, source, **defines):
    """The binding count, the bindings, the length of the text and the text."""
    code, bindings = wgsl(folder, source, **defines)
    data = code.encode()
    data += b"\0" * (4 - len(data) % 4)
    words = [len(bindings), *bindings, len(code.encode()), *struct.unpack(f"<{len(data) // 4}I", data)]
    lines.append(f"static const uint32_t {module}[] = {{")
    lines.extend("    " + ", ".join(f"0x{word:08x}" for word in words[i:i + 8]) + "," for i in range(0, len(words), 8))
    lines.extend(["};", ""])


def emit(lines, folder, module, source, **defines):
    # The compiler runs in parallel. `finish` keeps the order of the calls.
    lines.append((module, source, defines))


def finish(lines, web):
    def build(item):
        out = []
        if isinstance(item, str):
            return [item]
        module, source, defines = item
        with tempfile.TemporaryDirectory() as temporary:
            (emit_web if web else emit_vulkan)(out, pathlib.Path(temporary), module, source, **defines)
        return out
    with concurrent.futures.ThreadPoolExecutor() as pool:
        return [line for part in pool.map(build, lines) for line in part]


def emit_vulkan(lines, folder, module, source, **defines):
    output = folder / "shader.spv"
    compile(output, source, "-Os", **defines)
    words = [f"0x{word:08x}" for (word,) in struct.iter_unpack("<I", output.read_bytes())]
    lines.append(f"static const uint32_t {module}[] = {{")
    lines.extend("    " + ", ".join(words[i:i + 8]) + "," for i in range(0, len(words), 8))
    lines.extend(["};", ""])


ROOT = pathlib.Path(__file__).resolve().parent.parent / "src/native/runtime"
lines = ["/* Generated by build-engine-shaders.py. */"]
with tempfile.TemporaryDirectory() as temporary:
    folder = pathlib.Path(temporary)
    lines.append("/* shader 6 2 cache */")
    emit(lines, folder, "eng_hiz_comp", "engine_hiz.comp")
    emit(lines, folder, "eng_clusters_comp", "engine_clusters.comp")
    emit(lines, folder, "eng_cull_comp", "engine_cull.comp")
    emit(lines, folder, "eng_placements_comp", "engine_placements.comp")
    emit(lines, folder, "eng_cache_vert", "engine.vert", CACHE=1, ITEM_BLOOM=1)
    emit(lines, folder, "eng_cache_frag", "engine_cache.frag")
    emit(lines, folder, "eng_box_cache_vert", "engine.vert", CACHE=1, ITEM_BLOOM=1, BOX=1)
    emit(lines, folder, "eng_box_cache_frag", "engine_cache.frag", BOX=1)
    for mask in range(4):
        lines.append(f"/* shader {6 | mask} 2 cache */")
        emit(lines, folder, f"eng_relight_{mask}", "engine.frag", RELIGHT=1,
             LOCAL=mask & 1, SHADOW=mask >> 1, GLOW=1)
    lines.append("/* shader 0 2 */")
    emit(lines, folder, "eng_glide_comp", "engine_glide.comp")
    lines.append("/* shader 0 2 */")
    emit(lines, folder, "eng_deform_comp", "engine_deform.comp")
    lines.append("/* shader 1 2 */")
    emit(lines, folder, "eng_beam_vert", "engine_post.vert")
    emit(lines, folder, "eng_beam_frag", "engine_beam.frag")
    lines.append("/* shader 0 2 */")
    emit(lines, folder, "eng_panel_vert", "engine_panel.vert")
    emit(lines, folder, "eng_panel_frag", "engine_panel.frag", GLOW=0)
    emit(lines, folder, "eng_panel_glow", "engine_panel.frag", GLOW=1)
    lines.append("/* shader 0 2 avatar */")
    emit(lines, folder, "eng_pose_comp", "engine_pose.comp")
    emit(lines, folder, "eng_avatar_vert", "engine_avatar.vert")
    emit(lines, folder, "eng_avatar_depth", "engine_avatar.vert", DEPTH=1)
    emit(lines, folder, "eng_ink_vert", "engine_avatar.vert", INK=1)
    for glow in range(2):
        emit(lines, folder, f"eng_ink_frag_{glow}", "engine_ink.frag", GLOW=glow)
    for mask in range(8):
        lines.append(f"/* shader {mask} 2 avatar */")
        emit(lines, folder, f"eng_avatar_frag_{mask}", "engine.frag", AVATAR=1,
             LOCAL=mask & 1, SHADOW=(mask >> 1) & 1, GLOW=mask >> 2)
    lines.append("/* shader 32 2 */")
    emit(lines, folder, "eng_particle_vert", "engine_particle.vert")
    emit(lines, folder, "eng_particle_frag", "engine_particle.frag")
    for local in range(2):
        lines.append(f"/* shader {32 | local} 2 */")
        emit(lines, folder, f"eng_swarm_vert_{local}", "engine_swarm.vert", LOCAL=local)
    lines.append("/* shader 256 2 */")
    emit(lines, folder, "eng_fog_vert", "engine_post.vert")
    emit(lines, folder, "eng_fog_frag", "engine_fog.frag")
    lines.append("/* shader 512 2 */")
    for stage, name in enumerate(("depth", "light", "smooth", "apply")):
        emit(lines, folder, f"eng_contact_{name}_frag", "engine_contact.frag", STAGE=stage)
    lines.append("/* shader 16 2 */")
    emit(lines, folder, "eng_trail_vert", "engine_trail.vert")
    emit(lines, folder, "eng_trail_frag", "engine_trail.frag")
    lines.append("/* shader 8 2 */")
    emit(lines, folder, "eng_water_vert", "engine_water.vert")
    for mask in range(4):
        lines.append(f"/* shader {8 | mask} 2 */")
        emit(lines, folder, f"eng_water_frag_{mask}", "engine.frag", WATER=1,
             LOCAL=mask & 1, SHADOW=mask >> 1)
    for mask in range(8):
        defines = dict(LOCAL=mask & 1, SHADOW=(mask >> 1) & 1, GLOW=(mask >> 2) & 1)
        # When local lighting is present, the same vertex shader supplies
        # world position and normals to both shadowed and unshadowed variants.
        if mask not in (3, 7):
            for stride in ((1,) if mask & 4 else (0, 1)):
                lines.append(f"/* shader {mask} {stride} */")
                emit(lines, folder, f"eng_vert_{mask}_{stride}", "engine.vert", ITEM_BLOOM=stride, **defines)
                emit(lines, folder, f"eng_box_vert_{mask}_{stride}", "engine.vert", ITEM_BLOOM=stride, BOX=1, **defines)
        lines.append(f"/* shader {mask} 2 */")
        emit(lines, folder, f"eng_frag_{mask}", "engine.frag", **defines)
        emit(lines, folder, f"eng_box_frag_{mask}", "engine.frag", BOX=1, **defines)
    lines.append("/* shader 2 2 */")
    emit(lines, folder, "eng_shadow_frag", "engine.frag", DEPTH=1)
    for stride in (0, 1):
        lines.append(f"/* shader 2 {stride} */")
        emit(lines, folder, "eng_shadow_vert", "engine.vert", DEPTH=1, ITEM_BLOOM=stride)
        emit(lines, folder, "eng_box_shadow_vert", "engine.vert", DEPTH=1, ITEM_BLOOM=stride, BOX=1)
    lines.append("/* shader 4 2 */")
    emit(lines, folder, "eng_post_vert", "engine_post.vert")
    for name in ("down", "blur", "compose"):
        lines.append("/* shader 4 2 */")
        emit(lines, folder, f"eng_{name}_frag", "engine_post.frag",
             BLUR=int(name == "blur"), COMPOSE=int(name == "compose"))

for name, web in ("engine_shaders.inc", False), ("engine_shaders_web.inc", True):
    (ROOT / name).write_text("\n".join(finish(lines, web)).rstrip() + "\n")

lines = ["/* Generated by build-engine-shaders.py. */"]
with tempfile.TemporaryDirectory() as temporary:
    for stage in ("vert", "frag"):
        emit(lines, pathlib.Path(temporary), f"ui_{stage}", f"ui.{stage}")
(ROOT / "ui_shaders.inc").write_text("\n".join(finish(lines, False)))

# The compiler completes these with the surfaces of a program. It reads names,
# so they are not optimized.
folder = ROOT / "surfaces"
folder.mkdir(exist_ok=True)
for box in range(2):
    for mask in range(8):
        compile(folder / f"{'box' if box else 'mesh'}_{mask}.spv", "engine.frag", SURFACE=1, LOCAL=mask & 1,
                SHADOW=(mask >> 1) & 1, GLOW=mask >> 2, **({"BOX": 1} if box else {}))
    for local, glow, stride in ((0, 0, 0), (0, 0, 1), (1, 0, 0), (1, 0, 1), (0, 1, 1), (1, 1, 1)):
        compile(folder / f"{'box' if box else 'mesh'}_vert_{local | 4 * glow}_{stride}.spv", "engine.vert", "-Os",
                SURFACE=1, ITEM_BLOOM=stride, LOCAL=local, GLOW=glow, **({"BOX": 1} if box else {}))
