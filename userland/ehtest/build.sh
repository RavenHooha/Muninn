#!/bin/sh
# Builds the static-runtime exception test: a DLL and a program, each
# linked /MT, so that the Microsoft C++ runtime's own exception code -
# _CxxThrowException, __CxxFrameHandler4, __CxxCallCatchBlock,
# __C_specific_handler, longjmp - is inside them and only kernel32 is
# Muninn's. That is how GameAssembly.dll is built, and it is the one
# arrangement the other C++ tests (which import those functions from
# the shim) cannot stand in for.
#
# Compiled the way the compiler compiles unless told otherwise: /EHsc,
# /O2, the compressed FH4 tables, stack cookies on. The prebuilt pair in
# out/ is committed; without the Microsoft compiler this leaves it be.
set -e
here=$(cd "$(dirname "$0")" && pwd)
msvc="/c/Program Files (x86)/Microsoft Visual Studio/18/BuildTools/VC/Tools/MSVC/14.51.36231"
sdk="/c/Program Files (x86)/Windows Kits/10"
if [ ! -x "$msvc/bin/HostX64/x64/cl.exe" ]; then
    echo "ehtest: no Microsoft compiler; using the committed out/ehtest.exe and out/ehdll.dll"
    exit 0
fi
sdkver=$(ls "$sdk/Include" | tail -1)

export INCLUDE="$(cygpath -w "$msvc/include");$(cygpath -w "$sdk/Include/$sdkver/ucrt");$(cygpath -w "$sdk/Include/$sdkver/um");$(cygpath -w "$sdk/Include/$sdkver/shared")"
export LIB="$(cygpath -w "$msvc/lib/x64");$(cygpath -w "$sdk/Lib/$sdkver/ucrt/x64");$(cygpath -w "$sdk/Lib/$sdkver/um/x64")"

mkdir -p "$here/out"
cd "$here/out"
bin="$msvc/bin/HostX64/x64"
"$bin/ml64.exe" //nologo //c //Fo"clobber.obj" "$(cygpath -w "$here/clobber.asm")" >/dev/null
"$bin/cl.exe" //nologo //c //O2 //EHsc //MT //W3 //Brepro "$(cygpath -w "$here/ehdll.cpp")" //Fo"ehdll.obj" >/dev/null
"$bin/link.exe" //nologo //DLL //OUT:ehdll.dll //Brepro //OPT:REF //OPT:ICF ehdll.obj clobber.obj kernel32.lib >/dev/null
"$bin/cl.exe" //nologo //c //O2 //EHsc //MT //W3 //Brepro "$(cygpath -w "$here/ehtest.cpp")" //Fo"ehtest.obj" >/dev/null
"$bin/link.exe" //nologo //OUT:ehtest.exe //SUBSYSTEM:CONSOLE //Brepro //OPT:REF //OPT:ICF ehtest.obj ehdll.lib kernel32.lib >/dev/null
rm -f ehdll.exp ehdll.lib ehdll.obj ehtest.obj clobber.obj
echo "built $(cygpath -w "$here/out/ehtest.exe") and ehdll.dll"
