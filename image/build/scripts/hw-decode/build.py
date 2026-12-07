#!/usr/bin/env python3
"""Rebuild what hardware video decoding changes, outside Soong, on fast storage.

The pieces: libavcodec and libavutil (external/ffmpeg, the V4L2 and DRM
sources only, relinked with the tree's other objects), c2.ffmpeg's service
(external/stagefright-plugins) and deckard-init (vendor/extra/init).

The tree must have been built once. Its commands for these modules are
read from kati's ninja file, and only the files they read are copied off
the tree into <work>/mirror, which the commands then run in. Building in
the tree itself is too slow on a USB card.

usage: build.py <lineage tree> <work dir> [stage|build|all]
  stage: copy what the build needs (no lock needed)
  build: compile and link in the mirror (hold the heavy-build lock)
The results are in <work>/out/vendor, laid out as Android's /vendor.
"""

import json
import os
import re
import shlex
import shutil
import subprocess
import sys

PRODUCT = "deckard_arm64_only"
OBJ = f"out/target/product/{PRODUCT}/obj"
AVCODEC = f"{OBJ}/SHARED_LIBRARIES/libavcodec_intermediates"
AVUTIL = f"{OBJ}/SHARED_LIBRARIES/libavutil_intermediates"
C2 = f"{OBJ}/EXECUTABLES/android.hardware.media.c2-ffmpeg-service_intermediates"
CLANG = "prebuilts/clang/host/linux-arm64/clang-r596125"

# Sources to compile, each with the object kati compiled its module's
# sources like, and extra include dirs the changes need
COMPILE = [
    *[(f"external/ffmpeg/libavcodec/{s}.c", f"{AVCODEC}/{s}.o", f"{AVCODEC}/v4l2_buffers.o")
      for s in ("v4l2_buffers", "v4l2_context", "v4l2_fmt", "v4l2_m2m", "v4l2_m2m_dec", "v4l2_m2m_enc")],
    *[(f"external/ffmpeg/libavutil/{s}.c", f"{AVUTIL}/{s}.o", f"{AVUTIL}/hwcontext.o")
      for s in ("hwcontext", "hwcontext_drm")],
    *[(f"external/stagefright-plugins/codec2/{s}.cpp", f"{C2}/{s}.o", f"{C2}/C2FFMPEGVideoDecodeComponent.o")
      for s in ("C2FFMPEGVideoDecodeComponent", "C2FFMPEGDrmFrame", "service")],
]
LIBDRM_INCLUDES = ["-Iexternal/libdrm/include/drm", "-Iexternal/libdrm/android", "-isystem", "external/libdrm"]
EXTRA_INCLUDES = {AVCODEC: LIBDRM_INCLUDES, AVUTIL: LIBDRM_INCLUDES,
                  C2: LIBDRM_INCLUDES + ["-Iexternal/libyuv/include"]}
LIBYUV = "out/soong/.intermediates/external/libyuv/libyuv_static/android_vendor_arm64_armv8-a_static/libyuv_static.a"
LIBDRM = f"{OBJ}/SHARED_LIBRARIES/libdrm.vendor_intermediates/libdrm.vendor.so"

# Links, with what each gains
LINK = {
    f"{AVCODEC}/LINKED/libavcodec.so": [],
    f"{AVUTIL}/LINKED/libavutil.so": [f"{AVUTIL}/hwcontext_drm.o", LIBDRM],
    f"{C2}/LINKED/android.hardware.media.c2-ffmpeg-service": [f"{C2}/C2FFMPEGDrmFrame.o", LIBYUV],
}
INSTALL = {
    f"{AVCODEC}/LINKED/libavcodec.so": "lib64/libavcodec.so",
    f"{AVUTIL}/LINKED/libavutil.so": "lib64/libavutil.so",
    f"{C2}/LINKED/android.hardware.media.c2-ffmpeg-service": "bin/hw/android.hardware.media.c2-ffmpeg-service",
}
FILES = {
    "external/stagefright-plugins/codec2/media_codecs_ffmpeg_c2.xml": "etc/media_codecs_ffmpeg_c2.xml",
    "external/stagefright-plugins/codec2/media_codecs_ffmpeg_v4l2.xml": "etc/media_codecs_ffmpeg_v4l2.xml",
}

# deckard-init is a Soong module, absent from kati's file: the vendor flags
# camera-hal/build.sh and sensors-hal/build.sh use
INIT_SRC = "vendor/extra/init"
INIT_INCLUDES = ["system/libbase/include", "system/core/libcutils/include",
                 "system/logging/liblog/include", "system/core/libsystem/include"]
INIT_LIBS = [f"{OBJ}/SHARED_LIBRARIES/lib{n}.vendor_intermediates/lib{n}.vendor.so"
             for n in ("base", "cutils", "log", "c++", "c", "m", "dl")]
