// A probe for the compressed exception tables, read rather than guessed.
//
// Compiled WITHOUT /d2FH4-, so the compiler emits __CxxFrameHandler4 and
// its variable-length tables. The point is the listing, not the program:
// what the handler has to read is data, and the only certainly correct
// description of it is the bytes this compiler puts in the object file.
struct Small { int a; };
struct Big { long long a, b, c; };

struct WithDtor {
    int n;
    WithDtor(int v);
    ~WithDtor();
};

void sink(int);
void thrower();

int probe() {
    int total = 0;
    try {
        WithDtor between(7);
        try {
            thrower();
        } catch (const Small &s) {
            total += s.a;
        }
        sink(between.n);
    } catch (const Big &b) {
        total += (int)b.a;
    } catch (...) {
        total += 1000;
    }
    return total;
}
