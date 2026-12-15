// C++ exceptions: a throw that lands in a catch.
//
// Compiled with no C runtime at all, so what runs is the compiler's own
// exception code against this project's `__CxxFrameHandler3` and
// `_CxxThrowException` and nothing else. `/d2FH4-` asks for the older
// fixed-layout tables, because the compressed ones a recent compiler
// emits by default are not read yet.
//
// Seven things, each of which can work while the others do not: a throw
// caught by type, a destructor run while unwinding past it, `catch (...)`
// taking something it was not told about, an inner `catch` of the wrong
// type declining so an outer one gets it, a throw several frames deep
// caught at the top, and `throw;` reaching the next catch out - once
// across frames and once to an enclosing `try` in the same function.
//
// The last is there because the first four are not what they look like:
// in every one of them the throw, the destructor and the catch are in
// the same function, so nothing walks a stack. A reader of these tables
// could be wrong about every frame but the first and all four would
// still pass.

typedef unsigned long  DWORD;
typedef unsigned long long ULONG64;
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

/* Every type descriptor the compiler emits names `type_info`'s vftable
 * in its first field. Nothing reads it with RTTI off - a catch matches
 * on the mangled name in the descriptor, not through the vftable - but
 * the linker still wants the symbol to exist. This is a stand-in, and
 * calling through it would go nowhere, which is the correct outcome for
 * something a program built with `/GR-` has promised not to do. */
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

/* Something with a destructor, so the unwind has work to do. */
static int destroyed;
struct Guard {
    int tag;
    Guard(int t) : tag(t) {}
    ~Guard() { destroyed += tag; say("    a destructor ran on the way out\n"); }
};

struct Trouble {
    int code;
};

struct Other {
    int code;
};

/* A throw caught by its type, with the object's contents intact. */
static int caught_by_type()
{
    try {
        throw Trouble{1234};
    } catch (const Trouble &t) {
        if (t.code != 1234) {
            say("    WRONG - the object arrived with the wrong contents\n");
            return 0;
        }
        say("    caught it, and the object came through\n");
        return 1;
    }
}

/* A destructor between the throw and the catch. */
static int destructor_ran()
{
    destroyed = 0;
    try {
        Guard g(5);
        throw Trouble{1};
    } catch (const Trouble &) {
        if (destroyed != 5) {
            say("    WRONG - the destructor did not run\n");
            return 0;
        }
        say("    the object between the two was destroyed\n");
        return 1;
    }
}

/* `catch (...)`, which is told nothing about what it is catching. */
static int caught_anything()
{
    try {
        throw Other{7};
    } catch (...) {
        say("    the ellipsis caught it\n");
        return 1;
    }
}

/* An inner catch of the wrong type must decline rather than take it. */
static int inner_declines()
{
    try {
        try {
            throw Trouble{99};
        } catch (const Other &) {
            say("    WRONG - the inner block took the wrong type\n");
            return 0;
        }
    } catch (const Trouble &t) {
        if (t.code != 99) {
            say("    WRONG - the outer block got the wrong object\n");
            return 0;
        }
        say("    the outer block took what the inner one would not\n");
        return 1;
    }
}

/* A throw several frames deep, with something to destroy in each frame
 * between it and the catch. `noinline` because the compiler would
 * otherwise fold these into one function and put the test back where it
 * started - one frame, nothing walked.
 *
 * The destructors record themselves as digits so their order can be
 * checked and not merely their number: unwinding runs them from the
 * innermost frame outwards, so 3 then 2 then 1 and never the reverse. */
static int order;
struct Note {
    int tag;
    Note(int t) : tag(t) {}
    ~Note() { order = order * 10 + tag; }
};

__declspec(noinline) static void deepest()
{
    Note n(3);
    throw Trouble{4321};
}

__declspec(noinline) static void middle()
{
    Note n(2);
    deepest();
    say("    WRONG - control came back from a throw\n");
}

__declspec(noinline) static void first_of_three()
{
    Note n(1);
    middle();
}

static int caught_across_frames()
{
    order = 0;
    try {
        first_of_three();
    } catch (const Trouble &t) {
        if (t.code != 4321) {
            say("    WRONG - the object did not survive the walk\n");
            return 0;
        }
        if (order != 321) {
            say("    WRONG - the destructors did not run innermost first\n");
            return 0;
        }
        say("    three frames unwound, innermost destructor first\n");
        return 1;
    }
    say("    WRONG - nothing caught it\n");
    return 0;
}

/* `throw;` - the same exception again. The catch it is standing in has
 * already taken this exception once, so offering it back would not be a
 * bug that announces itself, it would be a loop. */
__declspec(noinline) static void rethrower()
{
    try {
        throw Trouble{555};
    } catch (const Trouble &) {
        throw;
    }
    say("    WRONG - control came back from a rethrow\n");
}

static int rethrown_across_frames()
{
    try {
        rethrower();
    } catch (const Trouble &t) {
        if (t.code != 555) {
            say("    WRONG - the object did not survive the rethrow\n");
            return 0;
        }
        say("    the rethrow reached the next frame out\n");
        return 1;
    }
    say("    WRONG - nothing caught the rethrow\n");
    return 0;
}

/* And the harder one: the catch that takes it is in the same function as
 * the catch that rethrew. There is no frame to leave, so the search has
 * to resume in this very frame at a state outside the inner `try` - and
 * getting that wrong is how the inner catch takes its own rethrow for
 * ever. */
static int rethrown_in_one_frame()
{
    try {
        try {
            throw Trouble{777};
        } catch (const Trouble &) {
            throw;
        }
    } catch (const Trouble &t) {
        if (t.code != 777) {
            say("    WRONG - the object changed on the way out\n");
            return 0;
        }
        say("    the rethrow reached the enclosing try in the same frame\n");
        return 1;
    }
    say("    WRONG - nothing caught the rethrow\n");
    return 0;
}

extern "C" void start()
{
    int score = 0;
    out = GetStdHandle(STD_OUTPUT_HANDLE);

    say("  throwing and catching by type\n");
    score += caught_by_type();
    say("  destroying what is in between\n");
    score += destructor_ran();
    say("  catching anything at all\n");
    score += caught_anything();
    say("  declining in the inner block\n");
    score += inner_declines();
    say("  throwing from three frames down\n");
    score += caught_across_frames();
    say("  throwing again from inside a catch\n");
    score += rethrown_across_frames();
    say("  throwing again into the same frame\n");
    score += rethrown_in_one_frame();

    if (score == 7) {
        say("  all seven behaved\n");
        ExitProcess(7);
    }
    say("  not all of them behaved\n");
    ExitProcess((unsigned)(50 + score));
}
