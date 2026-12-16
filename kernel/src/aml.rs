//! The firmware's bytecode, read and run.
//!
//! Most of what a machine can be asked to do about itself is not a
//! register. Which graphics adapter owns the panel, whether a device
//! has power, what the battery should charge to, how fast a fan turns -
//! all of those are *procedures*, written by the firmware vendor in a
//! bytecode called AML and left in tables for the operating system to
//! execute. There is no other way in. A driver can only ask.
//!
//! This kernel already reads the fixed-format tables: the one that lists
//! the cores, the one that describes the timer. Those are data. The DSDT
//! and the SSDTs are not data, and the difference is the whole of this
//! file.
//!
//! ## What it has to cover, which is less than it sounds
//!
//! ACPICA implements the entire specification and is about a hundred
//! thousand lines. That is the wrong number to plan against, because a
//! given machine uses a fraction of it. This laptop's firmware - 230 KiB
//! across twenty-one tables - was surveyed before any of this was
//! written, and it uses about sixty distinct operations, overwhelmingly
//! `Store`, `If`, `LEqual`, `Return`, `Add` and `And`. No `LoadTable`,
//! one `Mutex`, two `Match`.
//!
//! It declares a hundred and sixty-nine SystemMemory regions and forty
//! SystemIO ones, and **no EmbeddedControl regions at all** - which is
//! worth knowing in advance, because an embedded-controller driver had
//! been assumed to be a prerequisite and is not one.
//!
//! So this is written to cover what firmware actually contains rather
//! than what the specification permits, and to say plainly when it meets
//! something it does not know rather than guessing.
//!
//! ## Two passes
//!
//! Loading builds the namespace: every name, what kind of thing it is,
//! and for a method, where its body starts and ends. Nothing is executed
//! and no method body is entered. That alone answers which methods a
//! machine offers.
//!
//! Executing runs one method's body on demand. A method cannot be run
//! until the namespace exists, because it will refer to names defined in
//! other tables - the firmware is written as one namespace assembled
//! from twenty-one files.

use alloc::string::String;
use alloc::vec::Vec;

/// What a name can hold.
#[derive(Clone, Debug)]
pub enum Value {
    /// Declared and never given anything.
    Uninit,
    Int(u64),
    Str(String),
    Buffer(Vec<u8>),
    Package(Vec<Value>),
}

impl Value {
    pub fn as_int(&self) -> u64 {
        match self {
            Value::Int(n) => *n,
            Value::Buffer(b) => {
                let mut v = 0u64;
                for (i, &byte) in b.iter().take(8).enumerate() {
                    v |= (byte as u64) << (8 * i);
                }
                v
            }
            _ => 0,
        }
    }
}

/// Which kind of thing a name is.
#[derive(Clone, Debug)]
pub enum Kind {
    /// A plain container. `Scope` makes one; so does the root.
    Scope,
    Device,
    Processor,
    PowerResource,
    ThermalZone,
    Mutex,
    Event,
    /// A value given by `Name`.
    Named(Value),
    /// Somewhere to read and write. `offset` and `length` are in bytes
    /// for memory and ports alike.
    Region { space: u8, offset: u64, length: u64 },
    /// A window onto something readable, in bits, because fields are
    /// bit-granular and most are not byte aligned.
    Field { through: Through, bit: usize, bits: usize, flags: u8 },
    /// A body of bytecode, and how many arguments it wants. Which table
    /// it lives in matters, since the bodies are not copied.
    Method { table: usize, from: usize, to: usize, args: u8 },
    /// Declared by one table as living in another. Resolved by whichever
    /// table actually defines it.
    External,
}

/// How a field's bits are actually reached.
///
/// Most sit directly in a region. The other two exist because a region
/// can be far larger than any window onto it: a chipset with a thousand
/// registers exposes two ports, one to say which register and one to
/// read it. Firmware describes that with `IndexField`, and the names
/// inside look exactly like ordinary fields while meaning two accesses
/// instead of one.
#[derive(Clone, Copy, Debug)]
pub enum Through {
    /// Straight into a region at a bit offset.
    Region(usize),
    /// Write the offset to one field, then read or write the other.
    Index { index: usize, data: usize },
    /// Select a bank first, then read the region.
    Bank { region: usize, bank: usize, value: u64 },
}

pub struct Node {
    pub name: [u8; 4],
    pub parent: usize,
    pub children: Vec<usize>,
    pub kind: Kind,
}

pub struct Namespace {
    pub nodes: Vec<Node>,
    /// Each table's bytes, kept because method bodies are ranges into
    /// them rather than copies.
    pub tables: Vec<Vec<u8>>,
    /// Things met that this does not implement, counted rather than
    /// ignored - a parser that silently skips what it does not know
    /// reports a namespace that looks complete and is not.
    pub unknown: Vec<(u16, usize)>,
    /// Blocks whose condition decides whether the names inside them
    /// exist. Loading cannot decide that yet, so they are stepped over
    /// and counted. Whatever they declare is missing from the
    /// namespace, and the count is how much.
    pub deferred: usize,
    /// Fields whose region had not been declared yet when the field was
    /// read. The firmware is one namespace across twenty-one tables and
    /// nothing promises an order, so this is expected and is fixed by a
    /// second pass rather than by hoping.
    pub dangling: usize,
    /// The work that second pass has to do: which field, written in
    /// which scope, against which names.
    waiting: Vec<Pending>,
    /// Statements stepped over while loading. Expected and harmless -
    /// a table is a program and most of it is not declarations.
    pub statements: usize,
    /// Regions whose address or size is an expression rather than a
    /// number: the name, the table, and where the two operands start.
    /// Nothing can read through one of these until it is worked out.
    pub computed: Vec<(usize, usize, usize)>,
    /// Every place a term list gave up before reaching its end: the
    /// table, where it stopped, and how much of that list was left.
    ///
    /// This is the number that matters most. Names and devices can be
    /// counted and look healthy while most of a table went unread, and
    /// nothing else in the report would say so.
    pub stops: Vec<(usize, usize, usize)>,
}

