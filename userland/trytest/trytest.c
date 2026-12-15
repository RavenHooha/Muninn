/* A C program that catches a fault, which is the whole point.
 *
 * `__try`/`__except` is not a library call - the compiler emits a table
 * saying which addresses are guarded, which filter to ask, and where to
 * jump if the filter says yes, and names `__C_specific_handler` as the
 * thing that reads it. So this compiling at all proves nothing; it
 * running proves the entire arrangement: the kernel turning a fault into
 * an exception, the dispatcher walking the program's own frames, the
 * handler reading the compiler's table, and the unwind transferring
 * control back into the `__except` body.
 *
 * Deliberately no C runtime. Output goes through WriteConsoleA so the
 * program is as small as the thing being tested.
 */

#define WIN32_LEAN_AND_MEAN
/* `GetExceptionCode` is a compiler intrinsic, not a function - it reads
 * the code out of the exception being filtered, and only inside a
 * filter. The declaration comes from here. */
#include <excpt.h>

typedef unsigned long  DWORD;
typedef unsigned long long ULONG64;
typedef void *HANDLE;
typedef int BOOL;

__declspec(dllimport) HANDLE __stdcall GetStdHandle(DWORD which);
__declspec(dllimport) BOOL __stdcall WriteConsoleA(HANDLE h, const void *buf,
                                                   DWORD n, DWORD *written,
                                                   void *reserved);
__declspec(dllimport) void __stdcall ExitProcess(unsigned code);
__declspec(dllimport) void __stdcall RaiseException(DWORD code, DWORD flags,
                                                    DWORD count,
                                                    const ULONG64 *args);

#define STD_OUTPUT_HANDLE ((DWORD)-11)
#define EXCEPTION_EXECUTE_HANDLER 1
#define STATUS_ACCESS_VIOLATION 0xC0000005u

static HANDLE out;

static void say(const char *s)
{
    DWORD n = 0;
    const char *p = s;
    while (*p) p++;
    WriteConsoleA(out, s, (DWORD)(p - s), &n, 0);
}

/* Something the optimiser cannot fold away or prove unreachable. */
static volatile int *nowhere = 0;
static volatile int sink = 0;
static volatile int cleaned = 0;

/* A fault, caught. The filter asks what happened before deciding, which
 * is what a filter is for - "catch everything" is a special case of it
 * and not the interesting one. */
static int faulted_and_caught(void)
{
    __try {
        say("    about to touch nothing\n");
        *nowhere = 42;
        say("    NOT REACHED - the write did not fault\n");
        return 0;
    }
    __except (GetExceptionCode() == STATUS_ACCESS_VIOLATION
                  ? EXCEPTION_EXECUTE_HANDLER
                  : 0) {
        say("    caught the access violation\n");
        return 1;
    }
}

/* A `__finally`, which runs on the way out whether or not anything went
 * wrong - and which the unwind has to call rather than skip. */
static void with_cleanup(void)
{
    __try {
        say("    inside the guarded block\n");
        *nowhere = 7;
    }
    __finally {
        cleaned = 1;
        say("    the finally block ran\n");
    }
}

static int cleanup_ran_and_was_caught(void)
{
    __try {
        with_cleanup();
        return 0;
    }
    __except (EXCEPTION_EXECUTE_HANDLER) {
        say("    caught it after the cleanup\n");
        return cleaned;
    }
}

/* One a program raises itself, which takes the same path. */
static int raised_and_caught(void)
{
    __try {
        ULONG64 arg = 0x1234;
        say("    raising one on purpose\n");
        RaiseException(0xE0000001u, 0, 1, &arg);
        say("    NOT REACHED - the raise did not arrive\n");
        return 0;
    }
    __except (GetExceptionCode() == 0xE0000001u ? EXCEPTION_EXECUTE_HANDLER : 0) {
        say("    caught the raised one\n");
        return 1;
    }
}

/* Nested: the inner block declines, the outer one takes it. A filter
 * that returns zero must not be treated as a catch, which is the
 * mistake that makes every exception land in the first handler it
 * finds. */
static int inner_declines(void)
{
    __try {
        __try {
            *nowhere = 1;
            return 0;
        }
        __except (0) {
            say("    WRONG - the inner block should have declined\n");
            return 0;
        }
    }
    __except (EXCEPTION_EXECUTE_HANDLER) {
        say("    the outer block took what the inner one declined\n");
        return 1;
    }
}

void start(void)
{
    int score = 0;
    out = GetStdHandle(STD_OUTPUT_HANDLE);

    say("  catching a fault\n");
    score += faulted_and_caught();
    say("  running a finally block on the way out\n");
    score += cleanup_ran_and_was_caught();
    say("  raising one deliberately\n");
    score += raised_and_caught();
    say("  declining in the inner block\n");
    score += inner_declines();

    sink = score;
    if (score == 4) {
        say("  all four behaved\n");
        ExitProcess(7);
    }
    say("  not all of them behaved\n");
    ExitProcess((unsigned)(40 + score));
}
