"""Whether the kernel asks for memory in a way that can be refused.

    python3 -I tools/polite.py

`vec![0; n]`, `with_capacity(n)`, `resize(n)` and `reserve(n)` stop the
machine when there is no block of `n`. That is right for what the kernel
cannot go on without, and wrong for a size that a file, a program or a
screen decides: the laptop stopped three times in five days for want of 14,
22 and 227 MB asked for like that (MISTAKES.md, 2026-12-25 to 12-29).

So each of these in kernel/src has to be one of

- a size that is a constant of at most a megabyte;
- a size cut to one: `n.min(CONSTANT)` round the whole of it;
- as long as something that is there already: `x.len()`;
- on a line, or under one, that says what bounds it: `// at most <what>`.

Anything else is to be `heap::zeroed`, `heap::filled` or `try_reserve`,
which can say no. It does not see `collect`, `extend` or `push`, which grow
by what is there.
"""

import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SRC = os.path.join(ROOT, "kernel", "src")
# The checks at boot, and tables written by a tool.
SKIP = {"main.rs", "winchecks.rs", "bench.rs"}
MOST = 1 << 20
# `reserve` with one argument is a vector's; the card's memory has one of its
# own with more, which can say no.
ASKS = re.compile(r"vec!\s*\[|\bwith_capacity\(|(?<!try_)\breserve(?:_exact)?\(|\.resize\(|\bPages::zeroed\(")
CONST = re.compile(r"\bconst\s+([A-Z][A-Z0-9_]*)\s*:\s*(?:usize|u64|u32)\s*=\s*([^;]+);")
SAYS = re.compile(r"//.*\bat most\b", re.I)


def closing(s, at, pair):
    """Where the bracket opened just before `at` closes."""
    depth = 1
    while at < len(s) and depth:
        depth += (s[at] == pair[0]) - (s[at] == pair[1])
        at += 1
    return at - 1


def parts(s):
    """Split at the top level, by commas or a semicolon."""
    out, depth, last = [], 0, 0
    for i, c in enumerate(s):
        depth += (c in "([{") - (c in ")]}")
        if depth == 0 and c in ",;":
            out.append(s[last:i])
            last = i + 1
    return [p.strip() for p in out + [s[last:]]]


def value(e, consts, depth=0):
    """The number an expression of constants comes to, or None."""
    if depth > 8:
        return None
    e = re.sub(r"\s+as\s+(?:usize|u64|u32)\b", "", e)
    e = re.sub(r"\b(?:crate|super|self|Self)::|\b[a-z_][a-z0-9_]*::(?=[A-Z])", "", e)
    e = re.sub(r"(?<=\d)_(?=\d)|(?<=\d)(?:usize|u64|u32)\b", "", e)

    def known(m):
        v = consts.get(m.group(0))
        n = value(v, consts, depth + 1) if isinstance(v, str) else v
        return "?" if n is None else str(n)

    e = re.sub(r"\b[A-Z][A-Z0-9_]*\b", known, e)
    if not re.fullmatch(r"[0-9a-fxA-F+\-*/()<>\s]+", e) or not e.strip():
        return None
    try:
        return int(eval(e.replace("/", "//"), {"__builtins__": {}}))
    except (SyntaxError, ZeroDivisionError, TypeError, ValueError, NameError):
        return None


def fine(size, consts):
    n = value(size, consts)
    if n is not None:
        return n <= MOST
    cut = re.fullmatch(r"(.*)\.min\(([^()]*(?:\([^()]*\)[^()]*)*)\)(?:\s*as\s+usize)?", size, re.S)
    if cut and size.count("(") == size.count(")"):
        n = value(cut.group(2), consts)
        # Round the whole: what is before it may not have an operator left
        # open at the top.
        whole = not re.search(r"[+*]|<<", re.sub(r"\([^()]*(?:\([^()]*(?:\([^()]*\)[^()]*)*\)[^()]*)*\)", "", cut.group(1)))
        if n is not None and n <= MOST and whole:
            return True
    cut = re.fullmatch(r"([A-Z][A-Z0-9_]*)\.min\(.*\)", size, re.S)
    if cut and (value(cut.group(1), consts) or MOST + 1) <= MOST:
        return True
    # As long as something that is there, and a few bytes.
    return re.fullmatch(r"(?:\d+ \+ )?&?[\w.\[\]&*]+\.len\(\)(?: \+ \d+)?", size) is not None


def main():
    every, texts = {}, {}
    for name in sorted(os.listdir(SRC)):
        if name.endswith(".rs"):
            t = open(os.path.join(SRC, name), encoding="utf-8").read().replace("\r\n", "\n")
            texts[name] = t
            for m in CONST.finditer(t):
                every.setdefault(m.group(1), m.group(2).strip())
    bad = sites = 0
    for name, t in texts.items():
        if name in SKIP or name.endswith("_table.rs"):
            continue
        consts = dict(every)
        consts.update({m.group(1): m.group(2).strip() for m in CONST.finditer(t)})
        lines = t.split("\n")
        # Comments and strings out of the way, line for line.
        code = re.sub(r"//[^\n]*", lambda m: " " * len(m.group(0)), t)
        for m in ASKS.finditer(code):
            opens = code[m.end() - 1]
            end = closing(code, m.end(), (opens, {"[": "]", "(": ")"}[opens]))
            inside = parts(code[m.end():end])
            if opens == "[" and ";" not in code[m.end():end]:
                continue        # a list of things, written out
            size = inside[1] if opens == "[" else inside[0]
            asks = m.group(0)
            if not size or "&mut self" in size or "&self" in size:
                continue
            if "reserve" in asks and len(inside) != 1 or "resize" in asks and re.fullmatch(r"[a-z]\w*", inside[-1]):
                continue        # not a vector's: `reserve(bytes, align)`, `resize(width, height)`
            sites += 1
            line = t.count("\n", 0, m.start())
            if "#[cfg(test)]" in t[:m.start()] and t.rfind("#[cfg(test)]", 0, m.start()) > t.rfind("\n}\n", 0, m.start()):
                continue
            # A name is as good as what it was given a few lines above.
            called = re.fullmatch(r"(\w+)(?:\s+as\s+usize)?", size)
            given = called and re.findall(r"\blet\s+(?:mut\s+)?" + called.group(1) + r"\s*(?::[^=]+)?=\s*([^;]+);",
                                        "\n".join(code.split("\n")[max(0, line - 9):line + 1]))
            if given and fine(re.sub(r"\s+as\s+usize$", "", given[-1].strip()), consts):
                continue
            if fine(size, consts) or any(SAYS.search(l) for l in lines[max(0, line - 2):line + 1]):
                continue
            bad += 1
            print(f"  kernel/src/{name}:{line + 1}: {' '.join(size.split())[:70]}")
    if bad:
        print(f"polite: {bad} of {sites} can stop the machine: say what bounds them (`// at most ...`), or ask with heap::zeroed")
    else:
        print(f"polite: {sites} places ask for memory of some size, and each is bounded")
    return bad != 0


sys.exit(main())
