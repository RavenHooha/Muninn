#!/bin/sh
# Render one triangle through NVK and capture everything Muninn needs.
# Run from this directory on the Linux side:  sh run.sh
# Outputs land in ./out/ next to this script (so if the script lives on
# the USB stick, the results ride home on it).
set -e
HERE=$(cd "$(dirname "$0")" && pwd)
TAG="${OUT_TAG:-}"
mkdir -p "$HERE/out"

# ---- packages ---------------------------------------------------------
if command -v dnf >/dev/null 2>&1; then
    sudo dnf install -y gcc glslang vulkan-loader-devel vulkan-tools \
        mesa-vulkan-drivers
elif command -v apt-get >/dev/null 2>&1; then
    sudo apt-get update
    sudo apt-get install -y gcc glslang-tools libvulkan-dev vulkan-tools \
        mesa-vulkan-drivers
else
    echo "no dnf or apt-get; install by hand: gcc, glslangValidator,"
    echo "Vulkan headers+loader, mesa-vulkan-drivers, vulkaninfo"
fi

# ---- build and run in a real filesystem -------------------------------
# The USB stick is FAT: nothing on it is executable. Build in /tmp and
# copy the results back.
WORK=$(mktemp -d)
cp "$HERE/tridump.c" "$HERE"/*.vert "$HERE"/*.frag "$WORK/"
cd "$WORK"
for sh in tri quad col pane; do
    glslangValidator -V $sh.vert -o $sh.vert.spv
    glslangValidator -V $sh.frag -o $sh.frag.spv
done
gcc -O1 -Wall -o tridump tridump.c -lvulkan

# ---- the environment the dump needs -----------------------------------
# NVK_DEBUG=push_dump   : the exact method stream, printed as it submits
# NAK_DEBUG=print       : the compiled shaders as assembly listings
# NV50_PROG_DEBUG=true  : SPH + code as hex dwords (debug Mesa builds only;
#                         harmless elsewhere)
# VK_DRIVER_FILES       : honoured if the caller exported one (mesa-build.sh)
RC=0
NVK_DEBUG=push_dump NAK_DEBUG=print NV50_PROG_DEBUG=true ./tridump \
    > "tridump.stdout$TAG.log" 2> "tridump.stderr$TAG.log" || RC=$?

# ---- context worth keeping alongside ----------------------------------
{
    date
    uname -a
    cat /etc/os-release 2>/dev/null | head -2
    vulkaninfo --summary 2>&1 | grep -iE "driver|devicename|apiversion" \
        || true
} > "system$TAG.log" 2>&1

# ---- bring it all home -------------------------------------------------
for f in tridump.stdout$TAG.log tridump.stderr$TAG.log system$TAG.log \
         out.ppm out-quad.ppm out-col.ppm \
         tri.vert.spv tri.frag.spv tri.vert.nvkbin tri.frag.nvkbin \
         quad.vert.spv quad.frag.spv quad.vert.nvkbin quad.frag.nvkbin \
         col.vert.spv col.frag.spv col.vert.nvkbin col.frag.nvkbin
do
    [ -f "$f" ] && cp "$f" "$HERE/out/"
done

echo
echo "---- verdict ----"
tail -3 "tridump.stdout$TAG.log"
echo
echo "outputs copied to $HERE/out/"
if [ "$RC" -ne 0 ]; then
    echo "(tridump exited $RC - the logs still carry whatever happened)"
fi
exit 0