/// A field whose access path named something not yet declared.
struct Pending {
    node: usize,
    scope: usize,
    /// One or two names, in the order the declaration wrote them.
    names: Vec<Path>,
    value: u64,
}

const ROOT: usize = 0;

impl Default for Namespace {
    fn default() -> Self {
        Self::new()
    }
}

impl Namespace {
    pub fn new() -> Namespace {
        Namespace {
            nodes: alloc::vec![Node {
                name: *b"\\___",
                parent: 0,
                children: Vec::new(),
                kind: Kind::Scope,
            }],
            tables: Vec::new(),
            unknown: Vec::new(),
            deferred: 0,
            dangling: 0,
            waiting: Vec::new(),
            statements: 0,
            computed: Vec::new(),
            stops: Vec::new(),
        }
    }

    fn child(&self, at: usize, seg: [u8; 4]) -> Option<usize> {
        self.nodes[at]
            .children
            .iter()
            .copied()
            .find(|&c| self.nodes[c].name == seg)
    }

    /// Finds a name, or makes the nodes on the way to it.
    ///
    /// Making them matters: the firmware writes `Scope(\_SB.PCI0)` in one
    /// table and defines `PCI0` in another, and whichever is loaded first
    /// has to leave somewhere for the other to attach to.
    fn ensure(&mut self, at: usize, seg: [u8; 4]) -> usize {
        if let Some(c) = self.child(at, seg) {
            return c;
        }
        let made = self.nodes.len();
        self.nodes.push(Node {
            name: seg,
            parent: at,
            children: Vec::new(),
            kind: Kind::Scope,
        });
        self.nodes[at].children.push(made);
        made
    }

    /// Looks a name up the way AML does: an absolute path from the root,
    /// a path with carets walking up, or a single segment searched for
    /// from here outwards to the root.
    pub fn resolve(&self, from: usize, path: &Path) -> Option<usize> {
        let mut at = if path.root { ROOT } else { from };
        for _ in 0..path.up {
            at = self.nodes[at].parent;
        }
        if path.segs.is_empty() {
            return Some(at);
        }
        // A single relative segment searches outwards. Anything longer
        // is anchored where it starts.
        if !path.root && path.up == 0 && path.segs.len() == 1 {
            let mut here = from;
            loop {
                if let Some(c) = self.child(here, path.segs[0]) {
                    return Some(c);
                }
                if here == ROOT {
                    return None;
                }
                here = self.nodes[here].parent;
            }
        }
        for seg in &path.segs {
            at = self.child(at, *seg)?;
        }
        Some(at)
    }

    /// The full name of a node, for reporting.
    pub fn full_name(&self, mut at: usize) -> String {
        let mut parts: Vec<String> = Vec::new();
        while at != ROOT {
            parts.push(
                core::str::from_utf8(&self.nodes[at].name)
                    .unwrap_or("????")
                    .trim_end()
                    .into(),
            );
            at = self.nodes[at].parent;
        }
        parts.reverse();
        let mut out = String::from("\\");
        out.push_str(&parts.join("."));
        out
    }

    /// Everything of one kind, as full names. For seeing what a machine
    /// offers without running any of it.
    pub fn every(&self, want: fn(&Kind) -> bool) -> Vec<String> {
        (0..self.nodes.len())
            .filter(|&i| want(&self.nodes[i].kind))
            .map(|i| self.full_name(i))
            .collect()
    }

    pub fn find(&self, path: &str) -> Option<usize> {
        let parsed = Path::from_text(path)?;
        self.resolve(ROOT, &parsed)
    }
}

/// A name as written in the bytecode.
#[derive(Clone, Debug, Default)]
pub struct Path {
    pub root: bool,
    pub up: usize,
    pub segs: Vec<[u8; 4]>,
}

impl Path {
    /// For looking things up from Rust rather than from bytecode.
    pub fn from_text(text: &str) -> Option<Path> {
        let mut p = Path::default();
        let mut rest = text;
        if let Some(r) = rest.strip_prefix('\\') {
            p.root = true;
            rest = r;
        }
        while let Some(r) = rest.strip_prefix('^') {
            p.up += 1;
            rest = r;
        }
        for part in rest.split('.').filter(|s| !s.is_empty()) {
            let mut seg = *b"____";
            for (i, b) in part.bytes().take(4).enumerate() {
                seg[i] = b;
            }
            p.segs.push(seg);
        }
        Some(p)
    }
}

/// A cursor over one table's bytes.
pub struct Reader<'a> {
    pub d: &'a [u8],
    pub at: usize,
}

