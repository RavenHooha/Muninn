// Runs the tests in ehdll.dll and one of its own across the boundary,
// prints a line for each, and exits 7 when all of them behaved, or 50
// plus how many did. Built /MT like the library: each has its own copy
// of the Microsoft C++ runtime, as GameAssembly.dll and the Unity player
// each do.

#include <windows.h>

extern "C" __declspec(dllimport) int eh_run(int which);
extern "C" __declspec(dllimport) const char *eh_name(int which);
// C++ linkage: under /EHsc a call to an `extern "C"` function is taken
// to be one that cannot throw.
__declspec(dllimport) void eh_throw_wrapper(void);

struct Wrapper {
    void *ex;
};

static void say(const char *text) {
    DWORD wrote = 0, n = 0;
    while (text[n])
        n++;
    WriteFile(GetStdHandle(STD_OUTPUT_HANDLE), text, n, &wrote, NULL);
}

// Thrown by the library's runtime, with its type tables at offsets from
// the library's base; caught by this program's runtime, whose catch
// names the type at an offset from this program's.
static __declspec(noinline) int across(void) {
    try {
        eh_throw_wrapper();
    } catch (Wrapper &w) {
        return w.ex == (void *)0x1234;
    }
    return 0;
}

int main(void) {
    int passed = 0, total = 0;
    for (int i = 0;; i++) {
        const char *name = eh_name(i);
        if (name == 0)
            break;
        int ok = eh_run(i) == 1;
        total++;
        passed += ok;
        say(ok ? "  ehtest ok      " : "  ehtest FAILED  ");
        say(name);
        say("\r\n");
    }
    int ok = across();
    total++;
    passed += ok;
    say(ok ? "  ehtest ok      " : "  ehtest FAILED  ");
    say("thrown in the library, caught in the program\r\n");
    return passed == total ? 7 : 50 + passed;
}
