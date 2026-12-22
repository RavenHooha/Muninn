#!/bin/sh
# Builds the GCC C++ exception test: a program and a DLL, both from
# MinGW-w64 GCC with SEH unwinding and libstdc++/libgcc linked in
# statically - the way DXVK's d3d11.dll is built, which is the point.
#
# The toolchain is not something every machine building Muninn has, so
# the built pair is committed in out/ and this script only rebuilds it
# when it can find a compiler: `x86_64-w64-mingw32-g++` on PATH, or the
# MinGW-w64 tree named by $MINGW (the directory holding bin/). Without
# one it says so and leaves the committed binaries alone.
#
# Built and committed with WinLibs GCC 16.2.0 + MinGW-w64 14.0.0 UCRT
# (posix threads, SEH), release r2, from
# github.com/brechtsanders/winlibs_mingw.
set -e
here=$(cd "$(dirname "$0")" && pwd)

gxx=
if [ -n "$MINGW" ] && [ -x "$MINGW/bin/x86_64-w64-mingw32-g++.exe" ]; then
    gxx="$MINGW/bin/x86_64-w64-mingw32-g++.exe"
elif command -v x86_64-w64-mingw32-g++ >/dev/null 2>&1; then
    gxx=x86_64-w64-mingw32-g++
fi
if [ -z "$gxx" ]; then
    echo "gcctest: no MinGW-w64 GCC (set MINGW); using the committed out/gcctest.exe and out/gccthrow.dll"
    exit 0
fi
# The compiler finds its own pieces relative to bin/.
PATH="$(dirname "$gxx"):$PATH"
export PATH

mkdir -p "$here/out"
cd "$here/out"
flags="-O2 -static -static-libgcc -static-libstdc++ -s"
"$gxx" $flags -shared -o gccthrow.dll "$here/gccthrow.cpp" -Wl,--out-implib,libgccthrow.a
"$gxx" $flags -o gcctest.exe "$here/gcctest.cpp" -L. -lgccthrow
rm -f libgccthrow.a
echo "built $here/out/gcctest.exe and gccthrow.dll with $("$gxx" -dumpversion)"