impl<'a> Reader<'a> {
    pub fn new(d: &'a [u8], at: usize) -> Reader<'a> {
        Reader { d, at }
    }

    fn byte(&mut self) -> Option<u8> {
        let b = *self.d.get(self.at)?;
        self.at += 1;
        Some(b)
    }

    fn peek(&self) -> Option<u8> {
        self.d.get(self.at).copied()
    }

    /// A length that encodes its own width in its top two bits. The
    /// first byte carries either six bits of length or a count of how
    /// many more bytes follow - and in the second case only four of its
    /// own bits are used, which is the part that catches people.
    fn pkg_length(&mut self) -> Option<usize> {
        let first = self.byte()?;
        let follow = (first >> 6) as usize;
        if follow == 0 {
            return Some((first & 0x3F) as usize);
        }
        let mut value = (first & 0x0F) as usize;
        for k in 0..follow {
            value |= (self.byte()? as usize) << (4 + 8 * k);
        }
        Some(value)
    }

    fn name(&mut self) -> Option<Path> {
        let mut p = Path::default();
        if self.peek()? == 0x5C {
            p.root = true;
            self.at += 1;
        }
        while self.peek()? == 0x5E {
            p.up += 1;
            self.at += 1;
        }
        let count = match self.peek()? {
            // A null name: the path is whatever it was anchored to.
            0x00 => {
                self.at += 1;
                0
            }
            0x2E => {
                self.at += 1;
                2
            }
            0x2F => {
                self.at += 1;
                self.byte()? as usize
            }
            _ => 1,
        };
        for _ in 0..count {
            let mut seg = [0u8; 4];
            for s in seg.iter_mut() {
                *s = self.byte()?;
            }
            p.segs.push(seg);
        }
        Some(p)
    }
}

// The opcodes that build the namespace. Everything else is only met
// while executing, which is the next piece of work.
const OP_ALIAS: u8 = 0x06;
const OP_NAME: u8 = 0x08;
const OP_SCOPE: u8 = 0x10;
const OP_BUFFER: u8 = 0x11;
const OP_PACKAGE: u8 = 0x12;
const OP_VAR_PACKAGE: u8 = 0x13;
const OP_METHOD: u8 = 0x14;
const OP_EXTERNAL: u8 = 0x15;
const OP_EXT: u8 = 0x5B;
const OP_IF: u8 = 0xA0;
const OP_ELSE: u8 = 0xA1;
const OP_WHILE: u8 = 0xA2;

const EXT_MUTEX: u8 = 0x01;
const EXT_EVENT: u8 = 0x02;
const EXT_REGION: u8 = 0x80;
const EXT_FIELD: u8 = 0x81;
const EXT_DEVICE: u8 = 0x82;
const EXT_PROCESSOR: u8 = 0x83;
const EXT_POWER: u8 = 0x84;
const EXT_THERMAL: u8 = 0x85;
const EXT_INDEX_FIELD: u8 = 0x86;
const EXT_BANK_FIELD: u8 = 0x87;

const ZERO: u8 = 0x00;
const ONE: u8 = 0x01;
const ONES: u8 = 0xFF;
const BYTE: u8 = 0x0A;
const WORD: u8 = 0x0B;
const DWORD: u8 = 0x0C;
const STRING: u8 = 0x0D;
const QWORD: u8 = 0x0E;

impl Namespace {
    /// Adds one table, building every name it declares.
    ///
    /// The header is thirty-six bytes and is not bytecode; the rest is.
    pub fn load(&mut self, table: Vec<u8>) {
        const HEADER: usize = 36;
        if table.len() <= HEADER {
            return;
        }
        let index = self.tables.len();
        self.tables.push(table);
        let end = self.tables[index].len();
        // Taken apart so the borrow of the bytes does not outlive the
        // calls that mutate the namespace.
        self.terms(index, HEADER, end, ROOT);
    }

    fn terms(&mut self, table: usize, from: usize, to: usize, scope: usize) {
        let mut at = from;
        while at < to {
            match self.term(table, at, to, scope) {
                Some(next) if next > at => at = next,
                // No progress means the stream is not what it was taken
                // for. Stopping is right: carrying on would invent names
                // out of whatever bytes came next. Where it happened is
                // recorded, because a quiet stop is indistinguishable
                // from a table that simply had less in it.
                _ => {
                    self.stops.push((table, at, to - at));
                    break;
                }
            }
        }
    }

    fn term(&mut self, table: usize, at: usize, limit: usize, scope: usize) -> Option<usize> {
        let bytes = &self.tables[table];
        let mut r = Reader::new(bytes, at);
        let op = r.byte()?;

        match op {
            OP_SCOPE | OP_METHOD | OP_EXTERNAL | OP_NAME | OP_ALIAS => {}
            OP_EXT => {}
            // A conditional block. Its length is known, so it can be
            // stepped over exactly; what it would have declared cannot
            // be known without running the condition.
            OP_IF | OP_ELSE | OP_WHILE => {
                let start = r.at;
                let len = r.pkg_length()?;
                self.deferred += 1;
                return Some((start + len).min(limit));
            }
            // Anything else at the top level of a term list is an
            // executable statement. Loading does not run it, but it can
            // be stepped over exactly, which is the difference between
            // reading the rest of the table and not.
            _ => {
                let ext = if op == OP_EXT {
                    0x5B00 | *self.tables[table].get(at + 1).unwrap_or(&0) as u16
                } else {
                    op as u16
                };
                return match self.skip(table, at, scope) {
                    Some(end) if end > at => {
                        self.statements += 1;
                        Some(end.min(limit))
                    }
                    _ => {
                        self.unknown.push((ext, at));
                        None
                    }
                };
            }
        }

        if op == OP_EXT {
            let ext = r.byte()?;
            return self.extended(table, ext, r.at, limit, scope);
        }

        match op {
            OP_SCOPE => {
                let start = r.at;
                let len = r.pkg_length()?;
                let stop = (start + len).min(limit);
                let path = r.name()?;
                let after = r.at;
                let into = self.make(scope, &path, None)?;
                self.terms(table, after, stop, into);
                Some(stop)
            }
            OP_METHOD => {
                let start = r.at;
                let len = r.pkg_length()?;
                let stop = (start + len).min(limit);
                let path = r.name()?;
                let flags = r.byte()?;
                let body = r.at;
                let node = self.make(scope, &path, None)?;
                self.nodes[node].kind = Kind::Method {
                    table,
                    from: body,
                    to: stop,
                    args: flags & 0x07,
                };
                Some(stop)
            }
            OP_NAME => {
                let path = r.name()?;
                let (value, after) = Self::data(bytes, r.at)?;
                let node = self.make(scope, &path, None)?;
                self.nodes[node].kind = Kind::Named(value);
                Some(after)
            }
            OP_ALIAS => {
                let _from = r.name()?;
                let to = r.name()?;
                let after = r.at;
                self.make(scope, &to, None)?;
                Some(after)
            }
            OP_EXTERNAL => {
                let path = r.name()?;
                let _kind = r.byte()?;
                let _argc = r.byte()?;
                let after = r.at;
                let node = self.make(scope, &path, None)?;
                if matches!(self.nodes[node].kind, Kind::Scope) {
                    self.nodes[node].kind = Kind::External;
                }
                Some(after)
            }
            _ => None,
        }
    }

