// The library half of GCCTEST.EXE: C++ built by GCC, the way DXVK's
// d3d11.dll is - MinGW-w64, SEH unwinding, libstdc++ and libgcc linked
// in statically, so this DLL carries its own copy of the whole
// exception runtime and its own personality routine, exactly as DXVK
// does.
//
// Three shapes a throw takes across a library boundary:
//
// - thrown here and caught in the program, with destructors to run in
//   this library's frames on the way;
// - thrown in the program (through a callback) and caught here;
// - thrown and caught here, with the program seeing only a return code -
//   which is DXVK's `D3D11CreateDevice` when there is no usable adapter.

#include <cstring>
#include <stdexcept>
#include <string>

typedef void (*Mark)(char);

// Runs its mark on the way out, so the order destructors ran in can be
// read back as a string.
struct Guard {
    Mark mark;
    char c;
    ~Guard() { mark(c); }
};

// `n` frames deep, each with a guard, then a throw. The call after the
// recursion is what stops the compiler turning it into a loop or a tail
// call - each level has to be a real frame with a real cleanup.
__attribute__((noinline)) static void deep(int n, Mark mark) {
    Guard g{mark, char('a' + n)};
    if (n == 0)
        throw std::runtime_error("from the library");
    deep(n - 1, mark);
    mark('x');
}

extern "C" __declspec(dllexport) void gt_throw_through(int n, Mark mark) {
    deep(n, mark);
    mark('x');
}

// The program's callback throws; this catches it by base class.
extern "C" __declspec(dllexport) int gt_catch_callback(void (*callback)(), Mark mark) {
    try {
        Guard g{mark, 'g'};
        callback();
        return 0;
    } catch (const std::exception &e) {
        return std::strcmp(e.what(), "from the program") == 0 ? 1 : 2;
    } catch (...) {
        return 3;
    }
}

// DXVK's own error type, which is not a std::exception: a class holding a
// message, thrown by value from deep inside device creation and caught by
// const reference at the API boundary.
class DxvkError {
public:
    explicit DxvkError(std::string message) : m_message(std::move(message)) {}
    const std::string &message() const { return m_message; }
private:
    std::string m_message;
};

__attribute__((noinline)) static void find_adapter(Mark mark) {
    Guard g{mark, 'f'};
    std::string why = "no adapter";
    throw DxvkError(why);
}

__attribute__((noinline)) static void create_device(Mark mark) {
    Guard g{mark, 'c'};
    std::string name = "device";
    find_adapter(mark);
    mark('x');
}

// What `D3D11CreateDevice` does with it: catch, and say E_FAIL.
extern "C" __declspec(dllexport) long gt_create_device(Mark mark) {
    try {
        create_device(mark);
        return 0;
    } catch (const DxvkError &e) {
        return e.message() == "no adapter" ? (long)0x80004005 : 1;
    }
}
