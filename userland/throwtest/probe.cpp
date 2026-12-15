// A probe, not the test: compiled only to read what the compiler emits
// for a throw and a catch, so the structures this project parses are
// the ones that actually turn up rather than the ones a document
// describes.
struct Thing { int a; int b; };
struct WithDtor { int v; ~WithDtor(); };

extern "C" void sink(int);

int probe(int x)
{
    try {
        WithDtor local{x};
        if (x > 0) throw Thing{x, x + 1};
        sink(1);
        return 0;
    } catch (const Thing &t) {
        sink(t.a);
        return 1;
    } catch (int n) {
        sink(n);
        return 2;
    } catch (...) {
        sink(99);
        return 3;
    }
}
