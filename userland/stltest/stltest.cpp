// The C++ standard library's headers against this project's runtime.
//
// Not a hand-written imitation of what the compiler emits: these are the
// real <string>, <vector> and <stdexcept>, compiled as they ship. Almost
// all of the standard library is templates, so it compiles into this
// program - what is left is a dozen calls, and those are what this
// exercises.
//
// The interesting one is `at()` past the end. The standard library does
// not write `throw` at each call site; it calls `_Xout_of_range`, which
// lives in the runtime. So the throw happens inside a library and the
// catch is here - two different images, with the type tables for the
// thrown object in one and the name the catch asks for in the other.
// Nothing before this threw across images at all.

#include <stdexcept>
#include <string>
#include <vector>
#include <algorithm>

typedef unsigned long  DWORD;
typedef void *HANDLE;
typedef int BOOL;

extern "C" {
__declspec(dllimport) HANDLE __stdcall GetStdHandle(DWORD which);
__declspec(dllimport) BOOL __stdcall WriteConsoleA(HANDLE h, const void *buf,
                                                   DWORD n, DWORD *written,
                                                   void *reserved);
__declspec(dllimport) void __stdcall ExitProcess(unsigned code);
}

#define STD_OUTPUT_HANDLE ((DWORD)-11)

/* With RTTI off the linker still wants the symbol every type descriptor
 * names. Nothing calls through it: a catch matches on the mangled name
 * in the descriptor, not through the vftable. */
extern "C" void *muninn_no_type_info[1] = { 0 };
#pragma comment(linker, "/ALTERNATENAME:??_7type_info@@6B@=muninn_no_type_info")

static HANDLE out;

static void say(const char *s)
{
    DWORD n = 0;
    const char *p = s;
    while (*p) p++;
    WriteConsoleA(out, s, (DWORD)(p - s), &n, 0);
}

/* A string that has to allocate: short ones live inside the object, so a
 * short one would not touch `operator new` at all. */
static int a_string_that_allocates()
{
    std::string s("a string long enough that it cannot live inside itself");
    s += " - and appended to";
    if (s.size() != 72) {
        say("    WRONG - the string came out the wrong length\n");
        return 0;
    }
    if (s.find("appended") == std::string::npos) {
        say("    WRONG - the append did not land\n");
        return 0;
    }
    say("    ");
    say(s.c_str());
    say("\n");
    return 1;
}

/* A vector, which grows by allocating and moving. */
static int a_vector_that_grows()
{
    std::vector<int> v;
    for (int i = 0; i < 500; i++) v.push_back((i * 37) % 101);
    std::sort(v.begin(), v.end());
    if (v.size() != 500) {
        say("    WRONG - the vector lost elements\n");
        return 0;
    }
    for (std::size_t i = 1; i < v.size(); i++) {
        if (v[i - 1] > v[i]) {
            say("    WRONG - it did not come out sorted\n");
            return 0;
        }
    }
    say("    five hundred elements, grown and sorted\n");
    return 1;
}

/* The throw that comes from the runtime rather than from here. */
static int out_of_range_from_the_library()
{
    std::string s("short");
    try {
        s.at(9999);
    } catch (const std::out_of_range &e) {
        if (e.what() == nullptr) {
            say("    WRONG - it arrived with no message\n");
            return 0;
        }
        say("    caught out_of_range from the library: ");
        say(e.what());
        say("\n");
        return 1;
    } catch (...) {
        say("    WRONG - something caught it, but not as out_of_range\n");
        return 0;
    }
    say("    WRONG - at() past the end threw nothing\n");
    return 0;
}

/* And the same throw caught as its base class, which only works if the
 * chain of base classes is listed in the tables the runtime built. */
static int caught_as_its_base_class()
{
    std::string s("short");
    try {
        s.at(9999);
    } catch (const std::exception &e) {
        say("    an out_of_range was caught as an exception: ");
        say(e.what());
        say("\n");
        return 1;
    }
    say("    WRONG - it did not match its base class\n");
    return 0;
}

extern "C" void start()
{
    int score = 0;
    out = GetStdHandle(STD_OUTPUT_HANDLE);

    say("  a std::string that allocates\n");
    score += a_string_that_allocates();
    say("  a std::vector that grows\n");
    score += a_vector_that_grows();
    say("  at() past the end\n");
    score += out_of_range_from_the_library();
    say("  the same thing caught as std::exception\n");
    score += caught_as_its_base_class();

    if (score == 4) {
        say("  all four behaved\n");
        ExitProcess(7);
    }
    say("  not all of them behaved\n");
    ExitProcess((unsigned)(50 + score));
}
