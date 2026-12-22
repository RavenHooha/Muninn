#!/bin/sh
# Builds the Direct3D 11 test with the Microsoft compiler against the
# real d3d11.h - the COM layouts are Microsoft's, not transcribed. No C
# runtime: the entry point is `start`, /GS- and /Gs999999 keep the
# stack cookie and probes out. The shaders are the DXBC DXVK was handed
# for tools/dxvkdump/plain.hlsl, embedded as bytes: Muninn has no HLSL
# compiler, and a game ships its shaders compiled anyway.
set -e
here=$(cd "$(dirname "$0")" && pwd)
root="$here/../.."
msvc="/c/Program Files (x86)/Microsoft Visual Studio/18/BuildTools/VC/Tools/MSVC/14.51.36231"
sdk="/c/Program Files (x86)/Windows Kits/10"
sdkver=$(ls "$sdk/Include" | tail -1)

export INCLUDE="$(cygpath -w "$msvc/include");$(cygpath -w "$sdk/Include/$sdkver/ucrt");$(cygpath -w "$sdk/Include/$sdkver/um");$(cygpath -w "$sdk/Include/$sdkver/shared")"
export LIB="$(cygpath -w "$msvc/lib/x64");$(cygpath -w "$sdk/Lib/$sdkver/ucrt/x64");$(cygpath -w "$sdk/Lib/$sdkver/um/x64")"

mkdir -p "$here/out"
cd "$here/out"
python3 -I - "$root/tools/dxvkdump/capture-2026-12-22" > shaders.h <<'PY'
import sys
d = sys.argv[1]
for name, f in [("VS", "plain.vs.dxbc"), ("PS", "plain.fs.dxbc")]:
    b = open(d + "/" + f, "rb").read()
    print("static const unsigned char %s[%d] = {" % (name, len(b)))
    for i in range(0, len(b), 16):
        print("  " + ", ".join("0x%02x" % x for x in b[i:i + 16]) + ",")
    print("};")
PY
"$msvc/bin/HostX64/x64/cl.exe" //nologo //c //O1 //GS- //Gs999999 //GR- //W3 //I. \
    "$(cygpath -w "$here/d3dtest.cpp")" //Fo"d3dtest.obj"
"$msvc/bin/HostX64/x64/link.exe" //nologo //OUT:d3dtest.exe //SUBSYSTEM:CONSOLE \
    //ENTRY:start //NODEFAULTLIB //OPT:NOICF d3dtest.obj kernel32.lib user32.lib d3d11.lib
echo "built $(cygpath -w "$here/out/d3dtest.exe")"
