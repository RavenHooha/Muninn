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
    /// A handle, not the bytes.
    ///
    /// Buffers in AML have identity. `CreateByteField(Buf, 3, FOO)`
    /// makes `FOO` a window onto *that* buffer, and a write through
    /// `FOO` changes what `Buf` holds - two hundred methods in this
    /// laptop's firmware build a buffer, carve names into it, fill
    /// those in, and hand the buffer back. Copying the bytes into every
    /// value would break all of them quietly: each write would land on
    /// a copy and the returned buffer would be full of zeroes.
    ///
    /// So a buffer value is an index into the namespace, and the bytes
    /// live in one place.
    Buffer(usize),
    Package(Vec<Value>),
    /// A place that can be written, rather than what is in it.
    ///
    /// `Index(PKG, 2, Local0)` makes Local0 *point at* the third
    /// element, and a later `Store(5, Local0)` writes through it. The
    /// interpreter had no way to say that, so the pair silently did
    /// nothing - the index was computed, the reference was dropped,
    /// and the store landed on a local nobody read again.
    ///
    /// Only made when the bytecode asks for one, which is when `Index`
    /// is given a target to put it in. Used inline - `DerefOf(Index(
    /// PKG, 0))`, or an index straight into an expression - the
    /// element's value comes back exactly as before, so nothing that
    /// already worked has to learn about this.
    Ref(Place),
}

/// Somewhere a value can be written.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    /// An element of the package a named node holds. Packages carry
    /// their elements by value, so the only writable package is one a
    /// name owns - which is why this records the node and not a
    /// pointer.
    PackageElement { node: usize, index: usize },
    /// A byte of a buffer. Buffers already have identity, so this
    /// needs no owner.
    BufferByte { handle: usize, index: usize },
}

impl Value {
    /// A value as a number, which is what most of the bytecode wants.
    /// A buffer has no number without the namespace to look it up in,
    /// so that case is handled by `Namespace::as_int`.
    pub fn as_int(&self) -> u64 {
        match self {
            Value::Int(n) => *n,
            _ => 0,
        }
    }
}

/// A constant as it appears in the bytecode, before it is given a home.
///
/// This exists so that reading a constant needs nothing but the bytes.
/// Interning a buffer needs the namespace, and reading the bytes needs
/// a borrow of the namespace's tables, and the two cannot overlap - so
/// reading and interning are separate steps rather than one.
#[derive(Clone, Debug)]
pub enum Datum {
    Int(u64),
    Str(String),
    Bytes(Vec<u8>),
    List(Vec<Datum>),
    /// A name written where a value was expected, which packages do
    /// constantly - kept as text because resolving it needs a namespace
    /// that is still being built.
    Named(String),
}

