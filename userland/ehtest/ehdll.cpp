// The Microsoft C++ runtime's own exception handling, linked statically
// into a DLL, run against Muninn's dispatcher.
//
// This is the shape of GameAssembly.dll, IL2CPP's output for Monsters &
// Memories: a library built /MT, so `_CxxThrowException`,
// `__CxxFrameHandler4`, `__CxxCallCatchBlock`, `__C_specific_handler`
// and `longjmp` are Microsoft's code inside the library, and what they
// get from the system is kernel32's: RaiseException, RtlPcToFileHeader,
// RtlUnwindEx, RtlVirtualUnwind, RtlLookupFunctionEntry,
// RtlCaptureContext. Every other C++ test here imports its exception
// functions from Muninn's own shim, which run catch blocks their own
// way; this one is the first whose throw and catch are Microsoft's
// end to end.
//
// Each test returns 1 when it behaved as on Windows - `ehtest.exe` is
// run on Windows as well as on Muninn, and every one passes there.

#include <windows.h>
#include <setjmp.h>
#include <malloc.h>

extern "C" void clobber_and_throw(void);

// Called through a pointer of C++ type. Under /EHsc the compiler takes a
// direct call to an `extern "C"` function as one that cannot throw, and
// drops the try block around it - and then nothing catches, on Windows
// as anywhere.
static void (*volatile g_clobber)(void) = clobber_and_throw;

// What IL2CPP throws: a small struct wrapping a pointer to the managed
// exception, caught by reference.
struct Wrapper {
    void *ex;
};

struct Base {
    int code;
    virtual ~Base() {}
};
struct Derived : Base {
    int extra;
};

static volatile int g_dtors;
static volatile int g_finally;

struct Counted {
    int v;
    Counted(int v) : v(v) {}
    ~Counted() { g_dtors = g_dtors + 1; }
};

__declspec(dllexport) __declspec(noinline) void eh_throw_wrapper(void) {
    Wrapper w;
    w.ex = (void *)0x1234;
    throw w;
}

static __declspec(noinline) void thrower(int depth) {
    Counted c(depth);
    if (depth == 0)
        eh_throw_wrapper();
    thrower(depth - 1);
    g_dtors = g_dtors + 100; // never reached
}

// Called from the assembly helper once it has put garbage in every
// callee-saved register.
extern "C" __declspec(noinline) void thrower_c(void) {
    thrower(2);
}

// 1. By type, three frames deep, past three destructors - the crash.
static __declspec(noinline) int by_type(void) {
    g_dtors = 0;
    try {
        thrower(2);
    } catch (Wrapper &w) {
        return w.ex == (void *)0x1234 && g_dtors == 3;
    }
    return 0;
}

// 2. A derived class caught as its base.
static __declspec(noinline) void throw_derived(void) {
    Derived d;
    d.code = 7;
    d.extra = 9;
    throw d;
}
static __declspec(noinline) int by_base(void) {
    try {
        throw_derived();
    } catch (Wrapper &) {
        return 0;
    } catch (Base &b) {
        return b.code == 7;
    }
    return 0;
}

// 3. catch (...) takes a C++ exception it names nothing of.
static __declspec(noinline) void throw_int(int v) { throw v; }
static __declspec(noinline) int ellipsis(void) {
    try {
        throw_int(3);
    } catch (...) {
        return 1;
    }
    return 0;
}

// 4. `throw;` from a catch block, caught a frame further out: the walk
// from inside a catch has to go from the catch to the function holding
// it and on, as it does through the frame Windows runs a catch from.
static volatile int g_inner;
static __declspec(noinline) void rethrower(void) {
    try {
        thrower(1);
    } catch (Wrapper &) {
        g_inner = 1;
        throw;
    }
}
static __declspec(noinline) int rethrow_outward(void) {
    g_inner = 0;
    try {
        rethrower();
    } catch (Wrapper &w) {
        return g_inner == 1 && w.ex == (void *)0x1234;
    }
    return 0;
}