    fn extended(
        &mut self,
        table: usize,
        ext: u8,
        at: usize,
        limit: usize,
        scope: usize,
    ) -> Option<usize> {
        let bytes = &self.tables[table];
        let mut r = Reader::new(bytes, at);
        match ext {
            EXT_DEVICE | EXT_POWER | EXT_THERMAL | EXT_PROCESSOR => {
                let start = r.at;
                let len = r.pkg_length()?;
                let stop = (start + len).min(limit);
                let path = r.name()?;
                // Each of these carries a little fixed data of its own
                // before its body.
                let skip = match ext {
                    EXT_POWER => 3,
                    EXT_PROCESSOR => 6,
                    _ => 0,
                };
                let after = r.at + skip;
                let kind = match ext {
                    EXT_DEVICE => Kind::Device,
                    EXT_POWER => Kind::PowerResource,
                    EXT_THERMAL => Kind::ThermalZone,
                    _ => Kind::Processor,
                };
                let into = self.make(scope, &path, Some(kind))?;
                self.terms(table, after, stop, into);
                Some(stop)
            }
            EXT_REGION => {
                let path = r.name()?;
                let space = r.byte()?;
                let starts = r.at;
                // Both operands are expressions, and firmware does use
                // that: an address is often a name set earlier, or a
                // sum. When they are constants they are taken now;
                // when they are not, where they sit is remembered so
                // the executor can come back and work them out, and
                // the region is left plainly marked as not yet known.
                let (offset, length, after) = match Self::data(bytes, starts)
                    .and_then(|(o, next)| Self::data(bytes, next).map(|(l, end)| (o, l, end)))
                {
                    Some((o, l, end)) => (o.as_int(), l.as_int(), Some(end)),
                    None => (0, 0, None),
                };
                let node = self.make(scope, &path, None)?;
                self.nodes[node].kind = Kind::Region { space, offset, length };
                match after {
                    Some(end) => Some(end),
                    None => {
                        self.computed.push((node, table, starts));
                        let mid = self.skip(table, starts, scope)?;
                        self.skip(table, mid, scope)
                    }
                }
            }
            EXT_FIELD | EXT_INDEX_FIELD | EXT_BANK_FIELD => {
                let start = r.at;
                let len = r.pkg_length()?;
                let stop = (start + len).min(limit);

                // One name for a plain field, two for the other kinds,
                // and a bank field puts its selector value between the
                // names and the flags.
                let mut names = alloc::vec![r.name()?];
                if ext != EXT_FIELD {
                    names.push(r.name()?);
                }
                let mut value = 0u64;
                if ext == EXT_BANK_FIELD {
                    match Self::data(bytes, r.at) {
                        Some((v, next)) => {
                            value = v.as_int();
                            r.at = next;
                        }
                        None => r.at = self.skip(table, r.at, scope)?,
                    }
                }
                let flags = r.byte()?;
                let after = r.at;

                let found: Vec<Option<usize>> =
                    names.iter().map(|n| self.resolve(scope, n)).collect();
                let through = Self::access(ext, &found, value);
                let touched = self.fields(table, after, stop, scope, through, flags);
                if found.iter().any(|f| f.is_none()) {
                    // The names will exist once the table that declares
                    // them is in. Remembered rather than hoped for.
                    self.dangling += touched.len();
                    for node in touched {
                        self.waiting.push(Pending {
                            node,
                            scope,
                            names: names.clone(),
                            value,
                        });
                    }
                }
                Some(stop)
            }
            EXT_MUTEX => {
                let path = r.name()?;
                let _sync = r.byte()?;
                let after = r.at;
                self.make(scope, &path, Some(Kind::Mutex))?;
                Some(after)
            }
            EXT_EVENT => {
                let path = r.name()?;
                let after = r.at;
                self.make(scope, &path, Some(Kind::Event))?;
                Some(after)
            }
            _ => {
                self.unknown.push((0x5B00 | ext as u16, at));
                None
            }
        }
    }

    /// The names inside a `Field`, which are offsets rather than values:
    /// each entry says how many bits it covers, and they accumulate.
    fn fields(
        &mut self,
        table: usize,
        from: usize,
        to: usize,
        scope: usize,
        through: Through,
        flags: u8,
    ) -> Vec<usize> {
        let mut made = Vec::new();
        let mut at = from;
        let mut bit = 0usize;
        while at < to {
            let bytes = &self.tables[table];
            let Some(&first) = bytes.get(at) else {
                return made;
            };
            match first {
                // A gap: no name, just bits to step over.
                0x00 => {
                    let mut r = Reader::new(bytes, at + 1);
                    let Some(len) = r.pkg_length() else {
                        return made;
                    };
                    bit += len;
                    at = r.at;
                }
                // Access type and attribute, which change how wide a
                // read is but not where this one sits.
                0x01 => at += 3,
                0x02 => at += 2,
                0x03 => at += 4,
                _ => {
                    let mut seg = [0u8; 4];
                    if at + 4 > bytes.len() {
                        return made;
                    }
                    seg.copy_from_slice(&bytes[at..at + 4]);
                    let mut r = Reader::new(bytes, at + 4);
                    let Some(len) = r.pkg_length() else {
                        return made;
                    };
                    let next = r.at;
                    let node = self.ensure(scope, seg);
                    self.nodes[node].kind = Kind::Field {
                        through,
                        bit,
                        bits: len,
                        flags,
                    };
                    made.push(node);
                    bit += len;
                    at = next;
                }
            }
        }
        made
    }

