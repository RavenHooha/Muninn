//! The blocks of a version resource. Each is its length, its value's
//! length, whether that value is text, its name with a NUL, the value and
//! the blocks inside it, value and blocks each starting on a multiple of
//! four. A text value's length is in characters, any other's in bytes.

pub struct Value {
    /// Where it is, from the start of the tree.
    pub at: usize,
    /// How much of it the block says there is: characters of text, bytes
    /// of anything else. Some programs' tools wrote text's in bytes.
    pub count: usize,
    /// How much of that is inside the block.
    pub held: usize,
    pub text: bool,
}

struct Block<'a> {
    name: usize,
    /// How long the name is, without its NUL.
    letters: usize,
    count: usize,
    text: bool,
    tree: &'a [u8],
    end: usize,
}

fn word(tree: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(tree.get(at..at + 2)?.try_into().ok()?))
}

/// ASCII letters without their case, which is all a block's name has.
pub fn upper(c: u16) -> u16 {
    if (b'a' as u16..=b'z' as u16).contains(&c) { c - 32 } else { c }
}

fn aligned(at: usize) -> usize {
    (at + 3) & !3
}

impl<'a> Block<'a> {
    /// The block at a place, if it and its name are inside `end`.
    fn at(tree: &'a [u8], at: usize, end: usize) -> Option<Self> {
        let length = word(tree, at)? as usize;
        let (count, text) = (word(tree, at + 2)? as usize, word(tree, at + 4)? == 1);
        let name = at + 6;
        let end = Some(at + length).filter(|&e| length > 6 && e <= end && e <= tree.len())?;
        let mut letters = 0;
        while word(tree, name + 2 * letters).filter(|_| name + 2 * letters + 2 <= end)? != 0 {
            letters += 1;
        }
        Some(Block { name, letters, count, text, tree, end })
    }

    fn is_called(&self, want: &[u16]) -> bool {
        want.len() == self.letters
            && want.iter().enumerate().all(|(i, &c)| word(self.tree, self.name + 2 * i).map(upper) == Some(upper(c)))
    }

    fn value(&self) -> Value {
        let nul = self.name + 2 * self.letters;
        let at = aligned(nul + 2);
        let room = self.end.saturating_sub(at) / if self.text { 2 } else { 1 };
        if self.count == 0 || room == 0 {
            // No value: the NUL of the name, which is an empty string.
            return Value { at: nul, count: 0, held: 0, text: self.text };
        }
        Value { at, count: self.count, held: self.count.min(room), text: self.text }
    }

    /// The block inside this one with a name.
    fn inside(&self, want: &[u16]) -> Option<Block<'a>> {
        let value = self.value();
        let bytes = if self.text { 2 * value.held } else { value.held };
        let mut at = aligned(if value.held == 0 { value.at + 2 } else { value.at + bytes });
        while at < self.end {
            let block = Block::at(self.tree, at, self.end)?;
            if block.is_called(want) {
                return Some(block);
            }
            at = aligned(block.end);
        }
        None
    }
}

/// A value by its path, `\` between the names; no name at all is the
/// tree's own value, the numbers.
pub fn find(tree: &[u8], path: &[u16]) -> Option<Value> {
    let mut block = Block::at(tree, 0, tree.len())?;
    for name in path.split(|&c| c == b'\\' as u16).filter(|n| !n.is_empty()) {
        block = block.inside(name)?;
    }
    Some(block.value())
}
