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
#include <thread>
#include <mutex>
#include <condition_variable>
#include <new>

typedef unsigned long  DWORD;
typedef void *HANDLE;
typedef int BOOL;

extern "C" {
__declspec(dllimport) HANDLE __stdcall GetStdHandle(DWORD which);
__declspec(dllimport) BOOL __stdcall WriteConsoleA(HANDLE h, const void *buf,
                                                   DWORD n, DWORD *written,
                                                   void *reserved);
__declspec(dllimport) void __stdcall ExitProcess(unsigned code);
__declspec(dllimport) void __stdcall Sleep(unsigned ms);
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

/* std::mutex, which the standard library does not build on Win32 locks
 * directly - it calls `_Mtx_lock` and friends, the C11 threads
 * interface, and those are what this project answers. Two threads, each
 * adding under the lock, so a lock that does not lock shows up as a
 * count that is wrong. */
static std::mutex counter_lock;
static int counter;

static void add_a_thousand()
{
    for (int i = 0; i < 1000; i++) {
        std::lock_guard<std::mutex> hold(counter_lock);
        counter++;
    }
}

static int two_threads_under_a_mutex()
{
    counter = 0;
    std::thread a(add_a_thousand);
    std::thread b(add_a_thousand);
    a.join();
    b.join();
    if (counter != 2000) {
        say("    WRONG - the count came out wrong, so the lock did not hold\n");
        return 0;
    }
    say("    two thousand increments from two threads, none lost\n");
    return 1;
}

/* A condition variable, waited on with a predicate - which is the form
 * that survives a spurious wake and the only form worth having. */
static std::mutex ready_lock;
static std::condition_variable ready;
static bool handed_over;

static int one_thread_waits_for_another()
{
    handed_over = false;
    std::thread giver([]{
        {
            std::lock_guard<std::mutex> hold(ready_lock);
            handed_over = true;
        }
        ready.notify_one();
    });
    {
        std::unique_lock<std::mutex> hold(ready_lock);
        ready.wait(hold, []{ return handed_over; });
    }
    giver.join();
    if (!handed_over) {
        say("    WRONG - the wait returned before it was handed over\n");
        return 0;
    }
    say("    one thread waited and another woke it\n");
    return 1;
}

/* std::call_once from both threads at once: it has to run exactly once,
 * and the other caller has to wait rather than carry on. */
static std::once_flag once;
static int ran;
static int called_in_the_middle;

static int call_once_runs_once()
{
    ran = 0;
    called_in_the_middle = 0;
    std::thread a([]{ std::call_once(once, []{ Sleep(5); ran++; }); called_in_the_middle += ran; });
    std::thread b([]{ std::call_once(once, []{ Sleep(5); ran++; }); called_in_the_middle += ran; });
    a.join();
    b.join();
    if (ran != 1) {
        say("    WRONG - it ran more than once\n");
        return 0;
    }
    if (called_in_the_middle != 2) {
        say("    WRONG - a caller carried on before it had finished\n");
        return 0;
    }
    say("    called once from two threads, and both waited for it\n");
    return 1;
}

/* The other throwers. `_Xout_of_range` has been the only one ever to
 * fire, and the rest were written at the same time from the same
 * template - which is exactly the arrangement where one of them is
 * wrong and nothing says so. A vector asked to reserve more than it
 * could ever hold throws `length_error`; `operator new` asked for more
 * memory than the machine has throws `bad_alloc`. Different classes and
 * different chains of base class, the same code underneath. */
static int length_error_from_the_library()
{
    std::vector<int> v;
    try {
        v.reserve(static_cast<std::size_t>(-1) / 2);
    } catch (const std::length_error &e) {
        say("    caught length_error: ");
        say(e.what());
        say("\n");
        return 1;
    } catch (const std::exception &) {
        say("    WRONG - caught, but not as length_error\n");
        return 0;
    }
    say("    WRONG - reserving the impossible threw nothing\n");
    return 0;
}

static int bad_alloc_when_the_heap_says_no()
{
    try {
        void *huge = ::operator new(static_cast<std::size_t>(1) << 42);
        if (huge != nullptr) {
            say("    WRONG - four terabytes were handed over\n");
            return 0;
        }
    } catch (const std::bad_alloc &e) {
        say("    caught bad_alloc: ");
        say(e.what());
        say("\n");
        return 1;
    } catch (const std::exception &) {
        say("    WRONG - caught, but not as bad_alloc\n");
        return 0;
    }
    say("    WRONG - nothing was thrown\n");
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
    say("  two threads under a std::mutex\n");
    score += two_threads_under_a_mutex();
    say("  a std::condition_variable\n");
    score += one_thread_waits_for_another();
    say("  std::call_once from two threads\n");
    score += call_once_runs_once();
    say("  reserving more than could ever fit\n");
    score += length_error_from_the_library();
    say("  asking for four terabytes\n");
    score += bad_alloc_when_the_heap_says_no();

    if (score == 9) {
        say("  all nine behaved\n");
        ExitProcess(7);
    }
    say("  not all of them behaved\n");
    ExitProcess((unsigned)(50 + score));
}
