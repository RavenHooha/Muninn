//! `UnDecorateSymbolName`: Microsoft C++ decorated names back into C++.
//!
//! The scheme is Microsoft's and is documented only in part, so this
//! covers what a crash report or a log is likely to be handed: functions
//! and variables at namespace scope and in classes, constructors,
//! destructors and operators, the built-in types, pointers and
//! references, classes, structs, unions and enums, templates over types
//! and integers, and the back-references that stand in for a name or a
//! type seen before. What it does not cover - function pointers, arrays,
//! member pointers, thunks, string literals, RTTI descriptors, local
//! scopes - fails the parse, and a failed parse hands the input back
//! unchanged. That is what callers expect of a name the library cannot
//! read: they print whatever comes back.
//!
//! The text produced follows Microsoft's own: `public: int __cdecl
//! a::b(int) __ptr64`, `char const * __ptr64`, arguments separated by a
//! comma with no space, and `const` against the closing parenthesis.
//!
//! Strings are built in one fixed store, by appending: each part parsed
//! is appended, and a part made of parts is the parts copied again in the
//! right order. A name too long for the store fails like any other name
//! this cannot read.

pub const NO_MS_KEYWORDS: u32 = 0x0002;
pub const NO_FUNCTION_RETURNS: u32 = 0x0004;
pub const NO_ALLOCATION_LANGUAGE: u32 = 0x0010;
pub const NO_MS_THISTYPE: u32 = 0x0020;
pub const NO_CV_THISTYPE: u32 = 0x0040;
pub const NO_ACCESS_SPECIFIERS: u32 = 0x0080;
pub const NO_MEMBER_TYPE: u32 = 0x0200;
pub const NAME_ONLY: u32 = 0x1000;
pub const NO_ARGUMENTS: u32 = 0x2000;

const STORE: usize = 3072;
const BACKREFS: usize = 10;
const PARTS: usize = 24;

#[derive(Clone, Copy, Default)]
struct Str {
    at: u16,
    len: u16,
}

#[derive(Clone, Copy)]
struct Backrefs {
    names: [Str; BACKREFS],
    name_count: usize,
    types: [Str; BACKREFS],
    type_count: usize,
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
    flags: u32,
    store: [u8; STORE],
    used: usize,
    refs: Backrefs,
}

/// Which special member the first part of a name was.
#[derive(Clone, Copy, PartialEq)]
enum Special {
    None,
    Constructor,
    Destructor,
    Conversion,
    Table,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> u8 {
        self.s.get(self.i).copied().unwrap_or(0)
    }