INIT_CRT = ["out/soong/.intermediates/bionic/libc/crtbegin_dynamic/android_vendor_arm64_armv8-a/crtbegin_dynamic.o",
            "out/soong/.intermediates/bionic/libc/crtend_android/android_vendor_arm64_armv8-a/crtend_android.o"]
INIT_STATIC = [f"{OBJ}/STATIC_LIBRARIES/libc++demangle.vendor_intermediates/libc++demangle.vendor.a",
               f"{CLANG}/lib/clang/22/lib/linux/libclang_rt.builtins-aarch64-android.a"]
SYSTEM_INCLUDES = ["bionic/libc/include", "bionic/libc/kernel/uapi/asm-arm64", "bionic/libc/kernel/uapi",
                   "bionic/libc/kernel/android/scsi", "bionic/libc/kernel/android/uapi",
                   "prebuilts/clang/host/linux-x86/clang-r596125/android_libc++/platform/aarch64/include/c++/v1",
                   "prebuilts/clang/host/linux-x86/clang-r596125/include/c++/v1"]
CLANG_FILES = ["bin/clang", "bin/clang++", "bin/clang-22", "bin/clang-real", "bin/clang++-real", "bin/lld",
               "bin/ld.lld", "bin/llvm-objcopy", "bin/llvm-strip", "lib/libc_musl.so", "lib/libxml2.so.16",
               "lib/clang/22/include",
               "lib/clang/22/lib/linux/libclang_rt.builtins-aarch64-android.a"]


def kati_commands(tree, work):
    """The command kati wrote for each object and link above (cached)."""
    cache = os.path.join(work, "commands.json")
    if os.path.exists(cache):
        return json.load(open(cache))
    wanted = {o for _, o, _ in COMPILE} | {t for _, _, t in COMPILE} | set(LINK)
    commands, command = {}, None
    with open(os.path.join(tree, f"out/build-lineage_{PRODUCT}.ninja"), errors="replace") as f:
        for line in f:
            if line.startswith(" command = "):
                command = line[len(" command = "):].rstrip("\n")
            elif line.startswith("build "):
                target = line[6:].split(":", 1)[0]
                if target in wanted:
                    commands[target] = command
    # kati escapes $ as $$, and wraps each command in /bin/bash -c "..."
    for target, c in commands.items():
        c = c.replace("$$", "$")
        m = re.match(r'/bin/bash -c "(.*)"$', c)
        commands[target] = re.sub(r'\\([\\"$`])', r"\1", m.group(1)) if m else c
    json.dump(commands, open(cache, "w"), indent=1)
    return commands


def depfile_headers(tree, obj):
    """The files kati's last compile of obj read, from its .d file."""
    d = os.path.join(tree, obj[:-2] + ".d")
    if not os.path.exists(d):
        return []
    text = open(d).read().replace("\\\n", " ")
    return [p for p in text.split(":", 1)[1].split() if not p.startswith("/")]


def copy(tree, mirror, rel):
    src, dst = os.path.join(tree, rel), os.path.join(mirror, rel)
    if os.path.islink(src) and not os.path.isabs(os.readlink(src)):
        # A header is often a link to the real one: bring both
        if not os.path.lexists(dst):
            os.makedirs(os.path.dirname(dst), exist_ok=True)
            os.symlink(os.readlink(src), dst)
        copy(tree, mirror, os.path.normpath(os.path.join(os.path.dirname(rel), os.readlink(src))))
        return
    if os.path.lexists(dst):
        return
    os.makedirs(os.path.dirname(dst), exist_ok=True)
    if os.path.isdir(src):
        shutil.copytree(src, dst, symlinks=True, ignore=shutil.ignore_patterns(".git"))
        for root, dirs, files in os.walk(dst):
            for name in dirs + files:
                path = os.path.join(root, name)
                if os.path.islink(path):
                    copy(tree, mirror, os.path.relpath(path, mirror))
    elif os.path.exists(src):
        shutil.copy2(src, dst)


def stage(tree, work):
    mirror = os.path.join(work, "mirror")
    commands = kati_commands(tree, work)
    rels = set()
    for src, obj, like in COMPILE:
        rels.add(src)
        rels.update(depfile_headers(tree, obj if os.path.exists(os.path.join(tree, obj)) else like))
        rels.update(depfile_headers(tree, like))
    for target, extra in LINK.items():
        for tok in shlex.split(commands[target]) + extra:
            if re.search(r"\.(o|a|so)$", tok) and os.path.exists(os.path.join(tree, tok)):
                rels.add(tok)
    # The sources the changes add read headers no old object did
    rels.update(["external/libdrm/include/drm", "external/libdrm/android", "external/libdrm/xf86drm.h",
                 "external/libdrm/libsync.h", "external/libyuv/include", "external/ffmpeg/libavutil",
                 "external/ffmpeg/libavcodec", "external/ffmpeg/android/include",
                 "external/stagefright-plugins/codec2", LIBYUV, LIBDRM])
    rels.update([INIT_SRC, *INIT_INCLUDES, *INIT_LIBS, *INIT_CRT, *INIT_STATIC, *SYSTEM_INCLUDES])
    rels.update(f"{CLANG}/{f}" for f in CLANG_FILES)
    rels.update(FILES)
    for rel in sorted(rels):
        copy(tree, mirror, rel)
    print(f"staged {len(rels)} paths in {mirror}")


