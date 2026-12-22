// C++ exceptions from a GCC-built program, and across a GCC-built DLL.
//
// The Microsoft compiler's C++ exceptions are tables the system's own
// handler reads (THROWTST.EXE). GCC's are not: libgcc brings its own
// handler, and drives the system through four calls - `RaiseException`,
// `RtlUnwindEx`, `RtlVirtualUnwind`, `RtlLookupFunctionEntry` - in a
// pattern the Microsoft compiler never produces. A throw that passes a
// destructor raises a *second* exception from inside the unwind to stop
// at that destructor, and the landing pad that runs it starts a *new*
// unwind from where it is. DXVK is built this way, and that pattern is
// what Muninn did not survive.
//
// Ten things, each able to fail on its own. Exit code 7 when all ten
// behave; 50 plus the number that did otherwise.

#include <cstdio>
#include <cstring>
#include <stdexcept>

typedef void (*Mark)(char);
extern "C" __declspec(dllimport) void gt_throw_through(int n, Mark mark);
extern "C" __declspec(dllimport) int gt_catch_callback(void (*callback)(), Mark mark);
extern "C" __declspec(dllimport) long gt_create_device(Mark mark);

// The order destructors ran in, as a string.
static char trail[64];
static int marks;

static void mark(char c) {
    if (marks < 63)
        trail[marks++] = c;
    trail[marks] = 0;
}

static void clear() {
    marks = 0;
    trail[0] = 0;
}

struct Guard {
    char c;
    explicit Guard(char c) : c(c) {}
    ~Guard() { mark(c); }
};

struct Oops : std::runtime_error {
    int code;
    explicit Oops(int code) : std::runtime_error("oops"), code(code) {}
};

// Three frames, each owing a destructor. The mark after each call keeps
// them from being tail calls.
__attribute__((noinline)) static void level3(int v) {
    Guard g('3');
    if (v)
        throw v;
    mark('x');
}
__attribute__((noinline)) static void level2(int v) {
    Guard g('2');
    level3(v);
    mark('x');
}
__attribute__((noinline)) static void level1(int v) {
    Guard g('1');
    level2(v);
    mark('x');
}

// 1. Caught by type three frames out, the value intact, the destructors
//    run innermost first - and the catching frame's own guard, which is
//    outside the `try`, not run: the unwind stops at the frame.
__attribute__((noinline)) static bool by_type() {
    clear();
    Guard outer('o');
    try {
        level1(42);
    } catch (int v) {
        return v == 42 && std::strcmp(trail, "321") == 0;
    }
    return false;
}

// 2. `catch (...)` after a catch of the wrong type in the same frame.
__attribute__((noinline)) static bool ellipsis() {
    try {
        throw 3.5;
    } catch (int) {
        return false;
    } catch (...) {
        return true;
    }
    return false;
}

// 3. A std::exception subclass caught as std::exception, still itself.
__attribute__((noinline)) static bool by_base() {
    try {
        throw Oops(9);
    } catch (const std::exception &e) {
        const Oops *o = dynamic_cast<const Oops *>(&e);
        return std::strcmp(e.what(), "oops") == 0 && o && o->code == 9;
    }
    return false;
}

// 4. `throw;` from a catch, reaching the next catch out in another frame.
__attribute__((noinline)) static void rethrower() {
    try {
        level1(7);
    } catch (int) {
        mark('r');
        throw;
    }
    mark('x');
}
__attribute__((noinline)) static bool rethrow() {
    clear();
    try {
        rethrower();
    } catch (int v) {
        return v == 7 && std::strcmp(trail, "321r") == 0;
    }
    return false;
}

// 5. An inner catch of the wrong type, in a frame with a destructor,
//    declining - so the frame is cleaned up and the outer catch, by a
//    base class, gets it.
__attribute__((noinline)) static void wrong_catch() {
    Guard g('w');
    try {
        throw std::out_of_range("range");
    } catch (const std::invalid_argument &) {
        mark('x');
    }
    mark('x');
}
__attribute__((noinline)) static bool declines() {
    clear();
    try {
        wrong_catch();
    } catch (const std::logic_error &e) {
        return std::strcmp(e.what(), "range") == 0 && std::strcmp(trail, "w") == 0;
    }
    return false;
}

// 6. Thrown in the DLL four frames down, caught here; the DLL's
//    destructors ran on the way.
__attribute__((noinline)) static bool from_library() {
    clear();
    try {
        gt_throw_through(3, mark);
    } catch (const std::runtime_error &e) {
        return std::strcmp(e.what(), "from the library") == 0 && std::strcmp(trail, "abcd") == 0;
    }
    return false;
}

// 7. Thrown here, from a callback the DLL called, and caught in the DLL.
__attribute__((noinline)) static void callback() {
    Guard g('p');
    throw std::runtime_error("from the program");
}
__attribute__((noinline)) static bool into_library() {
    clear();
    return gt_catch_callback(callback, mark) == 1 && std::strcmp(trail, "pg") == 0;
}

// 8. DXVK's shape: thrown and caught inside the library, and the program
//    sees only E_FAIL.
__attribute__((noinline)) static bool within_library() {
    clear();
    return gt_create_device(mark) == (long)0x80004005 && std::strcmp(trail, "fc") == 0;
}

// 9. A throw inside a catch block, caught inside it.
__attribute__((noinline)) static bool nested() {
    bool inner = false;
    try {
        throw 1;
    } catch (int) {
        try {
            level1(2);
        } catch (int v) {
            inner = v == 2;
        }
    }
    return inner;
}

// 10. What the catching frame kept in registers across the call is still
//     there afterwards, and a frame with `alloca` in it - found through
//     its frame pointer - is caught in.
__attribute__((noinline)) static bool registers(int n) {
    char *buffer = (char *)__builtin_alloca(n);
    std::memset(buffer, 'k', n);
    volatile int seed = n;
    long a = seed * 3, b = seed * 5, c = seed * 7, d = seed * 11;
    long e = seed * 13, f = seed * 17, g = seed * 19;
    try {
        level1(1);
    } catch (int) {
    }
    return a + b + c + d + e + f + g == n * 75 && buffer[n - 1] == 'k';
}

int main() {
    struct {
        const char *what;
        bool (*test)();
    } tests[] = {
        {"caught by type, destructors innermost first", by_type},
        {"catch (...) after a catch of another type", ellipsis},
        {"a std::exception subclass caught by its base", by_base},
        {"throw; reaching the next catch out", rethrow},
        {"an inner catch of the wrong type declining", declines},
        {"thrown in the DLL, caught in the program", from_library},
        {"thrown in the program, caught in the DLL", into_library},
        {"thrown and caught in the DLL (DXVK's shape)", within_library},
        {"a throw inside a catch block", nested},
    };
    int passed = 0;
    for (auto &t : tests) {
        bool ok = t.test();
        std::printf("gcctest: %-46s %s\n", t.what, ok ? "ok" : "FAILED");
        passed += ok;
    }
    bool ok = registers(40);
    std::printf("gcctest: %-46s %s\n", "registers kept across a catch, alloca frame", ok ? "ok" : "FAILED");
    passed += ok;

    std::printf("gcctest: %d of 10\n", passed);
    std::fflush(stdout);
    return passed == 10 ? 7 : 50 + passed;
}