    fn next(&mut self) -> Option<u8> {
        let c = *self.s.get(self.i)?;
        self.i += 1;
        Some(c)
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == c {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn eat_all(&mut self, text: &[u8]) -> bool {
        if self.s[self.i..].starts_with(text) {
            self.i += text.len();
            true
        } else {
            false
        }
    }

    fn has(&self, flag: u32) -> bool {
        self.flags & flag != 0
    }

    fn get(&self, s: Str) -> &[u8] {
        &self.store[s.at as usize..s.at as usize + s.len as usize]
    }

    fn mark(&self) -> usize {
        self.used
    }

    fn done(&self, from: usize) -> Str {
        Str { at: from as u16, len: (self.used - from) as u16 }
    }

    fn push(&mut self, text: &[u8]) -> Option<()> {
        let end = self.used.checked_add(text.len())?;
        if end > STORE {
            return None;
        }
        self.store[self.used..end].copy_from_slice(text);
        self.used = end;
        Some(())
    }

    /// Appends a string already in the store. It always lies wholly
    /// before the end, so copying forwards is safe.
    fn copy(&mut self, s: Str) -> Option<()> {
        let end = self.used.checked_add(s.len as usize)?;
        if end > STORE {
            return None;
        }
        self.store.copy_within(s.at as usize..s.at as usize + s.len as usize, self.used);
        self.used = end;
        Some(())
    }

    fn literal(&mut self, text: &[u8]) -> Option<Str> {
        let from = self.mark();
        self.push(text)?;
        Some(self.done(from))
    }

    fn ends_with(&self, c: u8) -> bool {
        self.used > 0 && self.store[self.used - 1] == c
    }

    // ---- names -------------------------------------------------------

    fn remember_name(&mut self, s: Str) {
        if self.refs.name_count < BACKREFS {
            self.refs.names[self.refs.name_count] = s;
            self.refs.name_count += 1;
        }
    }

    /// An identifier up to its `@`.
    fn simple_name(&mut self) -> Option<Str> {
        let from = self.mark();
        loop {
            let c = self.next()?;
            if c == b'@' {
                break;
            }
            self.push(&[c])?;
        }
        if self.used == from {
            return None;
        }
        let s = self.done(from);
        self.remember_name(s);
        Some(s)
    }

    /// One part of a qualified name after the first: a scope.
    fn scope(&mut self) -> Option<Str> {
        let c = self.peek();
        if c.is_ascii_digit() {
            self.i += 1;
            let k = (c - b'0') as usize;
            return (k < self.refs.name_count).then(|| self.refs.names[k]);
        }
        if self.eat_all(b"?$") {
            return self.template_name();
        }
        if self.eat_all(b"?A0x") {
            // An anonymous namespace, named by a hash that means nothing
            // to a reader.
            while self.next()? != b'@' {}
            let s = self.literal(b"`anonymous namespace'")?;
            self.remember_name(s);
            return Some(s);
        }
        if c == b'?' {
            // A local scope or a nested function name.
            return None;
        }
        self.simple_name()
    }

    /// `name<args>` after `?$`. The arguments have back-references of
    /// their own, and the whole is remembered as one name outside them.
    fn template_name(&mut self) -> Option<Str> {
        let outer = self.refs;
        self.refs.name_count = 0;
        self.refs.type_count = 0;
        let name = if self.peek() == b'?' { None } else { self.simple_name() }?;
        let mut args = [Str::default(); PARTS];
        let mut n = 0;
        loop {
            if self.eat(b'@') {
                break;
            }
            if self.eat_all(b"$$V") || self.eat_all(b"$$Z") {
                // An empty parameter pack.
                continue;
            }
            if n == PARTS {
                return None;
            }
            args[n] = if self.eat_all(b"$0") {
                self.integer()?
            } else {
                self.argument()?
            };
            n += 1;
        }
        self.refs = outer;
        let from = self.mark();
        self.copy(name)?;
        self.push(b"<")?;
        for (k, a) in args[..n].iter().enumerate() {
            if k > 0 {
                self.push(b",")?;
            }
            self.copy(*a)?;
        }
        if self.ends_with(b'>') {
            self.push(b" ")?;
        }
        self.push(b">")?;
        let s = self.done(from);
        self.remember_name(s);
        Some(s)
    }

    /// A number in a template argument: a digit for 1 to 10, otherwise
    /// hex digits written A to P and ended by `@`; `?` first for minus.
    fn integer(&mut self) -> Option<Str> {
        let negative = self.eat(b'?');
        let c = self.next()?;
        let value: u64 = if c.is_ascii_digit() {
            (c - b'0') as u64 + 1
        } else {
            let mut v = 0u64;
            let mut c = c;
            while c != b'@' {
                if !(b'A'..=b'P').contains(&c) {
                    return None;
                }
                v = v.checked_mul(16)? + (c - b'A') as u64;
                c = self.next()?;
            }
            v
        };
        let mut digits = [0u8; 21];
        let mut k = digits.len();
        let mut v = value;
        loop {
            k -= 1;
            digits[k] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        if negative && value != 0 {
            k -= 1;
            digits[k] = b'-';
        }
        self.literal(&digits[k..])
    }

    /// Scope parts up to the `@` that ends a qualified name, rendered
    /// outermost first. `first` is the innermost part, already parsed.
    fn qualified(&mut self, first: Str) -> Option<(Str, Option<Str>)> {
        let mut parts = [Str::default(); PARTS];
        parts[0] = first;
        let mut n = 1;
        while !self.eat(b'@') {
            if n == PARTS {
                return None;
            }
            parts[n] = self.scope()?;
            n += 1;
        }
        let from = self.mark();
        for k in (0..n).rev() {
            self.copy(parts[k])?;
            if k > 0 {
                self.push(b"::")?;
            }
        }
        Some((self.done(from), (n > 1).then(|| parts[1])))
    }

    // ---- types ---------------------------------------------------------

    fn remember_type(&mut self, s: Str) {
        if self.refs.type_count < BACKREFS {
            self.refs.types[self.refs.type_count] = s;
            self.refs.type_count += 1;
        }
    }

    /// A function or template argument: a type, remembered for the
    /// back-references when it took more than one character to write.
    fn argument(&mut self) -> Option<Str> {
        let before = self.i;
        let t = self.ty()?;
        if self.i - before > 1 {
            self.remember_type(t);
        }
        Some(t)
    }

    fn cv(&mut self, letter: u8) -> Option<()> {
        match letter {
            b'A' => Some(()),
            b'B' => self.push(b" const"),
            b'C' => self.push(b" volatile"),
            b'D' => self.push(b" const volatile"),
            _ => None,
        }
    }

    fn ty(&mut self) -> Option<Str> {
        let c = self.next()?;
        let name: &[u8] = match c {
            b'C' => b"signed char",
            b'D' => b"char",
            b'E' => b"unsigned char",
            b'F' => b"short",
            b'G' => b"unsigned short",
            b'H' => b"int",
            b'I' => b"unsigned int",
            b'J' => b"long",
            b'K' => b"unsigned long",
            b'M' => b"float",
            b'N' => b"double",
            b'O' => b"long double",
            b'X' => b"void",
            b'_' => match self.next()? {
                b'J' => b"__int64",
                b'K' => b"unsigned __int64",
                b'L' => b"__int128",
                b'M' => b"unsigned __int128",
                b'N' => b"bool",
                b'Q' => b"char8_t",
                b'S' => b"char16_t",
                b'U' => b"char32_t",
                b'W' => b"wchar_t",
                _ => return None,
            },
            b'P' | b'Q' | b'R' | b'S' => return self.pointer(c, b"*"),
            b'A' | b'B' => return self.pointer(c, b"&"),
            b'V' => return self.record(b"class "),
            b'U' => return self.record(b"struct "),
            b'T' => return self.record(b"union "),
            b'W' => {
                if self.next()? != b'4' {
                    return None;
                }
                return self.record(b"enum ");
            }
            b'0'..=b'9' => {
                let k = (c - b'0') as usize;
                return (k < self.refs.type_count).then(|| self.refs.types[k]);
            }
            b'$' => {
                if self.eat_all(b"$Q") {
                    return self.pointer(b'A', b"&&");
                }
                if self.eat_all(b"$R") {
                    return self.pointer(b'B', b"&&");
                }
                if self.eat_all(b"$T") {
                    return self.literal(b"std::nullptr_t");
                }
                if self.eat_all(b"$C") {
                    let q = self.next()?;
                    let t = self.ty()?;
                    let from = self.mark();
                    self.copy(t)?;
                    self.cv(q)?;
                    return Some(self.done(from));
                }
                return None;
            }
            b'?' => {
                // A class returned or passed by value, with its own
                // qualifiers.
                let q = self.next()?;
                let t = self.ty()?;
                let from = self.mark();
                self.copy(t)?;
                self.cv(q)?;
                return Some(self.done(from));
            }
            _ => return None,
        };
        self.literal(name)
    }

    /// `P`/`Q`/`R`/`S` (pointer, const, volatile, both) or `A`/`B`
    /// (reference, volatile), then `E` for __ptr64, then the pointee's
    /// qualifiers and the pointee.
    fn pointer(&mut self, kind: u8, symbol: &[u8]) -> Option<Str> {
        let mut wide = false;
        loop {
            match self.peek() {
                b'E' => wide = true,
                // __restrict and __unaligned: no effect on the text a
                // reader needs.
                b'I' | b'F' => {}
                _ => break,
            }
            self.i += 1;
        }
        let q = self.next()?;
        if matches!(self.peek(), b'6' | b'8' | b'Y') {
            // Pointers to functions, to members, and to arrays.
            return None;
        }
        let pointee = self.ty()?;
        let from = self.mark();
        self.copy(pointee)?;
        self.cv(q)?;
        self.push(b" ")?;
        self.push(symbol)?;
        if wide && !self.has(NO_MS_KEYWORDS) {
            self.push(b" __ptr64")?;
        }
        match kind {
            b'Q' => self.push(b" const")?,
            b'R' | b'B' => self.push(b" volatile")?,
            b'S' => self.push(b" const volatile")?,
            _ => {}
        }
        Some(self.done(from))
    }

    /// A class, struct, union or enum: its qualified name.
    fn record(&mut self, keyword: &[u8]) -> Option<Str> {
        let first = if self.eat_all(b"?$") { self.template_name()? } else { self.scope()? };
        let (name, _) = self.qualified(first)?;
        let from = self.mark();
        self.push(keyword)?;
        self.copy(name)?;
        Some(self.done(from))
    }

    /// A function's parameter list, with its parentheses.
    fn parameters(&mut self) -> Option<Str> {
        let mut list = [Str::default(); PARTS];
        let mut n = 0;
        let mut dots = false;
        if self.eat(b'X') {
            list[0] = self.literal(b"void")?;
            n = 1;
        } else {
            loop {
                if self.eat(b'@') {
                    break;
                }
                if self.eat(b'Z') {
                    dots = true;
                    break;
                }
                if n == PARTS {
                    return None;
                }
                list[n] = self.argument()?;
                n += 1;
            }
        }
        let from = self.mark();
        self.push(b"(")?;
        for (k, p) in list[..n].iter().enumerate() {
            if k > 0 {
                self.push(b",")?;
            }
            self.copy(*p)?;
        }
        if dots {
            if n > 0 {
                self.push(b",")?;
            }
            self.push(b"...")?;
        }
        self.push(b")")?;
        Some(self.done(from))
    }

    // ---- the whole name ------------------------------------------------

    /// The first part of a symbol's name: an operator after `?`, a
    /// template after `?$`, or an identifier.
    fn first_part(&mut self) -> Option<(Str, Special)> {
        if !self.eat(b'?') {
            return Some((self.simple_name()?, Special::None));
        }
        if self.eat(b'$') {
            return Some((self.template_name()?, Special::None));
        }
        let text: &[u8] = match self.next()? {
            b'0' => return Some((Str::default(), Special::Constructor)),
            b'1' => return Some((Str::default(), Special::Destructor)),
            b'B' => return Some((Str::default(), Special::Conversion)),
            b'2' => b"operator new",
            b'3' => b"operator delete",
            b'4' => b"operator=",
            b'5' => b"operator>>",
            b'6' => b"operator<<",
            b'7' => b"operator!",
            b'8' => b"operator==",
            b'9' => b"operator!=",
            b'A' => b"operator[]",
            b'C' => b"operator->",
            b'D' => b"operator*",
            b'E' => b"operator++",
            b'F' => b"operator--",
            b'G' => b"operator-",
            b'H' => b"operator+",
            b'I' => b"operator&",
            b'J' => b"operator->*",
            b'K' => b"operator/",
            b'L' => b"operator%",
            b'M' => b"operator<",
            b'N' => b"operator<=",
            b'O' => b"operator>",
            b'P' => b"operator>=",
            b'Q' => b"operator,",
            b'R' => b"operator()",
            b'S' => b"operator~",
            b'T' => b"operator^",
            b'U' => b"operator|",
            b'V' => b"operator&&",
            b'W' => b"operator||",
            b'X' => b"operator*=",
            b'Y' => b"operator+=",
            b'Z' => b"operator-=",
            b'_' => match self.next()? {
                b'0' => b"operator/=",
                b'1' => b"operator%=",
                b'2' => b"operator>>=",
                b'3' => b"operator<<=",
                b'4' => b"operator&=",
                b'5' => b"operator|=",
                b'6' => b"operator^=",
                b'7' => return Some((self.literal(b"`vftable'")?, Special::Table)),
                b'8' => return Some((self.literal(b"`vbtable'")?, Special::Table)),
                b'U' => b"operator new[]",
                b'V' => b"operator delete[]",
                _ => return None,
            },
            _ => return None,
        };
        Some((self.literal(text)?, Special::None))
    }

    /// The whole symbol, rendered according to the flags.
    fn symbol(&mut self) -> Option<Str> {
        if !self.eat(b'?') {
            return None;
        }
        let (first, special) = self.first_part()?;
        // A constructor's or destructor's name is its class's, which is
        // the scope part after it, and a conversion operator's is the
        // type it converts to, which comes later. Each starts as an
        // empty first part, so the qualified name ends in "::" and the
        // real last part is appended to it.
        let (mut name, class) = self.qualified(first)?;
        if matches!(special, Special::Constructor | Special::Destructor | Special::Conversion) {
            let class = class?;
            let from = self.mark();
            self.copy(name)?;
            match special {
                Special::Constructor => self.copy(class)?,
                Special::Destructor => {
                    self.push(b"~")?;
                    self.copy(class)?;
                }
                _ => {}
            }
            name = self.done(from);
        }

        let kind = self.next()?;
        match kind {
            b'0'..=b'4' => self.variable(kind, name),
            b'6' | b'7' => {
                if special != Special::Table {
                    return None;
                }
                // The table's own qualifier (always const), then `@` for a
                // table with no `{for ...}` part - the only kind read here.
                while self.eat(b'E') {}
                self.next()?;
                if !self.eat(b'@') || self.i != self.s.len() {
                    return None;
                }
                if self.has(NAME_ONLY) {
                    return Some(name);
                }
                let from = self.mark();
                self.push(b"const ")?;
                self.copy(name)?;
                Some(self.done(from))
            }
            b'A'..=b'Z' => self.function(kind, name, special),
            _ => None,
        }
    }

    fn variable(&mut self, kind: u8, name: Str) -> Option<Str> {
        let t = self.ty()?;
        while self.eat(b'E') {}
        let q = self.next()?;
        if self.i != self.s.len() {
            return None;
        }
        if self.has(NAME_ONLY) {
            return Some(name);
        }
        let from = self.mark();
        if !self.has(NO_ACCESS_SPECIFIERS) {
            match kind {
                b'0' => self.push(b"private: ")?,
                b'1' => self.push(b"protected: ")?,
                b'2' => self.push(b"public: ")?,
                _ => {}
            }
        }
        if kind <= b'2' && !self.has(NO_MEMBER_TYPE) {
            self.push(b"static ")?;
        }
        self.copy(t)?;
        self.cv(q)?;
        self.push(b" ")?;
        self.copy(name)?;
        Some(self.done(from))
    }

    fn function(&mut self, kind: u8, name: Str, special: Special) -> Option<Str> {
        let k = kind - b'A';
        // Rows of eight: private, protected, public, then global (Y, Z).
        // Within a row: member, member, static, static, virtual,
        // virtual, thunk, thunk.
        let (access, member, is_static, is_virtual): (&[u8], bool, bool, bool) = if k >= 24 {
            (b"", false, false, false)
        } else {
            let row: &[u8] = match k / 8 {
                0 => b"private: ",
                1 => b"protected: ",
                _ => b"public: ",
            };
            match (k % 8) / 2 {
                0 => (row, true, false, false),
                1 => (row, false, true, false),
                2 => (row, true, false, true),
                _ => return None,
            }
        };
        let mut this_wide = false;
        let mut this_cv = b'A';
        if member {
            loop {
                match self.peek() {
                    b'E' => this_wide = true,
                    b'I' | b'F' => {}
                    _ => break,
                }
                self.i += 1;
            }
            this_cv = self.next()?;
            if !(b'A'..=b'D').contains(&this_cv) {
                return None;
            }
        }
        let convention: &[u8] = match self.next()? {
            b'A' | b'B' => b"__cdecl",
            b'C' | b'D' => b"__pascal",
            b'E' | b'F' => b"__thiscall",
            b'G' | b'H' => b"__stdcall",
            b'I' | b'J' => b"__fastcall",
            b'Q' => b"__vectorcall",
            _ => return None,
        };
        let returns = if self.eat(b'@') { None } else { Some(self.ty()?) };
        let parameters = self.parameters()?;
        // The exception specification: `Z` for none, `_E` for noexcept.
        self.eat_all(b"_E");
        self.eat(b'Z');
        if self.i != self.s.len() {
            return None;
        }

        let mut name = name;
        if special == Special::Conversion {
            let from = self.mark();
            self.copy(name)?;
            self.push(b"operator ")?;
            self.copy(returns?)?;
            name = self.done(from);
        }
        if self.has(NAME_ONLY) {
            return Some(name);
        }
        let from = self.mark();
        if member || is_static || !access.is_empty() {
            if !self.has(NO_ACCESS_SPECIFIERS) {
                self.push(access)?;
            }
            if !self.has(NO_MEMBER_TYPE) {
                if is_static {
                    self.push(b"static ")?;
                }
                if is_virtual {
                    self.push(b"virtual ")?;
                }
            }
        }
        if let Some(r) = returns {
            if special == Special::None && !self.has(NO_FUNCTION_RETURNS) {
                self.copy(r)?;
                self.push(b" ")?;
            }
        }
        if !self.has(NO_MS_KEYWORDS) && !self.has(NO_ALLOCATION_LANGUAGE) {
            self.push(convention)?;
            self.push(b" ")?;
        }
        self.copy(name)?;
        if !self.has(NO_ARGUMENTS) {
            self.copy(parameters)?;
        }
        if member {
            if !self.has(NO_CV_THISTYPE) {
                match this_cv {
                    b'B' => self.push(b"const")?,
                    b'C' => self.push(b"volatile")?,
                    b'D' => self.push(b"const volatile")?,
                    _ => {}
                }
            }
            if this_wide && !self.has(NO_MS_THISTYPE) && !self.has(NO_MS_KEYWORDS) {
                self.push(b" __ptr64")?;
            }
        }
        Some(self.done(from))
    }
}

/// Undecorates `name` into `out`, which is NUL-terminated and truncated
/// to fit. A name this cannot read is copied unchanged. Returns the
/// number of bytes written before the terminator.
pub fn undecorate(name: &[u8], flags: u32, out: &mut [u8]) -> usize {
    if out.is_empty() {
        return 0;
    }
    let mut p = Parser {
        s: name,
        i: 0,
        flags,
        store: [0; STORE],
        used: 0,
        refs: Backrefs {
            names: [Str::default(); BACKREFS],
            name_count: 0,
            types: [Str::default(); BACKREFS],
            type_count: 0,
        },
    };
    let text = match p.symbol() {
        Some(s) => p.get(s),
        None => name,
    };
    let n = text.len().min(out.len() - 1);
    out[..n].copy_from_slice(&text[..n]);
    out[n] = 0;
    n
}
