#!/bin/sh
# Only needed if run.sh came back without shader bytes: distro Mesa is a
# release build, and the NV50_PROG_DEBUG hex dump (header + code, the
# easiest thing to consume) is compiled out of those. This builds a
# minimal debug-ish Mesa with just the NVK Vulkan driver - no GL, no
# window system - and runs the capture again through it.
#
# Takes 20-60 minutes and a few GB. Run:  sh mesa-build.sh
set -e
HERE=$(cd "$(dirname "$0")" && pwd)

# ---- build dependencies -------------------------------------------------
# (If meson still names something missing, install that and rerun.)
if command -v dnf >/dev/null 2>&1; then
    sudo dnf install -y git meson ninja-build gcc gcc-c++ rust cargo \
        bindgen-cli clang-devel python3-mako python3-pyyaml libdrm-devel \
        glslang flex bison
elif command -v apt-get >/dev/null 2>&1; then
    sudo apt-get update
    sudo apt-get install -y git meson ninja-build gcc g++ rustc cargo \
        bindgen libclang-dev python3-mako python3-yaml libdrm-dev \
        glslang-tools flex bison
fi

# ---- a minimal NVK: no GL, no LLVM, no window system --------------------
cd "$HOME"
[ -d mesa ] || git clone --depth 1 \
    https://gitlab.freedesktop.org/mesa/mesa.git
meson setup mesa-build mesa \
    -Dbuildtype=debugoptimized \
    -Dvulkan-drivers=nouveau \
    -Dgallium-drivers= \
    -Dplatforms= \
    -Dglx=disabled \
    -Dllvm=disabled
ninja -C mesa-build

# ---- run the capture through the fresh driver ---------------------------
ICD=$(ls "$HOME"/mesa-build/src/nouveau/vulkan/nouveau_icd.*.json | head -1)
echo "using $ICD"
OUT_TAG="-debugmesa" VK_DRIVER_FILES="$ICD" sh "$HERE/run.sh"
