#!/bin/sh
# Builds the `__try`/`__except` test with the Microsoft compiler.
#
# Not a cargo crate, because the thing being tested is something Rust
# cannot express: `__try` is a Microsoft C extension and the table it
# emits is what `__C_specific_handler` reads. A hand-forged table would
# be testing this file's idea of the format rather than the compiler's.
#
# No C runtime and no default libraries: the entry point is `start` and
# `/GS-` turns off the stack cookie whose check calls into the runtime.
#
# `ntdll.lib` is linked for one symbol: `__C_specific_handler`, which is
# what the compiler names in the table it emits for `__try`. On Windows
# that lives in ntdll; here the shim provides it, and the loader resolves
# an ntdll import against the shim the same way it does a kernel32 one.
set -e
here=$(cd "$(dirname "$0")" && pwd)
msvc="/c/Program Files (x86)/Microsoft Visual Studio/18/BuildTools/VC/Tools/MSVC/14.51.36231"
sdk="/c/Program Files (x86)/Windows Kits/10"
sdkver=$(ls "$sdk/Include" | tail -1)

export INCLUDE="$(cygpath -w "$msvc/include");$(cygpath -w "$sdk/Include/$sdkver/ucrt");$(cygpath -w "$sdk/Include/$sdkver/um");$(cygpath -w "$sdk/Include/$sdkver/shared")"
export LIB="$(cygpath -w "$msvc/lib/x64");$(cygpath -w "$sdk/Lib/$sdkver/ucrt/x64");$(cygpath -w "$sdk/Lib/$sdkver/um/x64")"

mkdir -p "$here/out"
cd "$here/out"

# An import library for the shim's own exports - see shim.def. Rebuilt
# every time, because it is three lines of metadata and getting it out of
# step with the shim would be a link that succeeds and a call that goes
# nowhere.
"$msvc/bin/HostX64/x64/lib.exe" //nologo //DEF:"$(cygpath -w "$here/shim.def")" \
    //MACHINE:x64 //OUT:muninnshim.lib >/dev/null
rm -f muninnshim.exp
"$msvc/bin/HostX64/x64/cl.exe" //nologo //c //O1 //GS- //Gs999999 //W3 \
    "$(cygpath -w "$here/trytest.c")" //Fo"trytest.obj"
"$msvc/bin/HostX64/x64/link.exe" //nologo //OUT:trytest.exe //SUBSYSTEM:CONSOLE \
    //ENTRY:start //NODEFAULTLIB //OPT:NOICF trytest.obj kernel32.lib muninnshim.lib
echo "built $(cygpath -w "$here/out/trytest.exe")"