    /// Makes the node a path names, creating anything missing on the
    /// way. The last segment gets `kind` when one is given.
    fn make(&mut self, scope: usize, path: &Path, kind: Option<Kind>) -> Option<usize> {
        let mut at = if path.root { ROOT } else { scope };
        for _ in 0..path.up {
            at = self.nodes[at].parent;
        }
        if path.segs.is_empty() {
            return Some(at);
        }
        // Everything but the last segment is a container. The last one
        // is what is being declared - and a relative single segment is
        // declared *here*, not searched for, which is the difference
        // between declaring a name and referring to one.
        for seg in &path.segs[..path.segs.len() - 1] {
            at = self.ensure(at, *seg);
        }
        let last = *path.segs.last()?;
        let node = self.ensure(at, last);
        if let Some(k) = kind {
            self.nodes[node].kind = k;
        }
        Some(node)
    }

    /// A constant, as `Name` and the fixed fields of other things use.
    fn data(bytes: &[u8], at: usize) -> Option<(Value, usize)> {
        let mut r = Reader::new(bytes, at);
        let op = r.byte()?;
        match op {
            ZERO => Some((Value::Int(0), r.at)),
            ONE => Some((Value::Int(1), r.at)),
            ONES => Some((Value::Int(u64::MAX), r.at)),
            BYTE => Some((Value::Int(r.byte()? as u64), r.at)),
            WORD => {
                let mut v = 0u64;
                for k in 0..2 {
                    v |= (r.byte()? as u64) << (8 * k);
                }
                Some((Value::Int(v), r.at))
            }
            DWORD => {
                let mut v = 0u64;
                for k in 0..4 {
                    v |= (r.byte()? as u64) << (8 * k);
                }
                Some((Value::Int(v), r.at))
            }
            QWORD => {
                let mut v = 0u64;
                for k in 0..8 {
                    v |= (r.byte()? as u64) << (8 * k);
                }
                Some((Value::Int(v), r.at))
            }
            STRING => {
                let start = r.at;
                while r.peek()? != 0 {
                    r.at += 1;
                }
                let text = core::str::from_utf8(&bytes[start..r.at])
                    .unwrap_or("")
                    .into();
                Some((Value::Str(text), r.at + 1))
            }
            OP_BUFFER => {
                let start = r.at;
                let len = r.pkg_length()?;
                let stop = start + len;
                // The declared size, then the initial bytes - which may
                // be fewer than the size, the rest being zero.
                let (_size, after) = Self::data(bytes, r.at)?;
                let held = bytes.get(after..stop)?.to_vec();
                Some((Value::Buffer(held), stop))
            }
            OP_PACKAGE | OP_VAR_PACKAGE => {
                let start = r.at;
                let len = r.pkg_length()?;
                let stop = start + len;
                let mut at = r.at;
                if op == OP_PACKAGE {
                    at += 1; // a byte count
                } else {
                    let (_n, after) = Self::data(bytes, at)?;
                    at = after;
                }
                let mut held = Vec::new();
                while at < stop {
                    match Self::data(bytes, at) {
                        Some((v, next)) if next > at => {
                            held.push(v);
                            at = next;
                        }
                        // A package may hold names as well as constants;
                        // those are kept as the text of the name rather
                        // than resolved, because resolving needs the
                        // namespace this is still building.
                        _ => {
                            let mut r = Reader::new(bytes, at);
                            match r.name() {
                                Some(p) if r.at > at => {
                                    let text: Vec<String> = p
                                        .segs
                                        .iter()
                                        .map(|s| {
                                            String::from(
                                                core::str::from_utf8(s).unwrap_or("????"),
                                            )
                                        })
                                        .collect();
                                    held.push(Value::Str(text.join(".")));
                                    at = r.at;
                                }
                                _ => break,
                            }
                        }
                    }
                }
                Some((Value::Package(held), stop))
            }
            _ => None,
        }
    }

    /// Points the fields that named a region declared later at the
    /// region they meant.
    ///
    /// Called once, after every table is in. Until it runs, a field
    /// whose region came from another table reads from the root, which
    /// is not a region at all - so this is not a tidy-up, it is the
    /// difference between a field that works and one that silently
    /// reads nothing.
    pub fn settle(&mut self) {
        let work = core::mem::take(&mut self.waiting);
        for p in work {
            let found: Vec<Option<usize>> =
                p.names.iter().map(|n| self.resolve(p.scope, n)).collect();
            if found.iter().any(|f| f.is_none()) {
                continue;
            }
            let ext = match p.names.len() {
                1 => EXT_FIELD,
                _ if p.value != 0 => EXT_BANK_FIELD,
                _ => EXT_INDEX_FIELD,
            };
            if let Kind::Field { through, .. } = &mut self.nodes[p.node].kind {
                *through = Self::access(ext, &found, p.value);
            }
            self.dangling -= 1;
        }
    }

    /// Turns the names a field declaration gave into the path its bits
    /// are reached by. A name that is not there yet points at the root,
    /// which is not readable - deliberately, so that reading through an
    /// unsettled field fails rather than quietly returning a number
    /// from the wrong place.
    fn access(ext: u8, found: &[Option<usize>], value: u64) -> Through {
        let first = found.first().copied().flatten().unwrap_or(ROOT);
        let second = found.get(1).copied().flatten().unwrap_or(ROOT);
        match ext {
            EXT_INDEX_FIELD => Through::Index { index: first, data: second },
            EXT_BANK_FIELD => Through::Bank { region: first, bank: second, value },
            _ => Through::Region(first),
        }
    }