impl Datum {
    pub fn as_int(&self) -> u64 {
        match self {
            Datum::Int(n) => *n,
            Datum::Bytes(b) => {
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
    /// A window onto a buffer rather than onto hardware, made by one of
    /// the `Create...Field` operators. Firmware uses these to lay a
    /// structure over a block of bytes, which is how `_CRS` describes
    /// the resources a device needs.
    Slice { buffer: usize, bit: usize, bits: usize },
    /// A body of bytecode, and how many arguments it wants. Which table
    /// it lives in matters, since the bodies are not copied.
    Method { table: usize, from: usize, to: usize, args: u8 },
    /// Declared by one table as living in another. Resolved by whichever
    /// table actually defines it.
    External,
    /// Something the operating system provides rather than the
    /// firmware. There are only a few, and the tables assume them.
    Builtin(Builtin),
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

/// The objects the firmware expects an operating system to have put
/// there before any of its own code runs.
#[derive(Clone, Copy, Debug)]
pub enum Builtin {
    /// `_OSI`: "do you support this?" - and the answer decides which
    /// code the firmware runs.
    Supports,
    /// `_OS_`: what to call ourselves.
    Name,
    /// `_REV`: which revision of the specification.
    Revision,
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
    /// Regions whose address was an expression that could not be
    /// worked out even once the executor was running.
    ///
    /// Kept so that a field over one of them can be refused rather
    /// than read. That distinction is the whole point: an unresolved
    /// region keeps offset zero, and a read through it goes to
    /// physical address zero and *succeeds*, returning plausible
    /// zeroes from the interrupt vector table. Weeks of this kernel's
    /// life were spent believing firmware had told it something.
    pub unresolved: Vec<usize>,
    /// Every buffer, in one place, so that a window onto one is a
    /// window onto the buffer itself and not onto a copy of it.
    pub buffers: Vec<Vec<u8>>,
    /// Writes through an `Index` into a package that no name holds.
    ///
    /// `Value::Package` carries its elements by value, so a package
    /// produced by an expression has nowhere to be written back to.
    /// Counted rather than dropped in silence: if this is ever not
    /// zero on a real machine, packages need identity the way buffers
    /// already have it, and that is a bigger change than it is worth
    /// making against a number nobody has seen yet.
    pub lost_package_writes: usize,
    /// How many times a loop may go round before it is called stuck.
    pub turn_limit: usize,
    /// Whether to narrate what is being executed.
    ///
    /// Firmware that does not do what was expected cannot be read like
    /// source - there is no source. Watching it run is the only way to
    /// find out which branch it took and what it read to decide.
    pub trace: bool,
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
            unresolved: Vec::new(),
            buffers: Vec::new(),
            lost_package_writes: 0,
            turn_limit: MOST_TURNS,
            trace: false,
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
            return self.extended(table, ext, r.at, limit, scope, None);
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
                let (datum, after) = Self::data(bytes, r.at)?;
                let value = self.intern(datum);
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
        bank: Option<u64>,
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
                    // The selector is an expression. A constant is taken
                    // now; anything else - an argument of the method the
                    // field is declared in, as this laptop's firmware
                    // reaches its system management registers - is worked
                    // out by the executor, which has the method's frame,
                    // and handed in as `bank`.
                    match Self::data(bytes, r.at) {
                        Some((v, next)) => {
                            value = v.as_int();
                            r.at = next;
                        }
                        None => r.at = self.skip(table, r.at, scope)?,
                    }
                    if let Some(worked_out) = bank {
                        value = worked_out;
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

    /// Gives a constant a home in the namespace.
    ///
    /// Numbers and strings need none; a buffer does, because something
    /// may later be given a window onto it.
    pub fn intern(&mut self, d: Datum) -> Value {
        match d {
            Datum::Int(n) => Value::Int(n),
            Datum::Str(s) => Value::Str(s),
            Datum::Named(s) => Value::Str(s),
            Datum::Bytes(b) => self.hold(b),
            Datum::List(items) => {
                Value::Package(items.into_iter().map(|i| self.intern(i)).collect())
            }
        }
    }

    /// Puts bytes in the arena and hands back a handle to them.
    pub fn hold(&mut self, bytes: Vec<u8>) -> Value {
        self.buffers.push(bytes);
        Value::Buffer(self.buffers.len() - 1)
    }

    /// The bytes behind a value, copied out for reading.
    /// Write through a reference.
    ///
    /// A buffer has identity, so its byte can be set where the bytes
    /// live. A package does not - `Value::Package` carries its
    /// elements by value - so the element is changed by reading the
    /// name that owns it, replacing the element and writing it back.
    pub fn write_place(&mut self, place: &Place, v: &Value) {
        match place {
            Place::BufferByte { handle, index } => {
                let byte = self.as_int(v) as u8;
                if let Some(b) = self.buffers.get_mut(*handle) {
                    if let Some(slot) = b.get_mut(*index) {
                        *slot = byte;
                    }
                }
            }
            Place::PackageElement { node, index } => {
                let value = self.deref(v);
                if let Kind::Named(Value::Package(items)) = &self.nodes[*node].kind {
                    let mut items = items.clone();
                    if *index < items.len() {
                        items[*index] = value;
                        self.nodes[*node].kind = Kind::Named(Value::Package(items));
                    }
                }
            }
        }
    }

    /// What a reference points at, or the value itself.
    ///
    /// Called wherever a value is actually wanted, so that a reference
    /// sitting in a local behaves like the thing it points at
    /// everywhere except as the target of a store. That is what
    /// firmware expects: ACPI's own interpreter dereferences in almost
    /// every context, and the one place it must not is the one place
    /// this is not called.
    pub fn deref(&self, v: &Value) -> Value {
        let Value::Ref(place) = v else { return v.clone() };
        match place {
            Place::PackageElement { node, index } => {
                match &self.nodes[*node].kind {
                    Kind::Named(Value::Package(items)) =>
                        items.get(*index).cloned().unwrap_or(Value::Uninit),
                    _ => Value::Uninit,
                }
            }
            Place::BufferByte { handle, index } => Value::Int(
                self.buffers.get(*handle).and_then(|b| b.get(*index))
                    .copied().unwrap_or(0) as u64),
        }
    }

    pub fn bytes_of(&self, v: &Value) -> Vec<u8> {
        let v = &self.deref(v);
        match v {
            Value::Buffer(i) => self.buffers.get(*i).cloned().unwrap_or_default(),
            Value::Str(s) => s.as_bytes().to_vec(),
            Value::Int(n) => n.to_le_bytes().to_vec(),
            _ => Vec::new(),
        }
    }

    /// A value as a number, buffers included.
    pub fn as_int(&self, v: &Value) -> u64 {
        let v = &self.deref(v);
        match v {
            Value::Int(n) => *n,
            Value::Buffer(i) => {
                let mut out = 0u64;
                if let Some(b) = self.buffers.get(*i) {
                    for (k, &byte) in b.iter().take(8).enumerate() {
                        out |= (byte as u64) << (8 * k);
                    }
                }
                out
            }
            _ => 0,
        }
    }

    /// A constant, as `Name` and the fixed fields of other things use.
    fn data(bytes: &[u8], at: usize) -> Option<(Datum, usize)> {
        let mut r = Reader::new(bytes, at);
        let op = r.byte()?;
        match op {
            ZERO => Some((Datum::Int(0), r.at)),
            ONE => Some((Datum::Int(1), r.at)),
            ONES => Some((Datum::Int(u64::MAX), r.at)),
            BYTE => Some((Datum::Int(r.byte()? as u64), r.at)),
            WORD => {
                let mut v = 0u64;
                for k in 0..2 {
                    v |= (r.byte()? as u64) << (8 * k);
                }
                Some((Datum::Int(v), r.at))
            }
            DWORD => {
                let mut v = 0u64;
                for k in 0..4 {
                    v |= (r.byte()? as u64) << (8 * k);
                }
                Some((Datum::Int(v), r.at))
            }
            QWORD => {
                let mut v = 0u64;
                for k in 0..8 {
                    v |= (r.byte()? as u64) << (8 * k);
                }
                Some((Datum::Int(v), r.at))
            }
            STRING => {
                let start = r.at;
                while r.peek()? != 0 {
                    r.at += 1;
                }
                let text = core::str::from_utf8(&bytes[start..r.at])
                    .unwrap_or("")
                    .into();
                Some((Datum::Str(text), r.at + 1))
            }
            OP_BUFFER => {
                let start = r.at;
                let len = r.pkg_length()?;
                let stop = start + len;
                // A buffer has a declared size *and* an initializer,
                // and the initializer is usually shorter - often empty.
                // The size is what the buffer is; the initializer only
                // fills the front of it.
                //
                // Getting this wrong is quiet and nasty. Firmware
                // writes `Name(GPSP, Buffer(0x28){})` - forty bytes,
                // nothing in them - and then carves named fields into
                // bytes 4, 8 and 12 of it from inside a method. Keeping
                // only the initializer makes that an empty buffer, and
                // every one of those writes then lands nowhere at all,
                // with nothing to show for it.
                let (size, after) = Self::data(bytes, r.at)?;
                let mut held = bytes.get(after..stop)?.to_vec();
                // Capped, because the size is read from a table and a
                // corrupt one should not be able to ask for a gigabyte.
                let declared = (size.as_int() as usize).min(1024 * 1024);
                if declared > held.len() {
                    held.resize(declared, 0);
                }
                Some((Datum::Bytes(held), stop))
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
                                    held.push(Datum::Named(text.join(".")));
                                    at = r.at;
                                }
                                _ => break,
                            }
                        }
                    }
                }
                Some((Datum::List(held), stop))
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
        if self.lost_package_writes != 0 {
            let _ = writeln!(out,
                "lost         {} write(s) through an Index into a package that no \
                 name holds", self.lost_package_writes);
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
                        let v = v.clone();
                        self.show(&mut out, &v);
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

impl Namespace {
    /// A value, short enough to put on one line.
    pub fn show(&self, out: &mut String, v: &Value) {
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
            Value::Ref(place) => {
                // Shown as what it points at, and said to be a
                // reference, because a value that printed as its
                // target would hide the one thing that makes it
                // different.
                let _ = write!(out, "reference to ");
                match place {
                    Place::PackageElement { node, index } => {
                        let _ = write!(out, "{}[{}] = ",
                            self.full_name(*node), index);
                    }
                    Place::BufferByte { handle, index } => {
                        let _ = write!(out, "buffer {} byte {} = ", handle, index);
                    }
                }
                let inner = self.deref(v);
                self.show(out, &inner);
            }
            Value::Buffer(i) => {
                let len = self.buffers.get(*i).map(|b| b.len()).unwrap_or(0);
                let _ = write!(out, "buffer[{}]", len);
                // Short buffers are usually the interesting ones - a
                // GUID, a pair of flags - and are worth showing.
                if let Some(b) = self.buffers.get(*i) {
                    if b.len() <= 16 && !b.is_empty() {
                        let _ = write!(out, " {{");
                        for (k, byte) in b.iter().enumerate() {
                            let _ = write!(out, "{}{:02x}", if k > 0 { " " } else { "" }, byte);
                        }
                        let _ = write!(out, "}}");
                    }
                }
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
                    self.show(out, item);
                }
                let _ = write!(out, "]");
            }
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
impl Namespace {
    /// Every `_STA` in the namespace, run, with the answers checked for
    /// legality.
    ///
    /// `_STA` tells the operating system whether a device is there and
    /// whether it is working. The specification defines five bits and
    /// no more, so a legal answer is at most `0x1F`. That is what makes
    /// this worth running: an interpreter that has lost its place does
    /// not return `0x1F` or `0`, it returns whatever happened to be in
    /// the register it read by mistake - a pointer, a vendor id, a
    /// temperature. A hundred methods all returning one of a handful of
    /// legal values is not something a broken interpreter produces.
    ///
    /// Running them is also exactly what an operating system is
    /// supposed to do; Linux runs every one of these while enumerating.
    /// They read, they do not act.
    pub fn status_of_everything(&mut self, m: &mut dyn Machine) -> Status {
        let mut out = Status::default();
        let mut which: Vec<usize> = Vec::new();
        for i in 0..self.nodes.len() {
            if self.nodes[i].name == *b"_STA"
                && matches!(self.nodes[i].kind, Kind::Method { args: 0, .. })
            {
                which.push(i);
            }
        }
        for node in which {
            out.tried += 1;
            match self.run_method(node, &[], m) {
                Ok(v) => {
                    let n = self.as_int(&v);
                    if n > 0x1F {
                        out.illegal += 1;
                        if out.worst.is_empty() {
                            out.worst = alloc::format!("{} said {:#x}", self.full_name(node), n);
                        }
                    } else if n & 1 == 1 {
                        out.present += 1;
                    } else {
                        out.absent += 1;
                    }
                }
                Err(e) => {
                    out.stopped += 1;
                    if out.why.is_empty() {
                        out.why = alloc::format!("{}: {}", self.full_name(node), e.text());
                    }
                }
            }
        }
        out
    }
}

impl Namespace {
    /// Every device the firmware gave this hardware id.
    ///
    /// An `_HID` is a vendor and a product number squeezed into four
    /// bytes, so `PNP0103` - the high precision timer - is `0x0301D041`
    /// and nothing else is. That makes it a way to find a device by
    /// what it is rather than by what this firmware chose to call it,
    /// which matters because the name differs between machines and the
    /// id does not.
    pub fn with_hid(&self, hid: u64) -> Vec<usize> {
        (0..self.nodes.len())
            .filter(|&i| self.nodes[i].name == *b"_HID")
            .filter(|&i| match &self.nodes[i].kind {
                Kind::Named(v) => self.as_int(v) == hid,
                _ => false,
            })
            .map(|i| self.nodes[i].parent)
            .collect()
    }

    /// A named child of a node, if there is one.
    pub fn child_named(&self, node: usize, name: &[u8; 4]) -> Option<usize> {
        self.nodes[node]
            .children
            .iter()
            .copied()
            .find(|&c| self.nodes[c].name == *name)
    }
}

/// One entry out of a resource buffer - what `_CRS` returns.
///
/// ## Why this exists
///
/// A device's addresses and interrupts are not in any table. They are
/// in a byte string that `_CRS` builds and returns, in a format that
/// predates ACPI entirely: it is the Plug and Play descriptor list the
/// ISA configuration mechanism used, carried forward unchanged because
/// everything already spoke it. Two shapes, distinguished by the top
/// bit of the first byte. A small item packs a four-bit name and a
/// three-bit length into that byte; a large item spends the byte on a
/// seven-bit name and follows it with a sixteen-bit length.
///
/// This machine makes the case for reading it. Its firmware leaves no
/// HPET table, so nothing in fixed format says where the timer is or
/// that it exists at all - and yet `_CRS` on the device answers
/// `0xFED00000`, four hundred bytes, interrupts 0 and 8. The bytecode
/// is the only description of that hardware the firmware offers. A
/// kernel that reads tables but not bytecode simply does not have a
/// high precision timer on this laptop.
#[derive(Debug, Clone, PartialEq)]
pub enum Resource {
    /// The legacy interrupt descriptor: a mask over IRQ 0 to 15,
    /// which is why it cannot describe anything an IO-APIC added.
    Irq { mask: u16, flags: u8 },
    Dma { mask: u8, flags: u8 },
    /// A port range the device decodes, which the firmware may leave
    /// adjustable - hence a minimum, a maximum and an alignment
    /// rather than one address.
    Io { min: u16, max: u16, align: u8, len: u8 },
    FixedIo { base: u16, len: u8 },
    FixedDma { request: u16, channel: u16, width: u8 },
    /// A memory window. The 24-bit, 32-bit and fixed forms all land
    /// here, because what a caller wants from all three is an address
    /// and a length.
    Memory { base: u64, len: u64, writable: bool },
    /// What a bridge passes through to the devices behind it.
    /// `kind` is 0 for memory, 1 for ports, 2 for bus numbers.
    Window { kind: u8, min: u64, max: u64, len: u64, translation: u64 },
    /// The modern interrupt descriptor, which names interrupts by
    /// number and is not confined to the first sixteen.
    Interrupts { numbers: Vec<u32>, flags: u8 },
    Gpio { kind: u8 },
    SerialBus { kind: u8 },
    Vendor,
    /// A descriptor this does not decode, kept rather than dropped so
    /// that a caller can tell "the device listed nothing" from "the
    /// device listed something I could not read".
    Unknown { tag: u8, len: usize },
}

impl Resource {
    /// The address and length, for the three forms that have one.
    pub fn span(&self) -> Option<(u64, u64)> {
        match *self {
            Resource::Memory { base, len, .. } => Some((base, len)),
            Resource::FixedIo { base, len } => Some((base as u64, len as u64)),
            Resource::Io { min, len, .. } => Some((min as u64, len as u64)),
            _ => None,
        }
    }

    /// Every interrupt this descriptor names, old form and new alike.
    pub fn interrupts(&self) -> Vec<u32> {
        match self {
            Resource::Irq { mask, .. } =>
                (0..16).filter(|b| mask & (1 << b) != 0).collect(),
            Resource::Interrupts { numbers, .. } => numbers.clone(),
            _ => Vec::new(),
        }
    }
}

/// How a resource buffer ended.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ending {
    /// On the end tag, as it should.
    Proper,
    /// At the last byte, without one. Tolerated, because a buffer
    /// sized exactly to its contents is common and harmless, but
    /// worth telling apart from the real thing.
    Implicit,
    /// A descriptor claimed more bytes than the buffer holds, so
    /// everything after it is unknown.
    Truncated,
}

/// Reads a resource buffer into descriptors.
///
/// Never fails: a descriptor it cannot name becomes `Unknown` with its
/// tag and length, and the walk carries on, because the length is in
/// the encoding and does not depend on understanding the contents.
/// Only a length that runs past the end stops it, which is the one
/// case a caller genuinely cannot work around.
pub fn resources(bytes: &[u8]) -> (Vec<Resource>, Ending) {
    let mut out = Vec::new();
    let mut at = 0usize;
    let n = |b: &[u8], i: usize, w: usize| -> u64 {
        let mut v = 0u64;
        for k in 0..w {
            v |= (*b.get(i + k).unwrap_or(&0) as u64) << (8 * k);
        }
        v
    };

    while at < bytes.len() {
        let first = bytes[at];
        // A zero byte is padding, not a descriptor - some firmware
        // sizes the buffer generously and leaves the tail blank.
        if first == 0 {
            return (out, Ending::Implicit);
        }
        let large = first & 0x80 != 0;
        let (tag, len, head) = if large {
            (first & 0x7F, n(bytes, at + 1, 2) as usize, 3)
        } else {
            ((first >> 3) & 0x0F, (first & 0x07) as usize, 1)
        };
        let body = at + head;
        if body + len > bytes.len() {
            return (out, Ending::Truncated);
        }
        let d = &bytes[body..body + len];

        let item = if large {
            match tag {
                // 24-bit memory range. Addresses are stored shifted
                // down by eight bits, which is the whole reason the
                // form exists: it described a megabyte of ISA memory
                // in two bytes.
                0x01 => Resource::Memory {
                    base: n(d, 1, 2) << 8,
                    len: n(d, 7, 2) << 8,
                    writable: d.first().map_or(false, |f| f & 1 != 0),
                },
                0x04 => Resource::Vendor,
                // 32-bit memory range, adjustable.
                0x05 => Resource::Memory {
                    base: n(d, 1, 4),
                    len: n(d, 13, 4),
                    writable: d.first().map_or(false, |f| f & 1 != 0),
                },
                // 32-bit fixed memory range - the common one, and the
                // one the timer on this machine uses.
                0x06 => Resource::Memory {
                    base: n(d, 1, 4),
                    len: n(d, 5, 4),
                    writable: d.first().map_or(false, |f| f & 1 != 0),
                },
                // Address space descriptors: word, dword and qword,
                // identical but for the width of their five numbers.
                0x08 => Resource::Window {
                    kind: d.first().copied().unwrap_or(0),
                    min: n(d, 5, 2), max: n(d, 7, 2),
                    len: n(d, 11, 2), translation: n(d, 9, 2),
                },
                0x07 => Resource::Window {
                    kind: d.first().copied().unwrap_or(0),
                    min: n(d, 7, 4), max: n(d, 11, 4),
                    len: n(d, 19, 4), translation: n(d, 15, 4),
                },
                0x0A => Resource::Window {
                    kind: d.first().copied().unwrap_or(0),
                    min: n(d, 11, 8), max: n(d, 19, 8),
                    len: n(d, 35, 8), translation: n(d, 27, 8),
                },
                // Extended interrupt: a flags byte, a count, then that
                // many 32-bit numbers.
                0x09 => {
                    let count = *d.get(1).unwrap_or(&0) as usize;
                    let mut numbers = Vec::new();
                    for k in 0..count {
                        if 2 + k * 4 + 4 <= d.len() {
                            numbers.push(n(d, 2 + k * 4, 4) as u32);
                        }
                    }
                    Resource::Interrupts { numbers, flags: d.first().copied().unwrap_or(0) }
                }
                0x0B => Resource::Window {
                    kind: d.first().copied().unwrap_or(0),
                    min: n(d, 8, 8), max: n(d, 16, 8),
                    len: n(d, 32, 8), translation: n(d, 24, 8),
                },
                0x0C | 0x0D => Resource::Gpio { kind: *d.get(1).unwrap_or(&0) },
                0x0E => Resource::SerialBus { kind: *d.get(5).unwrap_or(&0) },
                _ => Resource::Unknown { tag: first, len },
            }
        } else {
            match tag {
                // The flags byte is optional here. Absent, the
                // standard's defaults apply: edge triggered, active
                // high, not shared - which is 0x01 if spelled out.
                0x04 => Resource::Irq {
                    mask: n(d, 0, 2) as u16,
                    flags: if len > 2 { d[2] } else { 0x01 },
                },
                0x05 => Resource::Dma {
                    mask: d.first().copied().unwrap_or(0),
                    flags: d.get(1).copied().unwrap_or(0),
                },
                0x08 => Resource::Io {
                    min: n(d, 1, 2) as u16,
                    max: n(d, 3, 2) as u16,
                    align: *d.get(5).unwrap_or(&0),
                    len: *d.get(6).unwrap_or(&0),
                },
                0x09 => Resource::FixedIo {
                    base: n(d, 0, 2) as u16,
                    len: *d.get(2).unwrap_or(&0),
                },
                0x0A => Resource::FixedDma {
                    request: n(d, 0, 2) as u16,
                    channel: n(d, 2, 2) as u16,
                    width: *d.get(4).unwrap_or(&0),
                },
                0x0E => Resource::Vendor,
                // The end tag. Everything after it is outside the
                // list, which is how a buffer can be larger than the
                // resources it carries.
                0x0F => return (out, Ending::Proper),
                // Start and end of a dependent function: alternative
                // configurations the OS may choose between. Noted,
                // not acted on - nothing here reassigns resources.
                0x06 | 0x07 => Resource::Unknown { tag: first, len },
                _ => Resource::Unknown { tag: first, len },
            }
        };
        out.push(item);
        at = body + len;
    }
    (out, Ending::Implicit)
}

impl Namespace {
    /// Runs a device's `_CRS` and reads what it returns.
    ///
    /// `_CRS` is a method, not a value, on most devices - it reports
    /// what the device is decoding *now*, which generally means it
    /// reads a decode-enable bit or two before answering. So there is
    /// no way to get a device's addresses without running firmware
    /// code.
    pub fn resources_of(
        &mut self,
        device: usize,
        m: &mut impl Machine,
    ) -> Option<(Vec<Resource>, Ending)> {
        let crs = self.child_named(device, b"_CRS")?;
        let value = match &self.nodes[crs].kind {
            // Usually a method. Occasionally a plain buffer, on a
            // device whose resources cannot change.
            Kind::Named(v) => v.clone(),
            _ => self.run_method(crs, &[], m).ok()?,
        };
        let bytes = self.bytes_of(&value);
        if bytes.is_empty() {
            return None;
        }
        Some(resources(&bytes))
    }
}

/// `PNP0103`, the high precision timer, as an `_HID` holds it.
pub const HPET_ID: u64 = 0x0301_D041;

/// What came back from running every `_STA`.
#[derive(Default)]
pub struct Status {
    pub tried: usize,
    pub present: usize,
    pub absent: usize,
    /// Answers outside the five bits the specification defines, which
    /// is the number that says whether the walk was real.
    pub illegal: usize,
    pub stopped: usize,
    pub worst: String,
    pub why: String,
}

/// Only on the machine: everything above this is ordinary code and is
/// built for this computer too, by a harness that feeds it the same
/// tables dumped to a file. Finding a parser bug that way costs a
/// second instead of a reboot, so the door is left open deliberately.
#[cfg(target_os = "none")]
pub fn load_everything(phys_offset: x86_64::VirtAddr, rsdp: u64) -> Namespace {
    let mut space = Namespace::new();
    space.provide();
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
                let takes = match self.nodes[node].kind {
                    Kind::Method { args, .. } => args,
                    Kind::Builtin(Builtin::Supports) => 1,
                    _ => 0,
                };
                for _ in 0..takes {
                    end = self.skip(table, end, scope)?;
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

// ---------------------------------------------------------------
// Running it
// ---------------------------------------------------------------

/// Everything the bytecode can reach outside itself.
///
/// The firmware's methods read and write real addresses and real ports.
/// That is the entire point of them, and it is also what makes them
/// frightening to run: a method given the wrong argument writes to a
/// chipset register, and nothing about the write looks unusual.
///
/// So the machine is an argument rather than an assumption. The kernel
/// passes one that does the real thing. The harness on the development
/// machine passes one that records every access and returns zero, which
/// makes it possible to watch exactly what a method *would* touch
/// before letting it touch anything.
pub trait Machine {
    fn read_memory(&mut self, at: u64, width: u8) -> u64;
    fn write_memory(&mut self, at: u64, width: u8, value: u64);
    fn read_port(&mut self, port: u16, width: u8) -> u64;
    fn write_port(&mut self, port: u16, width: u8, value: u64);
    /// Configuration space, reached as bus/device/function/offset.
    fn read_config(&mut self, _at: u64, _width: u8) -> u64 {
        0
    }
    fn write_config(&mut self, _at: u64, _width: u8, _value: u64) {}
    fn sleep(&mut self, _ms: u64) {}
    fn stall(&mut self, _us: u64) {}
    /// The firmware telling the kernel something changed.
    fn notify(&mut self, _what: &str, _event: u64) {}
    /// Where a trace goes. The interpreter has no opinion about how
    /// text reaches a person, and the kernel and the development
    /// harness answer that differently.
    fn say(&mut self, _text: &str) {}
}

/// Why a method could not be run, or could not finish.
///
/// Every one of these names something specific. A method that stops has
/// left the machine part-way through whatever it was doing, so "it
/// failed" is not a useful thing to be told.
#[derive(Debug)]
pub enum Trouble {
    NoSuchName(String),
    NotAMethod(String),
    WrongArgumentCount { wanted: u8, given: usize },
    /// An opcode the executor does not implement, and where it was.
    Unimplemented(u16, usize),
    /// The bytecode ran off the end of its table, which means the
    /// reader lost its place.
    OffTheEnd(usize),
    /// Nesting past the limit, which in practice means a loop.
    TooDeep,
    /// A value used as something it is not.
    WrongKind(&'static str),
    /// A field whose region was never resolved. Reading it would return
    /// a number from the wrong place, so it does not.
    Unreachable(String),
    /// A loop that would not end.
    Spinning,
}

impl Trouble {
    pub fn text(&self) -> String {
        match self {
            Trouble::NoSuchName(n) => alloc::format!("no such name: {}", n),
            Trouble::NotAMethod(n) => alloc::format!("{} is not a method", n),
            Trouble::WrongArgumentCount { wanted, given } => {
                alloc::format!("wants {} arguments, given {}", wanted, given)
            }
            Trouble::Unimplemented(op, at) => {
                alloc::format!("opcode {:#06x} at {:#x} is not implemented", op, at)
            }
            Trouble::OffTheEnd(at) => alloc::format!("ran off the table at {:#x}", at),
            Trouble::TooDeep => String::from("nested too deep"),
            Trouble::WrongKind(what) => alloc::format!("expected {}", what),
            Trouble::Unreachable(n) => {
                alloc::format!("{} cannot be reached - its region is unresolved", n)
            }
            Trouble::Spinning => String::from("a loop did not end"),
        }
    }
}

/// One method's state while it runs.
struct Frame {
    locals: [Value; 8],
    args: Vec<Value>,
    /// Where names in this body resolve from: the method's own node.
    scope: usize,
    table: usize,
}

/// What a statement did to the flow of control.
enum Flow {
    Carry,
    Return(Value),
    Break,
    Continue,
}

/// How deep the executor will nest before refusing. Firmware is not
/// deeply recursive; anything near this is a runaway.
const DEEPEST: usize = 48;
/// How many times round a `While` before calling it stuck, by default.
/// Firmware polls hardware in loops, so this has to be generous on the
/// machine and is turned down by the harness, where nothing it polls
/// for will ever become true.
const MOST_TURNS: usize = 1_000_000;

impl Namespace {
    fn byte_at(&self, table: usize, i: usize) -> Result<u8, Trouble> {
        self.tables
            .get(table)
            .and_then(|t| t.get(i))
            .copied()
            .ok_or(Trouble::OffTheEnd(i))
    }

    /// Reads a name without holding a borrow on the table.
    fn name_at(&self, table: usize, i: usize) -> Result<(Path, usize), Trouble> {
        let bytes = self.tables.get(table).ok_or(Trouble::OffTheEnd(i))?;
        let mut r = Reader::new(bytes, i);
        let p = r.name().ok_or(Trouble::OffTheEnd(i))?;
        Ok((p, r.at))
    }

    fn pkg_at(&self, table: usize, i: usize) -> Result<(usize, usize), Trouble> {
        let bytes = self.tables.get(table).ok_or(Trouble::OffTheEnd(i))?;
        let mut r = Reader::new(bytes, i);
        let len = r.pkg_length().ok_or(Trouble::OffTheEnd(i))?;
        Ok((len, r.at))
    }

    /// Runs a method and gives back what it returned.
    ///
    /// The arguments are the caller's business: the firmware does not
    /// check them and a wrong one is simply acted upon. `WMNB` takes
    /// three, and what they mean is not written anywhere in the table.
    pub fn call(
        &mut self,
        path: &str,
        args: &[Value],
        m: &mut dyn Machine,
    ) -> Result<Value, Trouble> {
        let node = self
            .find(path)
            .ok_or_else(|| Trouble::NoSuchName(String::from(path)))?;
        self.run_method(node, args, m)
    }

    pub fn run_method(
        &mut self,
        node: usize,
        args: &[Value],
        m: &mut dyn Machine,
    ) -> Result<Value, Trouble> {
        // The objects we supply rather than the firmware, answered here
        // because they have no bytecode to run.
        if let Kind::Builtin(what) = self.nodes[node].kind {
            return Ok(match what {
                Builtin::Supports => {
                    let asked = match args.first() {
                        Some(Value::Str(s)) => s.clone(),
                        _ => String::new(),
                    };
                    Value::Int(if self.claims(&asked) { u64::MAX } else { 0 })
                }
                Builtin::Name => Value::Str(String::from("Microsoft Windows NT")),
                Builtin::Revision => Value::Int(2),
            });
        }
        let (table, from, to, wanted) = match self.nodes[node].kind {
            Kind::Method { table, from, to, args } => (table, from, to, args),
            _ => return Err(Trouble::NotAMethod(self.full_name(node))),
        };
        if args.len() != wanted as usize {
            return Err(Trouble::WrongArgumentCount {
                wanted,
                given: args.len(),
            });
        }
        let mut frame = Frame {
            locals: core::array::from_fn(|_| Value::Uninit),
            args: args.to_vec(),
            // Names written inside a method resolve against the method
            // itself, which is why a method is a node in the tree and
            // not just a range of bytes.
            scope: node,
            table,
        };
        match self.body(from, to, &mut frame, m, 0)? {
            Flow::Return(v) => Ok(v),
            // Falling off the end returns nothing, which is a real
            // answer and not a failure.
            _ => Ok(Value::Uninit),
        }
    }

    /// Runs a list of terms until one of them says to stop.
    fn body(
        &mut self,
        from: usize,
        to: usize,
        frame: &mut Frame,
        m: &mut dyn Machine,
        depth: usize,
    ) -> Result<Flow, Trouble> {
        if depth > DEEPEST {
            return Err(Trouble::TooDeep);
        }
        let mut at = from;
        while at < to {
            let (flow, next) = self.statement(at, to, frame, m, depth)?;
            if next <= at {
                return Err(Trouble::OffTheEnd(at));
            }
            at = next;
            match flow {
                Flow::Carry => {}
                other => return Ok(other),
            }
        }
        Ok(Flow::Carry)
    }

    /// One statement. Anything that is not control flow is an
    /// expression whose value is thrown away, which is how a method
    /// body is mostly written.
    fn statement(
        &mut self,
        at: usize,
        to: usize,
        frame: &mut Frame,
        m: &mut dyn Machine,
        depth: usize,
    ) -> Result<(Flow, usize), Trouble> {
        let table = frame.table;
        let op = self.byte_at(table, at)?;
        if self.trace {
            let second = self.byte_at(table, at + 1).unwrap_or(0);
            let shown = if op == OP_EXT {
                alloc::format!("{:#04x}{:02x}", op, second)
            } else {
                alloc::format!("{:#04x}", op)
            };
            m.say(&alloc::format!("  t{} {:#07x}  {}", table, at, shown));
        }
        match op {
            // If, and the Else that may follow it. The two are separate
            // opcodes, so taking the If means finding and stepping over
            // the Else, and not taking it means running it.
            OP_IF => {
                // A PkgLength counts from its own first byte, so the
                // block ends at that byte plus the length.
                let (len, after_len) = self.pkg_at(table, at + 1)?;
                let stop = at + 1 + len;
                let (cond, body_at) = self.eval(after_len, frame, m, depth + 1)?;
                let mut next = stop;
                let taken = self.as_int(&cond) != 0;
                if self.trace {
                    let n = self.as_int(&cond);
                    m.say(&alloc::format!(
                        "           if {:#x} -> {}", n, if taken { "taken" } else { "skipped" }));
                }
                // An Else is this If's only inside the block this If is
                // in. When the If is the last thing in the body of another
                // If, the byte after it is that one's Else: it was run as
                // this one's, and so a firmware's "otherwise" ran whenever
                // the last test inside its "if" came out false.
                let has_else = stop < to && self.byte_at(table, stop).ok() == Some(OP_ELSE);
                if taken {
                    let flow = self.body(body_at, stop, frame, m, depth + 1)?;
                    // Step over the Else, if there is one.
                    if has_else {
                        let (elen, _) = self.pkg_at(table, stop + 1)?;
                        next = stop + 1 + elen;
                    }
                    return Ok((flow, next));
                }
                if has_else {
                    let (elen, ebody) = self.pkg_at(table, stop + 1)?;
                    let eend = stop + 1 + elen;
                    let flow = self.body(ebody, eend, frame, m, depth + 1)?;
                    return Ok((flow, eend));
                }
                Ok((Flow::Carry, stop))
            }
            // An Else reached on its own means its If was taken and
            // already stepped past it, so this is a stray. Stepping
            // over it is the only safe thing.
            OP_ELSE => {
                let (len, _) = self.pkg_at(table, at + 1)?;
                Ok((Flow::Carry, at + 1 + len))
            }
            OP_WHILE => {
                let (len, after_len) = self.pkg_at(table, at + 1)?;
                let stop = at + 1 + len;
                let mut turns = 0usize;
                loop {
                    turns += 1;
                    if turns > self.turn_limit {
                        if self.trace {
                            m.say(&alloc::format!(
                                "    loop at t{} {:#x} gave up after {} turns",
                                table, at, turns - 1));
                        }
                        return Err(Trouble::Spinning);
                    }
                    let (cond, body_at) = self.eval(after_len, frame, m, depth + 1)?;
                    // The first few turns and then every thousandth:
                    // enough to see whether the condition is moving at
                    // all, without burying the trace.
                    if self.trace && (turns <= 4 || turns % 1000 == 0) {
                        let n = self.as_int(&cond);
                        m.say(&alloc::format!(
                            "    loop at t{} {:#x} turn {} condition {:#x}",
                            table, at, turns, n));
                    }
                    if self.as_int(&cond) == 0 {
                        break;
                    }
                    match self.body(body_at, stop, frame, m, depth + 1)? {
                        Flow::Break => break,
                        Flow::Carry | Flow::Continue => {}
                        Flow::Return(v) => return Ok((Flow::Return(v), stop)),
                    }
                }
                Ok((Flow::Carry, stop))
            }
            0xA4 => {
                let (v, next) = self.eval(at + 1, frame, m, depth + 1)?;
                Ok((Flow::Return(v), next))
            }
            0xA5 => Ok((Flow::Break, at + 1)),
            0x9F => Ok((Flow::Continue, at + 1)),
            0xA3 | 0xCC => Ok((Flow::Carry, at + 1)),
            // Everything else is an expression evaluated for its effect.
            _ => {
                let (_, next) = self.eval(at, frame, m, depth + 1)?;
                Ok((Flow::Carry, next))
            }
        }
    }
}

impl Namespace {
    /// Evaluates one expression and says where it ended.
    ///
    /// The shape table says how many operands an opcode has; this says
    /// what to do with them. Keeping those two apart is deliberate - a
    /// shape is a fact about the format and an operation is a choice,
    /// and the loader needs the first without the second.
    fn eval(
        &mut self,
        at: usize,
        frame: &mut Frame,
        m: &mut dyn Machine,
        depth: usize,
    ) -> Result<(Value, usize), Trouble> {
        if depth > DEEPEST {
            return Err(Trouble::TooDeep);
        }
        let table = frame.table;
        let first = self.byte_at(table, at)?;

        // Locals and arguments, which are just numbered slots.
        if (0x60..=0x67).contains(&first) {
            return Ok((frame.locals[(first - 0x60) as usize].clone(), at + 1));
        }
        if (0x68..=0x6E).contains(&first) {
            let i = (first - 0x68) as usize;
            let v = frame.args.get(i).cloned().unwrap_or(Value::Uninit);
            return Ok((v, at + 1));
        }

        // A constant, a buffer or a package: the loader already knows
        // how to read all of those.
        if matches!(
            first,
            0x00 | 0x01 | 0xFF | 0x0A | 0x0B | 0x0C | 0x0D | 0x0E
        ) {
            let read = Self::data(&self.tables[table], at);
            if let Some((d, next)) = read {
                return Ok((self.intern(d), next));
            }
        }
        if matches!(first, OP_BUFFER | OP_PACKAGE | OP_VAR_PACKAGE) {
            let read = Self::data(&self.tables[table], at);
            if let Some((d, next)) = read {
                // A buffer written out as a constant still gets a fresh
                // home every time it is evaluated, because a method
                // that builds one and carves names into it must not be
                // carving into the one the last call built.
                return Ok((self.intern(d), next));
            }
            // A buffer whose size is an expression rather than a
            // number: evaluate the size and give back that many zeroes,
            // which is what the firmware is asking for.
            let (len, after_len) = self.pkg_at(table, at + 1)?;
            let stop = at + 1 + len;
            let (size, _) = self.eval(after_len, frame, m, depth + 1)?;
            let n = self.as_int(&size) as usize;
            let made = self.hold(alloc::vec![0u8; n.min(64 * 1024)]);
            return Ok((made, stop));
        }

        // A name: either a value to read, a field to read through, or a
        // method to call.
        if starts_a_name(first) {
            let (path, after) = self.name_at(table, at)?;
            let node = self.resolve(frame.scope, &path).ok_or_else(|| {
                Trouble::NoSuchName(alloc::format!("{:?}", path.segs))
            })?;
            let callable = match self.nodes[node].kind {
                Kind::Method { args, .. } => Some(args),
                Kind::Builtin(Builtin::Supports) => Some(1),
                _ => None,
            };
            if let Some(args) = callable {
                let mut given = Vec::new();
                let mut arg_at = after;
                for _ in 0..args {
                    let (v, next) = self.eval(arg_at, frame, m, depth + 1)?;
                    given.push(v);
                    arg_at = next;
                }
                let v = self.run_method(node, &given, m)?;
                return Ok((v, arg_at));
            }
            let v = self.read_node(node, m)?;
            return Ok((v, after));
        }

        let (op, after_op) = if first == OP_EXT {
            (0x5B00 | self.byte_at(table, at + 1)? as u16, at + 2)
        } else {
            (first as u16, at + 1)
        };

        // Debug, Revision and the timer, which take nothing.
        match op {
            0x5B31 => return Ok((Value::Str(String::from("Debug")), after_op)),
            0x5B30 => return Ok((Value::Int(2), after_op)),
            0x5B33 => return Ok((Value::Int(0), after_op)),
            _ => {}
        }

        let form = shape(op).ok_or(Trouble::Unimplemented(op, at))?;

        // Two operands and a place to put the answer is the commonest
        // shape by a wide margin, so it is worth naming.
        let two_and_target = |n: &mut Self,
                              f: &mut Frame,
                              mm: &mut dyn Machine,
                              combine: fn(u64, u64) -> u64|
         -> Result<(Value, usize), Trouble> {
            let (a, next) = n.eval(after_op, f, mm, depth + 1)?;
            let (b, next) = n.eval(next, f, mm, depth + 1)?;
            let answer = Value::Int(combine(n.as_int(&a), n.as_int(&b)));
            let next = n.put(next, &answer, f, mm, depth + 1)?;
            Ok((answer, next))
        };
        let one_and_target = |n: &mut Self,
                              f: &mut Frame,
                              mm: &mut dyn Machine,
                              change: fn(u64) -> u64|
         -> Result<(Value, usize), Trouble> {
            let (a, next) = n.eval(after_op, f, mm, depth + 1)?;
            let answer = Value::Int(change(n.as_int(&a)));
            let next = n.put(next, &answer, f, mm, depth + 1)?;
            Ok((answer, next))
        };
        let compare = |n: &mut Self,
                       f: &mut Frame,
                       mm: &mut dyn Machine,
                       decide: fn(&Self, &Value, &Value) -> bool|
         -> Result<(Value, usize), Trouble> {
            let (a, next) = n.eval(after_op, f, mm, depth + 1)?;
            let (b, next) = n.eval(next, f, mm, depth + 1)?;
            let yes = decide(n, &a, &b);
            Ok((Value::Int(if yes { u64::MAX } else { 0 }), next))
        };

        match op {
            // Store is not an assignment to a variable; the target can
            // be a local, a name, a field, or an element of a package,
            // and which it is decides what the store means.
            0x70 => {
                let (v, next) = self.eval(after_op, frame, m, depth + 1)?;
                let next = self.put(next, &v, frame, m, depth + 1)?;
                Ok((v, next))
            }
            0x9D => {
                let (v, next) = self.eval(after_op, frame, m, depth + 1)?;
                let next = self.put(next, &v, frame, m, depth + 1)?;
                Ok((v, next))
            }

            0x72 => two_and_target(self, frame, m, |a, b| a.wrapping_add(b)),
            0x74 => two_and_target(self, frame, m, |a, b| a.wrapping_sub(b)),
            0x77 => two_and_target(self, frame, m, |a, b| a.wrapping_mul(b)),
            0x79 => two_and_target(self, frame, m, |a, b| {
                if b >= 64 { 0 } else { a << b }
            }),
            0x7A => two_and_target(self, frame, m, |a, b| {
                if b >= 64 { 0 } else { a >> b }
            }),
            0x7B => two_and_target(self, frame, m, |a, b| a & b),
            0x7C => two_and_target(self, frame, m, |a, b| !(a & b)),
            0x7D => two_and_target(self, frame, m, |a, b| a | b),
            0x7E => two_and_target(self, frame, m, |a, b| !(a | b)),
            0x7F => two_and_target(self, frame, m, |a, b| a ^ b),
            0x85 => two_and_target(self, frame, m, |a, b| {
                if b == 0 { 0 } else { a % b }
            }),
            0x80 => one_and_target(self, frame, m, |a| !a),
            0x81 => one_and_target(self, frame, m, |a| {
                if a == 0 { 0 } else { 64 - a.leading_zeros() as u64 }
            }),
            0x82 => one_and_target(self, frame, m, |a| {
                if a == 0 { 0 } else { a.trailing_zeros() as u64 + 1 }
            }),

            // Divide hands back two answers: the remainder first, then
            // the quotient, and the expression's own value is the
            // quotient.
            0x78 => {
                let (a, next) = self.eval(after_op, frame, m, depth + 1)?;
                let (b, next) = self.eval(next, frame, m, depth + 1)?;
                let (x, y) = (self.as_int(&a), self.as_int(&b));
                let (rem, quo) = if y == 0 {
                    (Value::Int(0), Value::Int(0))
                } else {
                    (Value::Int(x % y), Value::Int(x / y))
                };
                let next = self.put(next, &rem, frame, m, depth + 1)?;
                let next = self.put(next, &quo, frame, m, depth + 1)?;
                Ok((quo, next))
            }

            // Increment and decrement read their target, change it, and
            // write it back - so the operand is both source and
            // destination.
            0x75 | 0x76 => {
                let (a, next) = self.eval(after_op, frame, m, depth + 1)?;
                let n = self.as_int(&a);
                let answer = Value::Int(if op == 0x75 {
                    n.wrapping_add(1)
                } else {
                    n.wrapping_sub(1)
                });
                self.put(after_op, &answer, frame, m, depth + 1)?;
                Ok((answer, next))
            }

            0x90 => compare(self, frame, m, |n, a, b| {
                n.as_int(a) != 0 && n.as_int(b) != 0
            }),
            0x91 => compare(self, frame, m, |n, a, b| {
                n.as_int(a) != 0 || n.as_int(b) != 0
            }),
            0x93 => compare(self, frame, m, |n, a, b| n.same(a, b)),
            0x94 => compare(self, frame, m, |n, a, b| n.order(a, b) == Ordering::Greater),
            0x95 => compare(self, frame, m, |n, a, b| n.order(a, b) == Ordering::Less),
            0x92 => {
                let (a, next) = self.eval(after_op, frame, m, depth + 1)?;
                let yes = self.as_int(&a) == 0;
                Ok((Value::Int(if yes { u64::MAX } else { 0 }), next))
            }

            // SizeOf and ObjectType ask about a value rather than
            // compute with it.
            0x87 => {
                let (a, next) = self.eval(after_op, frame, m, depth + 1)?;
                let n = match &a {
                    Value::Buffer(i) => self.buffers.get(*i).map(|b| b.len()).unwrap_or(0),
                    Value::Str(s) => s.len(),
                    Value::Package(p) => p.len(),
                    _ => 0,
                };
                Ok((Value::Int(n as u64), next))
            }
            0x8E => {
                let (a, next) = self.eval(after_op, frame, m, depth + 1)?;
                // `ObjectType` of a reference is the type of the
                // thing it points at, which is what firmware asking
                // "is this a package" means by the question.
                let kind = match &self.deref(&a) {
                    Value::Uninit => 0,
                    Value::Int(_) => 1,
                    Value::Str(_) => 2,
                    Value::Buffer(_) => 3,
                    Value::Package(_) => 4,
                    // A reference to a reference is not a thing this
                    // makes, so there is nothing sensible to say.
                    Value::Ref(_) => 0,
                };
                Ok((Value::Int(kind), next))
            }

            // Conversions. Firmware uses these to build the strings and
            // buffers it hands back.
            0x99 => one_and_target(self, frame, m, |a| a),
            0x96 => {
                let (a, next) = self.eval(after_op, frame, m, depth + 1)?;
                let bytes = self.bytes_of(&a);
                let b = self.hold(bytes);
                let next = self.put(next, &b, frame, m, depth + 1)?;
                Ok((b, next))
            }
            0x98 | 0x97 => {
                let (a, next) = self.eval(after_op, frame, m, depth + 1)?;
                let text = if op == 0x98 {
                    alloc::format!("{:X}", self.as_int(&a))
                } else {
                    alloc::format!("{}", self.as_int(&a))
                };
                let v = Value::Str(text);
                let next = self.put(next, &v, frame, m, depth + 1)?;
                Ok((v, next))
            }

            // Concat and Mid, which firmware uses on the buffers it
            // builds for _DSM and the WMI methods.
            0x73 => {
                let (a, next) = self.eval(after_op, frame, m, depth + 1)?;
                let (b, next) = self.eval(next, frame, m, depth + 1)?;
                let v = match (&a, &b) {
                    (Value::Str(x), Value::Str(y)) => {
                        let mut s = x.clone();
                        s.push_str(y);
                        Value::Str(s)
                    }
                    _ => {
                        let mut bytes = self.bytes_of(&a);
                        bytes.extend_from_slice(&self.bytes_of(&b));
                        self.hold(bytes)
                    }
                };
                let next = self.put(next, &v, frame, m, depth + 1)?;
                Ok((v, next))
            }
            0x9E => {
                let (src, next) = self.eval(after_op, frame, m, depth + 1)?;
                let (start, next) = self.eval(next, frame, m, depth + 1)?;
                let (count, next) = self.eval(next, frame, m, depth + 1)?;
                let (i, n) = (self.as_int(&start) as usize, self.as_int(&count) as usize);
                let v = match &src {
                    Value::Str(s) => {
                        let taken: String = s.chars().skip(i).take(n).collect();
                        Value::Str(taken)
                    }
                    other => {
                        let b = self.bytes_of(other);
                        let end = (i + n).min(b.len());
                        let taken = if i < b.len() { b[i..end].to_vec() } else { Vec::new() };
                        self.hold(taken)
                    }
                };
                let next = self.put(next, &v, frame, m, depth + 1)?;
                Ok((v, next))
            }

            // Index into a package, buffer or string. The result is
            // meant to be a reference; this gives back the element,
            // which is right for reading and is noted where it is not.
            0x88 => {
                // Kept so a package can be written back to the name
                // that owns it; packages carry their elements by value.
                let source_node = if starts_a_name(self.byte_at(table, after_op)?) {
                    let (path, _) = self.name_at(table, after_op)?;
                    self.resolve(frame.scope, &path)
                } else {
                    None
                };
                let (src, next) = self.eval(after_op, frame, m, depth + 1)?;
                let (which, next) = self.eval(next, frame, m, depth + 1)?;
                let i = self.as_int(&which) as usize;
                let v = match &src {
                    Value::Package(p) => p.get(i).cloned().unwrap_or(Value::Uninit),
                    Value::Buffer(h) => Value::Int(
                        self.buffers
                            .get(*h)
                            .and_then(|b| b.get(i))
                            .copied()
                            .unwrap_or(0) as u64,
                    ),
                    Value::Str(s) => {
                        Value::Int(s.as_bytes().get(i).copied().unwrap_or(0) as u64)
                    }
                    _ => Value::Uninit,
                };
                // A reference, but only when there is somewhere to
                // put one.
                //
                // The third operand of Index is its target. When it is
                // the null name the bytecode is using the index inline
                // and wants the element - which is what every working
                // method in this laptop's firmware does today, so that
                // path is left exactly as it was. When there is a real
                // target, the firmware is asking to keep the place and
                // write through it later, and that is the thing this
                // interpreter could not say.
                let wants_a_place = self.byte_at(table, next)? != 0x00;
                let place = if !wants_a_place {
                    None
                } else {
                    match (&source_node, &src) {
                        (Some(node), Value::Package(_)) =>
                            Some(Place::PackageElement { node: *node, index: i }),
                        (_, Value::Buffer(h)) =>
                            Some(Place::BufferByte { handle: *h, index: i }),
                        // A package no name holds has nowhere to point
                        // at, so the element's value goes in the target
                        // and a later store through it is the loss this
                        // already counts.
                        _ => None,
                    }
                };
                let handed = match place {
                    Some(p) => Value::Ref(p),
                    None => {
                        if wants_a_place {
                            self.lost_package_writes += 1;
                        }
                        v
                    }
                };
                let next = self.put(next, &handed, frame, m, depth + 1)?;
                Ok((handed, next))
            }

            // Match, which searches a package. Rare, and firmware that
            // uses it uses it for processor tables.
            0x89 => {
                let (pkg, next) = self.eval(after_op, frame, m, depth + 1)?;
                let op1 = self.byte_at(table, next)?;
                let (a, next) = self.eval(next + 1, frame, m, depth + 1)?;
                let op2 = self.byte_at(table, next)?;
                let (b, next) = self.eval(next + 1, frame, m, depth + 1)?;
                let (start, next) = self.eval(next, frame, m, depth + 1)?;
                let found = match &pkg {
                    Value::Package(items) => items
                        .iter()
                        .enumerate()
                        .skip(self.as_int(&start) as usize)
                        .find(|(_, item)| {
                            self.matches(op1, item, &a) && self.matches(op2, item, &b)
                        })
                        .map(|(i, _)| i as u64),
                    _ => None,
                };
                Ok((Value::Int(found.unwrap_or(u64::MAX)), next))
            }

            // Waiting and timing. A kernel that ignored these would run
            // firmware faster than the hardware it talks to.
            0x5B21 => {
                let (a, next) = self.eval(after_op, frame, m, depth + 1)?;
                m.stall(self.as_int(&a));
                Ok((Value::Uninit, next))
            }
            0x5B22 => {
                let (a, next) = self.eval(after_op, frame, m, depth + 1)?;
                m.sleep(self.as_int(&a));
                Ok((Value::Uninit, next))
            }

            // Mutexes. One interpreter runs at a time behind a lock, so
            // acquiring always succeeds - which is the right answer for
            // one thread and the wrong one for two, and is written here
            // so that changing it later is a decision and not a
            // discovery.
            0x5B23 => {
                let next = self.skip(table, after_op, frame.scope)
                    .ok_or(Trouble::OffTheEnd(after_op))?;
                Ok((Value::Int(0), next + 2))
            }
            0x5B27 | 0x5B24 | 0x5B26 => {
                let next = self.skip(table, after_op, frame.scope)
                    .ok_or(Trouble::OffTheEnd(after_op))?;
                Ok((Value::Uninit, next))
            }

            // Notify: the firmware telling the kernel that something
            // about a device changed. Passed on rather than swallowed,
            // because a docking event or a lid close arrives this way.
            0x86 => {
                let (what, next) = self.name_at(table, after_op)?;
                let (event, next) = self.eval(next, frame, m, depth + 1)?;
                let named = self
                    .resolve(frame.scope, &what)
                    .map(|n| self.full_name(n))
                    .unwrap_or_else(|| String::from("?"));
                let code = self.as_int(&event);
                m.notify(&named, code);
                Ok((Value::Uninit, next))
            }

            // CondRefOf asks whether a name exists without failing when
            // it does not, which is how firmware tests for optional
            // objects.
            0x5B12 => {
                let (path, next) = self.name_at(table, after_op)?;
                let there = self.resolve(frame.scope, &path).is_some();
                let answer = Value::Int(if there { u64::MAX } else { 0 });
                let next = self.put(next, &answer, frame, m, depth + 1)?;
                Ok((answer, next))
            }
            // RefOf passes its argument along; DerefOf follows it.
            //
            // These shared an arm because nothing could be followed.
            0x71 => {
                let (v, next) = self.eval(after_op, frame, m, depth + 1)?;
                Ok((v, next))
            }
            0x83 => {
                let (v, next) = self.eval(after_op, frame, m, depth + 1)?;
                Ok((self.deref(&v), next))
            }

            // The field makers. These lay a name over a buffer, which
            // is how firmware describes a structure: build a block of
            // bytes, carve names into it, fill them in, hand it back.
            // `_CRS` - what resources a device needs - is written this
            // way in almost every device in this table.
            0x8A | 0x8B | 0x8C | 0x8D | 0x8F | 0x5B13 => {
                let (source, next) = self.eval(after_op, frame, m, depth + 1)?;
                let (index, next) = self.eval(next, frame, m, depth + 1)?;
                // CreateField alone takes a bit count as well, and
                // counts in bits rather than bytes.
                let (bits, next) = if op == 0x5B13 {
                    let (n, next) = self.eval(next, frame, m, depth + 1)?;
                    (self.as_int(&n) as usize, next)
                } else {
                    let width = match op {
                        0x8D => 1,
                        0x8C => 8,
                        0x8B => 16,
                        0x8A => 32,
                        _ => 64,
                    };
                    (width, next)
                };
                let bit = if op == 0x5B13 || op == 0x8D {
                    self.as_int(&index) as usize
                } else {
                    self.as_int(&index) as usize * 8
                };
                let (path, next) = self.name_at(table, next)?;
                let buffer = match source {
                    Value::Buffer(i) => i,
                    // Not a buffer: firmware has asked for a window
                    // onto something that cannot have one. Saying so
                    // beats carving into a buffer invented here.
                    _ => return Err(Trouble::WrongKind("a buffer to carve a field from")),
                };
                let node = self
                    .make(frame.scope, &path, None)
                    .ok_or(Trouble::OffTheEnd(at))?;
                self.nodes[node].kind = Kind::Slice { buffer, bit, bits };
                Ok((Value::Uninit, next))
            }

            // A name declared inside a method body. Legal, common, and
            // it belongs to the method rather than to the table.
            0x08 => {
                let (path, next) = self.name_at(table, after_op)?;
                let read = Self::data(&self.tables[table], next);
                let (value, next) = match read {
                    Some((d, end)) => (self.intern(d), end),
                    None => {
                        let (v, end) = self.eval(next, frame, m, depth + 1)?;
                        (v, end)
                    }
                };
                let node = self
                    .make(frame.scope, &path, None)
                    .ok_or(Trouble::OffTheEnd(at))?;
                self.nodes[node].kind = Kind::Named(value);
                Ok((Value::Uninit, next))
            }

            // A region declared inside a method body, whose address is
            // usually worked out by the code just above it. These are
            // the twenty-nine the loader had to leave unresolved.
            0x5B80 => {
                let (path, next) = self.name_at(table, after_op)?;
                let space = self.byte_at(table, next)?;
                let (offset, next) = self.eval(next + 1, frame, m, depth + 1)?;
                let (length, next) = self.eval(next, frame, m, depth + 1)?;
                let offset = self.as_int(&offset);
                let length = self.as_int(&length);
                let node = self
                    .make(frame.scope, &path, None)
                    .ok_or(Trouble::OffTheEnd(at))?;
                self.nodes[node].kind = Kind::Region { space, offset, length };
                Ok((Value::Uninit, next))
            }

            // A field list inside a method body, which follows such a
            // region. The names are made the same way the loader makes
            // them, against the method's own scope.
            0x5B81 | 0x5B86 | 0x5B87 => {
                let end = self
                    .skip(table, at, frame.scope)
                    .ok_or(Trouble::OffTheEnd(at))?;
                let scope = frame.scope;
                // A bank field's selector, worked out here where the
                // method's arguments and locals are. The loader can only
                // take a constant, and took any other as zero: every
                // field behind such a bank then selected bank zero,
                // whichever was asked for.
                let bank = if op == 0x5B87 {
                    let (_, names) = self.pkg_at(table, after_op)?;
                    let (_, second) = self.name_at(table, names)?;
                    let (_, selector) = self.name_at(table, second)?;
                    let (v, _) = self.eval(selector, frame, m, depth + 1)?;
                    Some(self.as_int(&v))
                } else {
                    None
                };
                self.extended(table, (op & 0xFF) as u8, after_op, end, scope, bank);
                Ok((Value::Uninit, end))
            }

            _ => {
                // Not implemented, but its length is known, so the
                // caller is told exactly what is missing rather than
                // being handed a wrong answer.
                let _ = form;
                Err(Trouble::Unimplemented(op, at))
            }
        }
    }
}

use core::cmp::Ordering;

impl Namespace {
    /// Whether two values are the same, which depends on what they are.
    /// A buffer compares by its contents, not by which buffer it is.
    pub fn same(&self, a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Str(x), Value::Str(y)) => x == y,
            (Value::Buffer(_), Value::Buffer(_)) => self.bytes_of(a) == self.bytes_of(b),
            _ => self.as_int(a) == self.as_int(b),
        }
    }

    pub fn order(&self, a: &Value, b: &Value) -> Ordering {
        match (a, b) {
            (Value::Str(x), Value::Str(y)) => x.cmp(y),
            _ => self.as_int(a).cmp(&self.as_int(b)),
        }
    }

    /// One of `Match`'s six comparison codes.
    fn matches(&self, code: u8, item: &Value, against: &Value) -> bool {
        match code {
            0 => true, // match everything
            1 => self.same(item, against),
            2 => self.order(item, against) != Ordering::Greater,
            3 => self.order(item, against) == Ordering::Less,
            4 => self.order(item, against) != Ordering::Less,
            5 => self.order(item, against) == Ordering::Greater,
            _ => false,
        }
    }
}

impl Namespace {
    /// Writes a value to wherever an expression says to put it, and
    /// says where that expression ended.
    ///
    /// A target is an expression, not a variable. `Zero` means throw
    /// the answer away, which firmware uses constantly - most of the
    /// arithmetic in a table ignores the target and uses the returned
    /// value instead.
    fn put(
        &mut self,
        at: usize,
        v: &Value,
        frame: &mut Frame,
        m: &mut dyn Machine,
        depth: usize,
    ) -> Result<usize, Trouble> {
        let table = frame.table;
        let first = self.byte_at(table, at)?;

        // The null target: the answer is not wanted anywhere.
        if first == 0x00 {
            return Ok(at + 1);
        }
        if (0x60..=0x67).contains(&first) {
            // A local holding a reference is written *through*, not
            // over.
            //
            // This is the other half of `Index(PKG, 2, Local0)`
            // followed by `Store(5, Local0)`, and the half that makes
            // the pair mean anything. Firmware writes it constantly
            // and ACPI's own interpreter follows the reference, so a
            // store that replaced the local would quietly lose the
            // write - which is the behaviour this is undoing.
            let slot = (first - 0x60) as usize;
            if let Value::Ref(place) = frame.locals[slot].clone() {
                self.write_place(&place, v);
                return Ok(at + 1);
            }
            frame.locals[slot] = v.clone();
            return Ok(at + 1);
        }
        if (0x68..=0x6E).contains(&first) {
            let i = (first - 0x68) as usize;
            while frame.args.len() <= i {
                frame.args.push(Value::Uninit);
            }
            frame.args[i] = v.clone();
            return Ok(at + 1);
        }
        if starts_a_name(first) {
            let (path, after) = self.name_at(table, at)?;
            let node = self.resolve(frame.scope, &path).ok_or_else(|| {
                Trouble::NoSuchName(alloc::format!("{:?}", path.segs))
            })?;
            self.write_node(node, v, m)?;
            return Ok(after);
        }
        // The debug object: a write to it is the firmware talking.
        if first == OP_EXT && self.byte_at(table, at + 1)? == 0x31 {
            return Ok(at + 2);
        }
        // An Index into a package or a buffer, used as the place to
        // write. `Store(Local0, Index(PKG, 2))` is the common shape.
        //
        // This used to evaluate the expression for its position and
        // throw the write away, which is what "writes through an Index
        // do not land" in the boot report meant. A method that filled
        // a package element by element saw every write vanish and read
        // its own zeroes back.
        if first == 0x88 {
            return self.put_through_index(at, v, frame, m, depth);
        }

        // Anything else is an expression that names a place. Evaluated
        // for its position; the write is not done through one of these.
        let next = self
            .skip(table, at, frame.scope)
            .ok_or(Trouble::OffTheEnd(at))?;
        let _ = (m, depth);
        Ok(next)
    }

    /// Write through `Index(source, which)` used as a target.
    ///
    /// Two kinds of thing can be written into. A buffer already has
    /// identity - the value is a handle and the bytes live in one
    /// place - so a byte can be set without knowing where the buffer
    /// came from. A package does not: `Value::Package` carries its
    /// elements by value, so the only writable package is one that a
    /// name holds, and the element is changed by reading the name,
    /// replacing the element and writing it back.
    ///
    /// An index past the end is ignored rather than refused, which is
    /// what firmware that computes an index off by one expects: the
    /// specification makes it an error, and every real interpreter
    /// lets it pass.
    fn put_through_index(
        &mut self,
        at: usize,
        v: &Value,
        frame: &mut Frame,
        m: &mut dyn Machine,
        depth: usize,
    ) -> Result<usize, Trouble> {
        let table = frame.table;
        let after_op = at + 1;

        // The source, kept as a name where it is one so the package it
        // holds can be written back.
        let first = self.byte_at(table, after_op)?;
        let (node, source, next) = if starts_a_name(first) {
            let (path, after) = self.name_at(table, after_op)?;
            let node = self.resolve(frame.scope, &path).ok_or_else(|| {
                Trouble::NoSuchName(alloc::format!("{:?}", path.segs))
            })?;
            let value = self.read_node(node, m)?;
            (Some(node), value, after)
        } else {
            let (value, after) = self.eval(after_op, frame, m, depth + 1)?;
            (None, value, after)
        };

        let (which, next) = self.eval(next, frame, m, depth + 1)?;
        let i = self.as_int(&which) as usize;

        let element = match &source {
            Value::Buffer(h) => {
                // The byte, written where the bytes actually live.
                let byte = self.as_int(v) as u8;
                if let Some(b) = self.buffers.get_mut(*h) {
                    if let Some(slot) = b.get_mut(i) {
                        *slot = byte;
                    }
                }
                Value::Int(byte as u64)
            }
            Value::Package(items) => {
                let mut items = items.clone();
                if i < items.len() {
                    items[i] = v.clone();
                }
                let element = items.get(i).cloned().unwrap_or(Value::Uninit);
                match node {
                    Some(node) => self.write_node(node, &Value::Package(items), m)?,
                    // A package that came from an expression has
                    // nowhere to be written back to. Saying so beats
                    // dropping the write in silence, which is the
                    // habit this whole change is undoing.
                    None => self.lost_package_writes += 1,
                }
                element
            }
            _ => Value::Uninit,
        };

        // Index's own optional target, which receives the element.
        self.put(next, &element, frame, m, depth + 1)
    }

    /// Reads whatever a name holds.
    pub fn read_node(&mut self, node: usize, m: &mut dyn Machine) -> Result<Value, Trouble> {
        match self.nodes[node].kind.clone() {
            Kind::Named(v) => Ok(v),
            Kind::Field { through, bit, bits, flags } => {
                self.read_field(node, through, bit, bits, flags, m)
            }
            Kind::Slice { buffer, bit, bits } => Ok(self.read_slice(buffer, bit, bits)),
            // A region, a device or a scope used as a value is a
            // reference to itself, which is what firmware passing a
            // device to a method means.
            _ => Ok(Value::Int(node as u64)),
        }
    }

    fn write_node(
        &mut self,
        node: usize,
        v: &Value,
        m: &mut dyn Machine,
    ) -> Result<(), Trouble> {
        match self.nodes[node].kind.clone() {
            Kind::Field { through, bit, bits, flags } => {
                self.write_field(node, through, bit, bits, flags, v, m)
            }
            Kind::Slice { buffer, bit, bits } => {
                let n = self.as_int(v);
                let bytes = self.bytes_of(v);
                self.write_slice(buffer, bit, bits, n, &bytes);
                Ok(())
            }
            // A plain name takes the value, which is how firmware uses
            // the globals it declares with Name().
            _ => {
                self.nodes[node].kind = Kind::Named(v.clone());
                Ok(())
            }
        }
    }
}

impl Namespace {
    /// Where a region lives, if it is known.
    fn region_of(&self, node: usize) -> Result<(u8, u64), Trouble> {
        match self.nodes[node].kind {
            Kind::Region { space, offset, .. } => Ok((space, offset)),
            _ => Err(Trouble::Unreachable(self.full_name(node))),
        }
    }

    /// How wide a single access to a field must be, in bytes.
    ///
    /// The flags say, and when they say "any" the width has to be
    /// chosen. This picks the narrowest that is legal, because a wide
    /// read of a narrow register is not a bigger read - on some
    /// hardware it is a different one, and on a port it may not be
    /// allowed at all.
    fn width_for(flags: u8, bits: usize) -> u8 {
        match flags & 0x0F {
            1 => 1,
            2 => 2,
            3 => 4,
            4 => 8,
            // Buffer access, used for the embedded controller and for
            // long fields; a byte at a time is always correct.
            5 => 1,
            _ => {
                if bits <= 8 {
                    1
                } else if bits <= 16 {
                    2
                } else if bits <= 32 {
                    4
                } else {
                    8
                }
            }
        }
    }

    fn fetch(&self, m: &mut dyn Machine, space: u8, at: u64, width: u8) -> u64 {
        match space {
            0 => m.read_memory(at, width),
            1 => m.read_port(at as u16, width),
            2 => m.read_config(at, width),
            _ => 0,
        }
    }

    fn deposit(&self, m: &mut dyn Machine, space: u8, at: u64, width: u8, v: u64) {
        match space {
            0 => m.write_memory(at, width, v),
            1 => m.write_port(at as u16, width, v),
            2 => m.write_config(at, width, v),
            _ => {}
        }
    }

    /// Reads a field's bits.
    ///
    /// Fields are bit-granular and regions are not. A field of three
    /// bits starting at bit thirteen means: read the aligned unit or
    /// units that cover bits 13 to 15, shift, and mask. Getting the
    /// alignment wrong reads a real register at a real address and
    /// returns a plausible number, which is the worst kind of wrong.
    fn read_field(
        &mut self,
        node: usize,
        through: Through,
        bit: usize,
        bits: usize,
        flags: u8,
        m: &mut dyn Machine,
    ) -> Result<Value, Trouble> {
        // A long field is a buffer, read a byte at a time.
        if bits > 64 {
            let mut out = Vec::new();
            let mut taken = 0;
            while taken < bits {
                let byte = self.read_span(node, through, bit + taken, 8.min(bits - taken), flags, m)?;
                out.push(byte as u8);
                taken += 8;
            }
            return Ok(self.hold(out));
        }
        Ok(Value::Int(self.read_span(node, through, bit, bits, flags, m)?))
    }

    fn read_span(
        &mut self,
        node: usize,
        through: Through,
        bit: usize,
        bits: usize,
        flags: u8,
        m: &mut dyn Machine,
    ) -> Result<u64, Trouble> {
        let (region, extra) = self.settle_window(node, through, m)?;
        let (space, base) = self.region_of(region)?;
        let width = Self::width_for(flags, bits);
        let w = width as usize;

        // The aligned units that cover this field's bits.
        let first = (bit / 8 / w) * w;
        let last = ((bit + bits - 1) / 8 / w) * w;
        let mut whole: u128 = 0;
        let mut unit = first;
        let mut shift = 0;
        while unit <= last {
            let got = self.fetch(m, space, base + extra + unit as u64, width) as u128;
            whole |= got << shift;
            shift += 8 * w;
            unit += w;
            if shift >= 128 {
                break;
            }
        }
        let inside = bit - first * 8;
        let mask = if bits >= 64 { u64::MAX } else { (1u64 << bits) - 1 };
        Ok(((whole >> inside) as u64) & mask)
    }

    /// Writes a field's bits, reading first when they do not fill their
    /// unit - otherwise a three-bit write would clear the other
    /// twenty-nine bits of the register it sits in.
    fn write_field(
        &mut self,
        node: usize,
        through: Through,
        bit: usize,
        bits: usize,
        flags: u8,
        v: &Value,
        m: &mut dyn Machine,
    ) -> Result<(), Trouble> {
        if bits > 64 {
            let bytes = self.bytes_of(v);
            let mut done = 0;
            while done < bits {
                let byte = bytes.get(done / 8).copied().unwrap_or(0) as u64;
                self.write_span(node, through, bit + done, 8.min(bits - done), flags, byte, m)?;
                done += 8;
            }
            return Ok(());
        }
        let n = self.as_int(v);
        self.write_span(node, through, bit, bits, flags, n, m)
    }

    fn write_span(
        &mut self,
        node: usize,
        through: Through,
        bit: usize,
        bits: usize,
        flags: u8,
        v: u64,
        m: &mut dyn Machine,
    ) -> Result<(), Trouble> {
        let (region, extra) = self.settle_window(node, through, m)?;
        let (space, base) = self.region_of(region)?;
        let width = Self::width_for(flags, bits);
        let w = width as usize;

        let first = (bit / 8 / w) * w;
        let last = ((bit + bits - 1) / 8 / w) * w;
        let units = (last - first) / w + 1;
        let inside = bit - first * 8;
        let mask = if bits >= 64 { u64::MAX } else { (1u64 << bits) - 1 };

        // Whether the old contents have to be kept. The update rule in
        // the flags says what to do with the bits this field does not
        // cover: keep them, set them, or clear them. Firmware depends
        // on this - a status register is often "write one to clear",
        // and preserving a bit there would clear something else.
        let rule = (flags >> 5) & 0x03;
        let covers_all = inside == 0 && bits == 8 * w * units;
        let mut whole: u128 = match rule {
            1 => u128::MAX,                 // set what is not covered
            2 => 0,                         // clear what is not covered
            _ if covers_all => 0,
            _ => {
                // Preserve: read it back first.
                let mut got: u128 = 0;
                let mut shift = 0;
                for k in 0..units {
                    let unit = first + k * w;
                    let piece =
                        self.fetch(m, space, base + extra + unit as u64, width) as u128;
                    got |= piece << shift;
                    shift += 8 * w;
                }
                got
            }
        };
        whole &= !((mask as u128) << inside);
        whole |= ((v & mask) as u128) << inside;

        let mut shift = 0;
        for k in 0..units {
            let unit = first + k * w;
            let piece = ((whole >> shift) as u64) & width_mask(width);
            self.deposit(m, space, base + extra + unit as u64, width, piece);
            shift += 8 * w;
        }
        Ok(())
    }

    /// Resolves a field's access path down to one region and an extra
    /// offset, performing whatever selection the path requires first.
    ///
    /// An index field means writing the offset to one register before
    /// reading another, and a bank field means selecting a bank. Both
    /// are side effects that have to happen in order, which is why this
    /// is not a pure lookup.
    /// Work out a region's address, for the ones whose operands were
    /// expressions rather than numbers.
    ///
    /// Firmware writes these constantly: an address that is a name set
    /// earlier, or a sum, or a field in another structure. The loader
    /// cannot evaluate them because there is no executor yet, so it
    /// writes down where they sit and moves on - and for a long time
    /// nothing ever came back for them. The region kept offset zero
    /// and length zero, and every field over it read physical page
    /// zero and returned success.
    ///
    /// Resolved on first use rather than at load, and that is the
    /// right moment rather than a convenience: the address may be set
    /// by `_INI` or by a vendor method, so working it out at load time
    /// would cache a zero that was correct when it was read and wrong
    /// by the time it mattered.
    fn settle_region(&mut self, node: usize, m: &mut dyn Machine) -> Result<bool, Trouble> {
        if self.unresolved.contains(&node) {
            return Ok(false);
        }
        let Some(i) = self.computed.iter().position(|(n, _, _)| *n == node) else {
            // Its operands were constants, or it has been settled
            // already. Either way there is nothing to do.
            return Ok(true);
        };
        let (_, table, starts) = self.computed[i];
        // Taken off the list before evaluating, not after. An address
        // that depends on a field in another deferred region would
        // otherwise arrive back here and recurse without end.
        self.computed.remove(i);

        let mut frame = Frame {
            locals: core::array::from_fn(|_| Value::Uninit),
            args: Vec::new(),
            scope: self.nodes[node].parent,
            table,
        };
        let settled = (|| -> Result<(u64, u64), Trouble> {
            let (offset, next) = self.eval(starts, &mut frame, m, 0)?;
            let (length, _) = self.eval(next, &mut frame, m, 0)?;
            Ok((self.as_int(&offset), self.as_int(&length)))
        })();

        match settled {
            // A zero length is not a region. Whatever the expression
            // evaluated to, nothing has told us where this is, so it
            // is recorded as unreachable rather than left looking like
            // a region at address zero.
            Ok((_, 0)) | Err(_) => {
                self.unresolved.push(node);
                Ok(false)
            }
            Ok((offset, length)) => {
                if let Kind::Region { space, .. } = self.nodes[node].kind {
                    self.nodes[node].kind = Kind::Region { space, offset, length };
                }
                Ok(true)
            }
        }
    }

    fn settle_window(
        &mut self,
        node: usize,
        through: Through,
        m: &mut dyn Machine,
    ) -> Result<(usize, u64), Trouble> {
        match through {
            Through::Region(r) => {
                if matches!(self.nodes[r].kind, Kind::Region { .. }) {
                    // Resolved on demand, and refused if it will not
                    // resolve. Returning `Ok` here with an address of
                    // zero is what made this invisible.
                    if !self.settle_region(r, m)? {
                        return Err(Trouble::Unreachable(self.full_name(node)));
                    }
                    Ok((r, 0))
                } else {
                    Err(Trouble::Unreachable(self.full_name(node)))
                }
            }
            Through::Index { index, data } => {
                // The index register takes the byte offset of what is
                // wanted; the data register then reads it. The field's
                // own bit offset is the offset into the whole window,
                // so the index gets the byte and the read starts over
                // at the data register.
                let (ibit, ibits, iflags, ithrough) = match self.nodes[index].kind {
                    Kind::Field { bit, bits, flags, through } => (bit, bits, flags, through),
                    _ => return Err(Trouble::Unreachable(self.full_name(index))),
                };
                let (dbit, _, _, dthrough) = match self.nodes[data].kind {
                    Kind::Field { bit, bits, flags, through } => (bit, bits, flags, through),
                    _ => return Err(Trouble::Unreachable(self.full_name(data))),
                };
                let which = match self.nodes[node].kind {
                    Kind::Field { bit, .. } => (bit / 8) as u64,
                    _ => 0,
                };
                self.write_span(index, ithrough, ibit, ibits, iflags, which, m)?;
                let (r, extra) = self.settle_window(data, dthrough, m)?;
                Ok((r, extra + (dbit / 8) as u64))
            }
            Through::Bank { region, bank, value } => {
                let (bbit, bbits, bflags, bthrough) = match self.nodes[bank].kind {
                    Kind::Field { bit, bits, flags, through } => (bit, bits, flags, through),
                    _ => return Err(Trouble::Unreachable(self.full_name(bank))),
                };
                self.write_span(bank, bthrough, bbit, bbits, bflags, value, m)?;
                Ok((region, 0))
            }
        }
    }
}

impl Namespace {
    /// Reads bits out of a buffer. Unlike a region there is no access
    /// width to respect - bytes are bytes - so this is the simple case,
    /// and a field longer than sixty-four bits comes back as bytes.
    fn read_slice(&mut self, buffer: usize, bit: usize, bits: usize) -> Value {
        let empty = Vec::new();
        let b = self.buffers.get(buffer).unwrap_or(&empty);
        if bits > 64 {
            let mut out = Vec::new();
            let mut taken = 0;
            while taken < bits {
                out.push(take_bits(b, bit + taken, 8.min(bits - taken)) as u8);
                taken += 8;
            }
            return self.hold(out);
        }
        Value::Int(take_bits(b, bit, bits))
    }

    fn write_slice(&mut self, buffer: usize, bit: usize, bits: usize, v: u64, bytes: &[u8]) {
        let Some(b) = self.buffers.get_mut(buffer) else {
            return;
        };
        // A write past the end grows nothing: the buffer's size was
        // declared and firmware that writes past it has a bug, which is
        // better left visible than papered over.
        if bits > 64 {
            let mut done = 0;
            while done < bits {
                let byte = bytes.get(done / 8).copied().unwrap_or(0) as u64;
                put_bits(b, bit + done, 8.min(bits - done), byte);
                done += 8;
            }
            return;
        }
        put_bits(b, bit, bits, v);
    }
}

/// Pulls a run of bits out of a byte slice, lowest bit first.
fn take_bits(b: &[u8], bit: usize, bits: usize) -> u64 {
    let mut out = 0u64;
    for k in 0..bits.min(64) {
        let which = bit + k;
        let byte = b.get(which / 8).copied().unwrap_or(0);
        if byte >> (which % 8) & 1 == 1 {
            out |= 1 << k;
        }
    }
    out
}

fn put_bits(b: &mut [u8], bit: usize, bits: usize, v: u64) {
    for k in 0..bits.min(64) {
        let which = bit + k;
        let Some(byte) = b.get_mut(which / 8) else {
            return;
        };
        let mask = 1u8 << (which % 8);
        if v >> k & 1 == 1 {
            *byte |= mask;
        } else {
            *byte &= !mask;
        }
    }
}

fn width_mask(width: u8) -> u64 {
    match width {
        1 => 0xFF,
        2 => 0xFFFF,
        4 => 0xFFFF_FFFF,
        _ => u64::MAX,
    }
}

/// The real machine.
///
/// Reads and writes go where the firmware says. There is no safety net
/// here and there cannot be one: the whole value of an interpreter is
/// that it does what the table says, and the table was written by
/// people who assumed an operating system that follows instructions.
#[cfg(target_os = "none")]
pub struct Real {
    phys_offset: x86_64::VirtAddr,
}

#[cfg(target_os = "none")]
impl Real {
    pub fn new(phys_offset: x86_64::VirtAddr) -> Real {
        Real { phys_offset }
    }

    fn pointer(&self, at: u64) -> *mut u8 {
        (self.phys_offset + at).as_mut_ptr::<u8>()
    }
}

#[cfg(target_os = "none")]
impl Machine for Real {
    fn read_memory(&mut self, at: u64, width: u8) -> u64 {
        let p = self.pointer(at);
        // Volatile, because these are registers and the compiler has no
        // way to know that reading one twice is not the same as reading
        // it once.
        unsafe {
            match width {
                1 => p.read_volatile() as u64,
                2 => (p as *const u16).read_volatile() as u64,
                4 => (p as *const u32).read_volatile() as u64,
                _ => (p as *const u64).read_volatile(),
            }
        }
    }

    fn write_memory(&mut self, at: u64, width: u8, value: u64) {
        let p = self.pointer(at);
        unsafe {
            match width {
                1 => p.write_volatile(value as u8),
                2 => (p as *mut u16).write_volatile(value as u16),
                4 => (p as *mut u32).write_volatile(value as u32),
                _ => (p as *mut u64).write_volatile(value),
            }
        }
    }

    fn read_port(&mut self, port: u16, width: u8) -> u64 {
        use x86_64::instructions::port::Port;
        unsafe {
            match width {
                1 => Port::<u8>::new(port).read() as u64,
                2 => Port::<u16>::new(port).read() as u64,
                _ => Port::<u32>::new(port).read() as u64,
            }
        }
    }

    fn write_port(&mut self, port: u16, width: u8, value: u64) {
        use x86_64::instructions::port::Port;
        unsafe {
            match width {
                1 => Port::<u8>::new(port).write(value as u8),
                2 => Port::<u16>::new(port).write(value as u16),
                _ => Port::<u32>::new(port).write(value as u32),
            }
        }
    }

    fn read_config(&mut self, at: u64, width: u8) -> u64 {
        // A PCI configuration region is addressed by the firmware as a
        // flat offset within one function, which the table's own
        // device tells us. Not wired to the bus scanner yet, and
        // returning zero quietly would be a lie, so this says so once.
        crate::serial_println!("  aml: a config-space read at {:#x} width {} was not served",
            at, width);
        0
    }

    /// `Sleep` may give up the core; `Stall` may not, by definition -
    /// firmware uses it for waits of a few microseconds where handing
    /// the core away would cost more than the wait.
    fn sleep(&mut self, ms: u64) {
        crate::time::spin_ms(ms);
    }

    fn stall(&mut self, us: u64) {
        let until = crate::time::cycles() + crate::time::hz() / 1_000_000 * us.max(1);
        while crate::time::cycles() < until {
            core::hint::spin_loop();
        }
    }

    fn notify(&mut self, what: &str, event: u64) {
        crate::serial_println!("  aml: firmware notified {} of event {:#x}", what, event);
    }

    fn say(&mut self, text: &str) {
        crate::serial_println!("{}", text);
    }
}

impl Namespace {
    /// Puts the objects the firmware expects us to have provided into
    /// the namespace, before any table is loaded.
    ///
    /// ## What `_OSI` answers, and why it matters
    ///
    /// Firmware asks `_OSI("Windows 2015")` and runs different code
    /// depending on the answer. This is not a capability check in any
    /// real sense - it is a request for a vendor's name for a release,
    /// and the only paths a vendor tested are the ones Windows takes.
    /// Answering "no" to everything gets code that nobody has run in a
    /// decade. Answering "yes" to a version gets the path that machine
    /// shipped working.
    ///
    /// So this claims the Windows releases, which is what Linux does
    /// and for the same reason. It is a compatibility statement rather
    /// than a true one, and it is written here in one list so that
    /// changing it is a decision rather than a search.
    ///
    /// It also answers truthfully for the three feature strings that
    /// describe things this kernel does have.
    pub fn provide(&mut self) {
        for (name, what) in [
            (*b"_OSI", Builtin::Supports),
            (*b"_OS_", Builtin::Name),
            (*b"_REV", Builtin::Revision),
        ] {
            let node = self.ensure(ROOT, name);
            self.nodes[node].kind = Kind::Builtin(what);
        }
        // A global lock the firmware acquires around shared hardware.
        // One interpreter runs at a time, so it exists to be acquired
        // and does nothing.
        let gl = self.ensure(ROOT, *b"_GL_");
        self.nodes[gl].kind = Kind::Mutex;
    }

    /// Whether we claim to be something.
    fn claims(&self, what: &str) -> bool {
        // Every Windows release this firmware might ask about. The
        // laptop is a 2021 model, so the string it cares about is one
        // of the later ones; the earlier ones are claimed because a
        // machine that supports a later release supports the earlier.
        const WINDOWS: &[&str] = &[
            "Windows 2000",
            "Windows 2001",
            "Windows 2001 SP1",
            "Windows 2001 SP2",
            "Windows 2001 SP3",
            "Windows 2001.1",
            "Windows 2001.1 SP1",
            "Windows 2006",
            "Windows 2006 SP1",
            "Windows 2006 SP2",
            "Windows 2006.1",
            "Windows 2009",
            "Windows 2012",
            "Windows 2013",
            "Windows 2015",
            "Windows 2016",
            "Windows 2017",
            "Windows 2017.2",
            "Windows 2018",
            "Windows 2018.2",
            "Windows 2019",
            "Windows 2020",
            "Windows 2021",
            "Windows 2022",
        ];
        // These are not names, they are facts, and these three are
        // true. Anything not on either list gets an honest no.
        const TRUE_OF_US: &[&str] = &[
            "Processor Device",
            "Module Device",
            "3.0 Thermal Model",
        ];
        WINDOWS.contains(&what) || TRUE_OF_US.contains(&what)
    }
}
