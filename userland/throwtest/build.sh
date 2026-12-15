#!/bin/sh
# Builds the C++ throw/catch test with the Microsoft compiler.
#
# `/d2FH4-` asks for the older fixed-layout exception tables. A recent
# compiler emits the compressed `__CxxFrameHandler4` format by default,
# which holds the same information in a variable-length encoding and is
# not read yet - so a binary built without this flag will not have its
# throws caught, and will say so rather than misbehaving.
#
# No C runtime: the entry point is `start`, `/GS-` turns off the stack
# cookie, and the exception machinery comes from the shim through the
# import library built beside it.
set -e
here=$(cd "$(dirname "$0")" && pwd)
msvc="/c/Program Files (x86)/Microsoft Visual Studio/18/BuildTools/VC/Tools/MSVC/14.51.36231"
sdk="/c/Program Files (x86)/Windows Kits/10"
sdkver=$(ls "$sdk/Include" | tail -1)

export INCLUDE="$(cygpath -w "$msvc/include");$(cygpath -w "$sdk/Include/$sdkver/ucrt");$(cygpath -w "$sdk/Include/$sdkver/um");$(cygpath -w "$sdk/Include/$sdkver/shared")"
export LIB="$(cygpath -w "$msvc/lib/x64");$(cygpath -w "$sdk/Lib/$sdkver/ucrt/x64");$(cygpath -w "$sdk/Lib/$sdkver/um/x64")"

mkdir -p "$here/out"
cd "$here/out"
"$msvc/bin/HostX64/x64/lib.exe" //nologo //DEF:"$(cygpath -w "$here/shim.def")" \
    //MACHINE:x64 //OUT:throwshim.lib >/dev/null
rm -f throwshim.exp
"$msvc/bin/HostX64/x64/cl.exe" //nologo //c //O1 //EHsc //GS- //Gs999999 //d2FH4- \
    //GR- //W3 "$(cygpath -w "$here/throwtest.cpp")" //Fo"throwtest.obj"
"$msvc/bin/HostX64/x64/link.exe" //nologo //OUT:throwtest.exe //SUBSYSTEM:CONSOLE \
    //ENTRY:start //NODEFAULTLIB //OPT:NOICF throwtest.obj kernel32.lib throwshim.lib
echo "built $(cygpath -w "$here/out/throwtest.exe")"