// 5. A new exception thrown inside a catch block, caught outside.
static __declspec(noinline) int throw_in_catch(void) {
    try {
        try {
            thrower(0);
        } catch (Wrapper &) {
            throw_int(42);
        }
    } catch (int x) {
        return x == 42;
    }
    return 0;
}

// 6. Registers after a catch. The catching function has a frame
// register (the `alloca` makes one, and moves rsp away from it - which a
// funclet's frame argument has to see through) and a local its catch
// block writes. Its caller holds values in callee-saved registers -
// XMM6 to XMM15 among them - across the call, which the catching
// function never touches and so never saves: they reach the continuation
// only if the unwind restored them from where the assembly helper, which
// filled every one of them with garbage before the throw, saved them.
static volatile int g_size = 0x240;
static volatile double g_seed = 1.5;
static volatile long long g_iseed = 3;
static __declspec(noinline) int catches(void) {
    char *room = (char *)_alloca(g_size);
    room[0] = 1;
    room[g_size - 1] = 2;
    int seen = 0;
    try {
        g_clobber();
    } catch (Wrapper &w) {
        seen = w.ex == (void *)0x1234 ? 1 : 0;
    }
    return seen && room[0] == 1 && room[g_size - 1] == 2;
}
static __declspec(noinline) int registers_kept(void) {
    double a = g_seed * 3, b = g_seed * 5, c = g_seed * 7, d = g_seed * 11, e = g_seed * 13;
    double f = g_seed * 17, g = g_seed * 19, h = g_seed * 23, i = g_seed * 29, j = g_seed * 31;
    long long k = g_iseed * 3, l = g_iseed * 5, m = g_iseed * 7, n = g_iseed * 11;
    long long o = g_iseed * 13, p = g_iseed * 17, q = g_iseed * 19;
    int seen = catches();
    return seen && a == 4.5 && b == 7.5 && c == 10.5 && d == 16.5 && e == 19.5 && f == 25.5 &&
           g == 28.5 && h == 34.5 && i == 43.5 && j == 46.5 && k == 9 && l == 15 && m == 21 &&
           n == 33 && o == 39 && p == 51 && q == 57;
}

// 7. The same with a stack cookie: a local array makes the compiler
// name __GSHandlerCheck_EH4, which checks the cookie at the
// establisher frame and then calls __CxxFrameHandler4.
static __declspec(noinline) int with_cookie(void) {
    volatile char buffer[64];
    for (int i = 0; i < 64; i++)
        buffer[i] = (char)i;
    try {
        thrower(1);
    } catch (Wrapper &w) {
        return w.ex == (void *)0x1234 && buffer[63] == 63;
    }
    return 0;
}

// 8. Structured exceptions, through this library's own
// __C_specific_handler: a fault caught by a filter that asks what it
// was, and a __finally run by a C++ throw unwinding past it.
static __declspec(noinline) int fault(void) {
    __try {
        *(volatile int *)0 = 1;
    } __except (GetExceptionCode() == EXCEPTION_ACCESS_VIOLATION ? EXCEPTION_EXECUTE_HANDLER
                                                                  : EXCEPTION_CONTINUE_SEARCH) {
        return 1;
    }
    return 0;
}
static __declspec(noinline) void finally_then_throw(void) {
    __try {
        thrower(0);
    } __finally {
        g_finally = g_finally + 1;
    }
}
static __declspec(noinline) int structured(void) {
    g_finally = 0;
    int ok = fault();
    try {
        finally_then_throw();
    } catch (Wrapper &) {
        ok = ok && g_finally == 1;
        return ok;
    }
    return 0;
}

// 9. longjmp, which on x64 unwinds (STATUS_LONGJUMP) and so runs the
// __finally blocks on the way, and lands with setjmp's registers.
static jmp_buf g_jump;
static __declspec(noinline) void jump_inner(void) {
    __try {
        longjmp(g_jump, 5);
    } __finally {
        g_finally = g_finally + 1;
    }
}
static __declspec(noinline) int long_jump(void) {
    g_finally = 0;
    volatile int got = setjmp(g_jump);
    if (got == 0) {
        jump_inner();
        return 0;
    }
    return got == 5 && g_finally == 1;
}

