#!/bin/sh
# Builds the standard-library test with the Microsoft compiler, against
# the real <string>, <vector> and <stdexcept>.
#
# No C runtime: the entry point is `start`, `/GS-` turns off the stack
# cookie - which would otherwise pull in `__GSHandlerCheck_EH4` from the
# static CRT - and everything the headers call comes from this project
# through import libraries generated from the def files beside this,
# under the library names a real binary uses.
#
# `/d2FH4-` is deliberately *not* passed: the compressed tables are the
# default and are what real software has.
set -e
here=$(cd "$(dirname "$0")" && pwd)
msvc="/c/Program Files (x86)/Microsoft Visual Studio/18/BuildTools/VC/Tools/MSVC/14.51.36231"
sdk="/c/Program Files (x86)/Windows Kits/10"
sdkver=$(ls "$sdk/Include" | tail -1)

export INCLUDE="$(cygpath -w "$msvc/include");$(cygpath -w "$sdk/Include/$sdkver/ucrt");$(cygpath -w "$sdk/Include/$sdkver/um");$(cygpath -w "$sdk/Include/$sdkver/shared")"
export LIB="$(cygpath -w "$msvc/lib/x64");$(cygpath -w "$sdk/Lib/$sdkver/ucrt/x64");$(cygpath -w "$sdk/Lib/$sdkver/um/x64")"

mkdir -p "$here/out"
cd "$here/out"
for d in msvcp vcruntime vcruntime1 ucrt string; do
    "$msvc/bin/HostX64/x64/lib.exe" //nologo //DEF:"$(cygpath -w "$here/$d.def")" \
        //MACHINE:x64 //OUT:"stl_$d.lib" >/dev/null
    rm -f "stl_$d.exp"
done

"$msvc/bin/HostX64/x64/cl.exe" //nologo //c //O1 //EHsc //GS- //Gs999999 //GR- //W3 \
    //std:c++17 "$(cygpath -w "$here/stltest.cpp")" //Fo"stltest.obj"
"$msvc/bin/HostX64/x64/link.exe" //nologo //OUT:stltest.exe //SUBSYSTEM:CONSOLE \
    //ENTRY:start //NODEFAULTLIB //OPT:NOICF stltest.obj kernel32.lib \
    stl_msvcp.lib stl_vcruntime.lib stl_vcruntime1.lib stl_ucrt.lib stl_string.lib
echo "built $(cygpath -w "$here/out/stltest.exe")"