    /// What was found, in a form that can be read on the machine and
    /// compared against what is known from elsewhere.
    pub fn report(&self) -> String {
        use core::fmt::Write;
        let mut out = String::new();

        let bytes: usize = self.tables.iter().map(|t| t.len()).sum();
        let _ = writeln!(
            out,
            "tables       {} loaded, {} bytes of bytecode",
            self.tables.len(),
            bytes
        );
        let _ = writeln!(out, "names        {}", self.nodes.len());

        let mut devices = 0;
        let mut methods = 0;
        let mut fields = 0;
        let mut named = 0;
        let mut scopes = 0;
        let mut memory = 0;
        let mut ports = 0;
        let mut embedded = 0;
        let mut other_space = 0;
        let mut windowed = 0;
        let mut biggest = (0usize, 0usize); // method node, body length
        for (i, n) in self.nodes.iter().enumerate() {
            match n.kind {
                Kind::Device => devices += 1,
                Kind::Method { from, to, .. } => {
                    methods += 1;
                    if to - from > biggest.1 {
                        biggest = (i, to - from);
                    }
                }
                Kind::Field { through, .. } => {
                    fields += 1;
                    if !matches!(through, Through::Region(_)) {
                        windowed += 1;
                    }
                }
                Kind::Named(_) => named += 1,
                Kind::Scope | Kind::External => scopes += 1,
                Kind::Region { space, .. } => match space {
                    0 => memory += 1,
                    1 => ports += 1,
                    3 => embedded += 1,
                    _ => other_space += 1,
                },
                _ => {}
            }
        }
        let _ = writeln!(
            out,
            "             {} devices, {} methods, {} fields, {} values, {} containers",
            devices, methods, fields, named, scopes
        );
        if windowed > 0 {
            let _ = writeln!(
                out,
                "             {} of those fields are reached through a window",
                windowed
            );
        }
        let _ = writeln!(
            out,
            "regions      {} memory, {} port, {} embedded controller, {} other",
            memory, ports, embedded, other_space
        );
        if biggest.1 > 0 {
            let _ = writeln!(
                out,
                "largest      {}, {} bytes of body",
                self.full_name(biggest.0),
                biggest.1
            );
        }

        // What was stepped over. Both of these are honest gaps, and
        // both are meant to shrink as the rest of this gets written.
        let _ = writeln!(
            out,
            "skipped      {} statements, {} conditional blocks",
            self.statements, self.deferred
        );
        let _ = writeln!(
            out,
            "unresolved   {} fields without a region, {} regions with a computed address",
            self.dangling,
            self.computed.len()
        );
        if self.stops.is_empty() {
            let _ = writeln!(out, "unread       nothing - every term list ran to its end");
        } else {
            let left: usize = self.stops.iter().map(|&(_, _, n)| n).sum();
            let _ = write!(
                out,
                "unread       {} term lists gave up, {} bytes unread, first at",
                self.stops.len(),
                left
            );
            for &(t, at, n) in self.stops.iter().take(4) {
                let _ = write!(out, " t{}+{:#x}({})", t, at, n);
            }
            let _ = writeln!(out);
        }
        if self.unknown.is_empty() {
            let _ = writeln!(out, "unhandled    none");
        } else {
            // Collapsed by opcode - a long tail of one opcode met two
            // hundred times is one fact, not two hundred.
            let mut kinds: Vec<(u16, usize)> = Vec::new();
            for &(op, _) in &self.unknown {
                match kinds.iter_mut().find(|(k, _)| *k == op) {
                    Some((_, n)) => *n += 1,
                    None => kinds.push((op, 1)),
                }
            }
            kinds.sort_by(|a, b| b.1.cmp(&a.1));
            let _ = write!(out, "unhandled    {} opcodes:", kinds.len());
            for (op, n) in kinds.iter().take(8) {
                let _ = write!(out, " {:#04x}x{}", op, n);
            }
            let _ = writeln!(out);
        }
        out
    }