// 10. A stack walk from inside a filter, which runs inside the
// dispatcher: every frame from the filter back to the raising function
// has a function entry - the system's own included - and unwinding each
// arrives at the function that raised. This is the walk a crash handler
// makes.
static volatile int g_walked;
static volatile int g_after;
static __declspec(noinline) void raiser(void) {
    RaiseException(0xE0001234, 0, 0, NULL);
    // Something after the call, so that it is a call and not a jump -
    // a tail call would leave no frame of this function to arrive at.
    g_after = 1;
}
static __declspec(noinline) int walk_from_here(void) {
    CONTEXT ctx;
    RtlCaptureContext(&ctx);
    DWORD64 base = 0;
    PRUNTIME_FUNCTION target = RtlLookupFunctionEntry((DWORD64)&raiser, &base, NULL);
    for (int i = 0; i < 64; i++) {
        PRUNTIME_FUNCTION f = RtlLookupFunctionEntry(ctx.Rip, &base, NULL);
        if (f == NULL)
            return 0;
        if (f == target)
            return 1;
        PVOID data;
        DWORD64 establisher;
        RtlVirtualUnwind(UNW_FLAG_NHANDLER, base, ctx.Rip, f, &ctx, &data, &establisher, NULL);
        if (ctx.Rip == 0)
            return 0;
    }
    return 0;
}
static int walk_filter(void) {
    g_walked = walk_from_here();
    return EXCEPTION_EXECUTE_HANDLER;
}
static __declspec(noinline) int walk_in_filter(void) {
    g_walked = 0;
    __try {
        raiser();
    } __except (walk_filter()) {
        return g_walked;
    }
    return 0;
}

// 11. Which image an address is in - the call `_CxxThrowException`
// makes about the thrown type, which answered only for the program and
// so made every throw from a library uncatchable by that library.
static __declspec(noinline) int file_header(void) {
    HMODULE self = NULL;
    GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                       (LPCWSTR)&file_header, &self);
    PVOID base = NULL;
    PVOID got = RtlPcToFileHeader((PVOID)&eh_throw_wrapper, &base);
    PVOID program = NULL;
    RtlPcToFileHeader((PVOID)GetModuleHandleW(NULL), &program);
    return self != NULL && got == (PVOID)self && base == (PVOID)self && program == (PVOID)GetModuleHandleW(NULL);
}

// 12. A back trace from here reaches the program that called in.
static __declspec(noinline) int back_trace(void) {
    PVOID frames[32];
    USHORT n = RtlCaptureStackBackTrace(0, 32, frames, NULL);
    HMODULE program = GetModuleHandleW(NULL);
    for (USHORT i = 0; i < n; i++) {
        PVOID base = NULL;
        RtlPcToFileHeader(frames[i], &base);
        if (base == (PVOID)program)
            return n > 1;
    }
    return 0;
}

extern "C" __declspec(dllexport) const char *eh_name(int which) {
    static const char *names[] = {
        "by type past three destructors",
        "a derived class caught as its base",
        "catch (...)",
        "throw; caught a frame further out",
        "a throw inside a catch block",
        "frame register, a local, and callee-saved registers kept",
        "a catch behind a stack cookie",
        "a fault caught by a filter, a __finally run by a throw",
        "longjmp runs __finally and lands",
        "a walk from inside a filter reaches the raiser",
        "RtlPcToFileHeader answers for a library",
        "a back trace reaches the program",
    };
    return which >= 0 && which < 12 ? names[which] : 0;
}

extern "C" __declspec(dllexport) int eh_run(int which) {
    switch (which) {
    case 0: return by_type();
    case 1: return by_base();
    case 2: return ellipsis();
    case 3: return rethrow_outward();
    case 4: return throw_in_catch();
    case 5: return registers_kept();
    case 6: return with_cookie();
    case 7: return structured();
    case 8: return long_jump();
    case 9: return walk_in_filter();
    case 10: return file_header();
    case 11: return back_trace();
    }
    return -1;
}