def run(mirror, command):
    subprocess.run(["nice", "-n", "10", "bash", "-c", command], cwd=mirror, check=True)


def build(work):
    mirror = os.path.join(work, "mirror")
    commands = json.load(open(os.path.join(work, "commands.json")))
    for src, obj, like in COMPILE:
        module = os.path.dirname(obj)
        base = commands[like]
        # The command compiles like's source into like's object: point it at ours
        like_src = next(s for s, o, _ in COMPILE if o == like)
        c = base.replace(like_src, src).replace(like[:-2], obj[:-2])
        c = c.replace(" -c ", " " + " ".join(EXTRA_INCLUDES[module]) + " -c ", 1)
        print("CC", src)
        run(mirror, c)
    for target, extra in LINK.items():
        c = commands[target]
        new = [e for e in extra if e not in c]
        if new:
            c = c.replace(" -o " + target, " " + " ".join(new) + " -o " + target, 1)
        print("LD", target)
        os.makedirs(os.path.join(mirror, os.path.dirname(target)), exist_ok=True)
        run(mirror, c)
    build_init(mirror)
    out = os.path.join(work, "out/vendor")
    strip = os.path.join(mirror, CLANG, "bin/llvm-strip")
    for src, dst in {**INSTALL, f"{INIT_SRC}/out/deckard-init": "bin/deckard-init"}.items():
        os.makedirs(os.path.dirname(os.path.join(out, dst)), exist_ok=True)
        subprocess.run([strip, "--strip-all", "-o", os.path.join(out, dst), os.path.join(mirror, src)], check=True)
    for src, dst in FILES.items():
        os.makedirs(os.path.dirname(os.path.join(out, dst)), exist_ok=True)
        shutil.copy2(os.path.join(mirror, src), os.path.join(out, dst))
    print("built into", out)


def build_init(mirror):
    srcs = [f"{INIT_SRC}/{d}/{f}" for d in ("common", "deckard-init")
            for f in sorted(os.listdir(os.path.join(mirror, INIT_SRC, d))) if f.endswith(".cpp")]
    cxx = f"{CLANG}/bin/clang++"
    flags = ("-nostdlibinc -D__BIONIC_DEPRECATED_PAGE_SIZE_MACRO -O2 -Wall -Werror -DANDROID -DNDEBUG"
             " -fno-exceptions -fno-strict-aliasing -ffunction-sections -fdata-sections -fstack-protector-strong"
             " -D_FORTIFY_SOURCE=3 -march=armv8-a -target aarch64-linux-android10000 -fPIC -D__ANDROID_VNDK__"
             " -D__ANDROID_VENDOR__ -D__ANDROID_VENDOR_API__=202504 -std=gnu++20 -fno-rtti").split()
    inc = [f"-I{INIT_SRC}/common"] + [f"-I{d}" for d in INIT_INCLUDES]
    for d in SYSTEM_INCLUDES:
        inc += (["-I", d] if "c++" in d else ["-isystem", d])
    objs = []
    os.makedirs(os.path.join(mirror, INIT_SRC, "out"), exist_ok=True)
    for s in srcs:
        o = f"{INIT_SRC}/out/{os.path.basename(s)[:-4]}.o"
        print("CXX", s)
        subprocess.run(["nice", "-n", "10", cxx, "-c", *flags, *inc, "-o", o, s], cwd=mirror, check=True)
        objs.append(o)
    print("LD deckard-init")
    subprocess.run(["nice", "-n", "10", cxx, INIT_CRT[0], *objs, *INIT_STATIC, *INIT_LIBS, INIT_CRT[1],
                    "-o", f"{INIT_SRC}/out/deckard-init", "-target", "aarch64-linux-android10000",
                    "-fuse-ld=lld", "-Wl,-z,noexecstack", "-Wl,-z,relro", "-Wl,-z,now", "-Wl,--no-undefined",
                    "-Wl,-z,max-page-size=4096", "-pie", "-nostdlib", "-Bdynamic", "-Wl,--gc-sections",
                    "-Wl,-dynamic-linker,/system/bin/linker64"], cwd=mirror, check=True)


def main():
    tree, work = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
    step = sys.argv[3] if len(sys.argv) > 3 else "all"
    os.makedirs(work, exist_ok=True)
    if step in ("stage", "all"):
        stage(tree, work)
    if step in ("build", "all"):
        build(work)


if __name__ == "__main__":
    main()