    /// Says whether a path is there and what it turned out to be.
    pub fn describe(&self, path: &str) -> String {
        use core::fmt::Write;
        let mut out = String::new();
        match self.find(path) {
            None => {
                let _ = write!(out, "{:<22} missing", path);
            }
            Some(i) => {
                let _ = write!(out, "{:<22} ", self.full_name(i));
                match &self.nodes[i].kind {
                    Kind::Method { from, to, args, .. } => {
                        let _ = write!(out, "method, {} args, {} bytes", args, to - from);
                    }
                    Kind::Device => {
                        let _ = write!(out, "device, {} children", self.nodes[i].children.len());
                    }
                    Kind::Region { space, offset, length } => {
                        let what = match space {
                            0 => "memory",
                            1 => "ports",
                            2 => "pci config",
                            3 => "embedded controller",
                            _ => "other",
                        };
                        let _ = write!(out, "region, {} at {:#x} for {:#x}", what, offset, length);
                    }
                    Kind::Field { bit, bits, through, .. } => {
                        let _ = write!(out, "field, {} bits at bit {} ", bits, bit);
                        match through {
                            Through::Region(r) => {
                                let _ = write!(out, "of {}", self.full_name(*r));
                            }
                            Through::Index { index, data } => {
                                let _ = write!(out, "via {} then {}",
                                    self.full_name(*index), self.full_name(*data));
                            }
                            Through::Bank { region, bank, value } => {
                                let _ = write!(out, "of {} with {} set to {:#x}",
                                    self.full_name(*region), self.full_name(*bank), value);
                            }
                        }
                    }
                    Kind::Named(v) => {
                        let _ = write!(out, "value = ");
                        show(&mut out, v);
                    }
                    other => {
                        let _ = write!(out, "{:?}", other);
                    }
                }
            }
        }
        out
    }
}

/// A value, short enough to put on one line.
fn show(out: &mut String, v: &Value) {
    use core::fmt::Write;
    match v {
        Value::Uninit => {
            let _ = write!(out, "(nothing)");
        }
        Value::Int(n) => {
            let _ = write!(out, "{:#x}", n);
        }
        Value::Str(s) => {
            let _ = write!(out, "\"{}\"", s);
        }
        Value::Buffer(b) => {
            let _ = write!(out, "buffer[{}]", b.len());
        }
        Value::Package(p) => {
            let _ = write!(out, "[");
            for (i, item) in p.iter().enumerate() {
                if i > 0 {
                    let _ = write!(out, ", ");
                }
                if i == 6 {
                    let _ = write!(out, "...");
                    break;
                }
                show(out, item);
            }
            let _ = write!(out, "]");
        }
    }
}

/// Loads every table the firmware left and reports what is in it.
///
/// What this proves, when it agrees with the survey done off the
/// machine: that the namespace was walked rather than guessed at. A
/// parser that loses its place does not fail - it carries on reading
/// whatever comes next as though it were a name, and the result is a
/// namespace full of plausible nonsense. The counts are the check.
/// Only on the machine: everything above this is ordinary code and is
/// built for this computer too, by a harness that feeds it the same
/// tables dumped to a file. Finding a parser bug that way costs a
/// second instead of a reboot, so the door is left open deliberately.
#[cfg(target_os = "none")]
pub fn load_everything(phys_offset: x86_64::VirtAddr, rsdp: u64) -> Namespace {
    let mut space = Namespace::new();
    for (sig, at, len) in crate::acpi::tables(phys_offset, rsdp) {
        if &sig != b"DSDT" && &sig != b"SSDT" {
            continue;
        }
        let bytes = unsafe {
            core::slice::from_raw_parts((phys_offset + at).as_ptr::<u8>(), len as usize)
        };
        space.load(bytes.to_vec());
    }
    space.settle();
    space
}

/// What an opcode is made of, so one can be stepped over without being
/// understood.
///
/// This is the table the whole parser rests on. AML has no framing: an
/// opcode is followed immediately by its operands with nothing to say
/// where it ends, so the only way past something is to know its shape.
/// Get one entry wrong and the reader lands mid-operand, where any byte
/// that happens to look like a letter becomes a name.
///
/// `pkg` is the saving grace - an opcode that carries a length can be
/// stepped over without reading anything inside it at all.
#[derive(Clone, Copy)]
struct Shape {
    /// Carries a PkgLength, which covers everything after it.
    pkg: bool,
    /// How many names come first.
    names: u8,
    /// Fixed bytes after the names.
    fixed: u8,
    /// How many operands, each of which is itself an expression.
    args: u8,
}

const fn s(pkg: bool, names: u8, fixed: u8, args: u8) -> Option<Shape> {
    Some(Shape { pkg, names, fixed, args })
}

/// The shape of one opcode. Extended opcodes are passed as `0x5B00|x`.
///
/// Written out rather than derived, because the only check that matters
/// is against the specification and a table reads the way the
/// specification does.
fn shape(op: u16) -> Option<Shape> {
    match op {
        // Declarations.
        0x06 => s(false, 2, 0, 0),  // Alias
        0x08 => s(false, 1, 0, 1),  // Name
        0x10 => s(true, 1, 0, 0),   // Scope
        0x11 => s(true, 0, 0, 0),   // Buffer
        0x12 => s(true, 0, 0, 0),   // Package
        0x13 => s(true, 0, 0, 0),   // VarPackage
        0x14 => s(true, 1, 1, 0),   // Method
        0x15 => s(false, 1, 2, 0),  // External

        // Constants, which are shapes too.
        0x00 | 0x01 | 0xFF => s(false, 0, 0, 0),
        0x0A => s(false, 0, 1, 0),
        0x0B => s(false, 0, 2, 0),
        0x0C => s(false, 0, 4, 0),
        0x0E => s(false, 0, 8, 0),
        // 0x0D, a string, is counted by its terminator and handled
        // where the bytes are in hand rather than here.

        // Expressions. The last operand of most of these is where the
        // answer goes, and a target is an expression like any other.
        0x70 => s(false, 0, 0, 2),  // Store
        0x71 => s(false, 0, 0, 1),  // RefOf
        0x72 => s(false, 0, 0, 3),  // Add
        0x73 => s(false, 0, 0, 3),  // Concat
        0x74 => s(false, 0, 0, 3),  // Subtract
        0x75 => s(false, 0, 0, 1),  // Increment
        0x76 => s(false, 0, 0, 1),  // Decrement
        0x77 => s(false, 0, 0, 3),  // Multiply
        0x78 => s(false, 0, 0, 4),  // Divide, which yields two answers
        0x79 => s(false, 0, 0, 3),  // ShiftLeft
        0x7A => s(false, 0, 0, 3),  // ShiftRight
        0x7B => s(false, 0, 0, 3),  // And
        0x7C => s(false, 0, 0, 3),  // NAnd
        0x7D => s(false, 0, 0, 3),  // Or
        0x7E => s(false, 0, 0, 3),  // NOr
        0x7F => s(false, 0, 0, 3),  // Xor
        0x80 => s(false, 0, 0, 2),  // Not
        0x81 => s(false, 0, 0, 2),  // FindSetLeftBit
        0x82 => s(false, 0, 0, 2),  // FindSetRightBit
        0x83 => s(false, 0, 0, 1),  // DerefOf
        0x84 => s(false, 0, 0, 3),  // ConcatRes
        0x85 => s(false, 0, 0, 3),  // Mod
        0x86 => s(false, 0, 0, 2),  // Notify
        0x87 => s(false, 0, 0, 1),  // SizeOf
        0x88 => s(false, 0, 0, 3),  // Index
        0x89 => s(false, 0, 0, 6),  // Match
        0x8E => s(false, 0, 0, 1),  // ObjectType
        0x90 => s(false, 0, 0, 2),  // LAnd
        0x91 => s(false, 0, 0, 2),  // LOr
        0x92 => s(false, 0, 0, 1),  // LNot
        0x93 => s(false, 0, 0, 2),  // LEqual
        0x94 => s(false, 0, 0, 2),  // LGreater
        0x95 => s(false, 0, 0, 2),  // LLess
        0x96 => s(false, 0, 0, 2),  // ToBuffer
        0x97 => s(false, 0, 0, 2),  // ToDecimalString
        0x98 => s(false, 0, 0, 2),  // ToHexString
        0x99 => s(false, 0, 0, 2),  // ToInteger
        0x9C => s(false, 0, 0, 3),  // ToString
        0x9D => s(false, 0, 0, 2),  // CopyObject
        0x9E => s(false, 0, 0, 4),  // Mid

        // The field makers, whose last operand is a name being
        // declared rather than an expression being read.
        0x8A | 0x8B | 0x8C | 0x8D | 0x8F => s(false, 0, 0, 2),

        // Statements.
        0x9F | 0xA3 | 0xA5 | 0xCC => s(false, 0, 0, 0), // Continue, Noop, Break, BreakPoint
        0xA0 => s(true, 0, 0, 0),   // If
        0xA1 => s(true, 0, 0, 0),   // Else
        0xA2 => s(true, 0, 0, 0),   // While
        0xA4 => s(false, 0, 0, 1),  // Return

        // Extended.
        0x5B01 => s(false, 1, 1, 0),  // Mutex
        0x5B02 => s(false, 1, 0, 0),  // Event
        0x5B12 => s(false, 0, 0, 2),  // CondRefOf
        0x5B13 => s(false, 0, 0, 3),  // CreateField, then a name
        0x5B1F => s(false, 0, 0, 6),  // LoadTable
        0x5B20 => s(false, 1, 0, 1),  // Load
        0x5B21 => s(false, 0, 0, 1),  // Stall
        0x5B22 => s(false, 0, 0, 1),  // Sleep
        0x5B23 => s(false, 0, 2, 1),  // Acquire
        0x5B24 => s(false, 0, 0, 1),  // Signal
        0x5B25 => s(false, 0, 0, 2),  // Wait
        0x5B26 => s(false, 0, 0, 1),  // Reset
        0x5B27 => s(false, 0, 0, 1),  // Release
        0x5B28 => s(false, 0, 0, 2),  // FromBCD
        0x5B29 => s(false, 0, 0, 2),  // ToBCD
        0x5B2A => s(false, 0, 0, 1),  // Unload
        0x5B30 | 0x5B31 | 0x5B33 => s(false, 0, 0, 0), // Revision, Debug, Timer
        0x5B32 => s(false, 0, 5, 1),  // Fatal
        0x5B80 => s(false, 1, 1, 2),  // OperationRegion
        0x5B81 => s(true, 1, 1, 0),   // Field
        0x5B82 => s(true, 1, 0, 0),   // Device
        0x5B83 => s(true, 1, 6, 0),   // Processor
        0x5B84 => s(true, 1, 3, 0),   // PowerResource
        0x5B85 => s(true, 1, 0, 0),   // ThermalZone
        0x5B86 => s(true, 2, 1, 0),   // IndexField
        0x5B87 => s(true, 2, 0, 0),   // BankField, whose bank value
                                      // sits inside the package

        _ => None,
    }
}

/// Whether a byte can begin a name.
fn starts_a_name(b: u8) -> bool {
    b == b'\\' || b == b'^' || b == b'_' || b == 0x2E || b == 0x2F || b.is_ascii_uppercase()
}

impl Namespace {
    /// Steps over one expression without evaluating it, and says where
    /// it ends.
    ///
    /// The one thing this cannot do from the bytes alone is a call. A
    /// method invocation is written as a bare name followed by its
    /// operands, with nothing to say how many - the count lives in the
    /// method's own declaration. So this asks the namespace. When the
    /// method is already known, the call is stepped over exactly; when
    /// it is not, the name is taken as a plain reference, which is
    /// right for a value and wrong for a call.
    ///
    /// That ambiguity is in the format, not in this code. It is the
    /// reason the namespace is built before anything is executed.
    fn skip(&self, table: usize, at: usize, scope: usize) -> Option<usize> {
        let bytes = &self.tables[table];
        let first = *bytes.get(at)?;

        // A local or an argument: one byte and nothing else.
        if (0x60..=0x6E).contains(&first) {
            return Some(at + 1);
        }
        // A string, which ends where its terminator is.
        if first == 0x0D {
            let mut i = at + 1;
            while *bytes.get(i)? != 0 {
                i += 1;
            }
            return Some(i + 1);
        }
        // A name, which may be a call.
        if starts_a_name(first) {
            let mut r = Reader::new(bytes, at);
            let path = r.name()?;
            let mut end = r.at;
            if let Some(node) = self.resolve(scope, &path) {
                if let Kind::Method { args, .. } = self.nodes[node].kind {
                    for _ in 0..args {
                        end = self.skip(table, end, scope)?;
                    }
                }
            }
            return Some(end);
        }

        let (op, after_op) = if first == OP_EXT {
            (0x5B00 | *bytes.get(at + 1)? as u16, at + 2)
        } else {
            (first as u16, at + 1)
        };
        let form = shape(op)?;

        // A length makes this easy, and is why a table full of opcodes
        // this does not implement can still be read past.
        if form.pkg {
            let mut r = Reader::new(bytes, after_op);
            let len = r.pkg_length()?;
            return Some(after_op + len);
        }

        let mut r = Reader::new(bytes, after_op);
        for _ in 0..form.names {
            r.name()?;
        }
        let mut end = r.at + form.fixed as usize;
        for _ in 0..form.args {
            end = self.skip(table, end, scope)?;
        }
        // The field makers name what they create, after their operands.
        if matches!(op, 0x8A | 0x8B | 0x8C | 0x8D | 0x8F | 0x5B13) {
            let mut r = Reader::new(bytes, end);
            r.name()?;
            end = r.at;
        }
        if end > bytes.len() {
            return None;
        }
        Some(end)
    }
}
