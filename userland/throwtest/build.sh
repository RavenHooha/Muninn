#!/bin/sh
# Builds the C++ throw/catch test with the Microsoft compiler.
#
# Built twice, because there are two formats for the same tables and
# both are read now. `/d2FH4-` asks for the older fixed layout;
# without it the compiler emits the compressed `__CxxFrameHandler4`
# format, which is what it does by default and therefore what every C++
# binary from anyone else looks like. One source, two formats, so a
# difference in behaviour is a difference in reading them.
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
# Twice from the one source, which is the point: the program is
# identical and only the shape of its exception tables differs, so a
# difference in what it does is a difference in reading them.
"$msvc/bin/HostX64/x64/cl.exe" //nologo //c //O1 //EHsc //GS- //Gs999999 //d2FH4- \
    //GR- //W3 "$(cygpath -w "$here/throwtest.cpp")" //Fo"throwtest.obj"
"$msvc/bin/HostX64/x64/link.exe" //nologo //OUT:throwtest.exe //SUBSYSTEM:CONSOLE \
    //ENTRY:start //NODEFAULTLIB //OPT:NOICF throwtest.obj kernel32.lib throwshim.lib
echo "built $(cygpath -w "$here/out/throwtest.exe")"

# And again without `/d2FH4-`, which is to say the way the compiler
# builds C++ unless told otherwise - so this is the one that stands for
# every binary someone else compiled.
# And its imports come from the libraries a real binary names, not from
# kernel32 - so the loader has to stand in for the C runtime and then
# fall back to the shim, which is the path real software takes.
"$msvc/bin/HostX64/x64/lib.exe" //nologo //DEF:"$(cygpath -w "$here/vcruntime.def")" \
    //MACHINE:x64 //OUT:vcruntime140.lib >/dev/null
"$msvc/bin/HostX64/x64/lib.exe" //nologo //DEF:"$(cygpath -w "$here/vcruntime1.def")" \
    //MACHINE:x64 //OUT:vcruntime140_1.lib >/dev/null
rm -f vcruntime140.exp vcruntime140_1.exp
"$msvc/bin/HostX64/x64/cl.exe" //nologo //c //O1 //EHsc //GS- //Gs999999 \
    //GR- //W3 "$(cygpath -w "$here/throwtest.cpp")" //Fo"throw4test.obj"
"$msvc/bin/HostX64/x64/link.exe" //nologo //OUT:throw4test.exe //SUBSYSTEM:CONSOLE \
    //ENTRY:start //NODEFAULTLIB //OPT:NOICF throw4test.obj kernel32.lib \
    vcruntime140.lib vcruntime140_1.lib
echo "built $(cygpath -w "$here/out/throw4test.exe")"
