//! The order windows are stacked in, where some of them own others.
//!
//! A window a program makes for another of its windows - a dialog, a
//! bubble, the list that drops from a box - is owned by it, and Windows
//! keeps it above its owner whatever else happens to either: bringing
//! the owner to the front brings everything it owns to the front over
//! it, and bringing an owned window to the front brings its owner up
//! under it. Asked of Windows 11 with windows no one sees, the orders
//! it answered are the tests of this file in `tools/drawcheck`.
//!
//! The desktop kept its panes in the order they were shown or raised.
//! Chrome shows a bubble before the browser window that owns it: the
//! browser window landed on top of its own bubble, which was then under
//! it where nobody could see it or close it, until it came to the front
//! later and took the clicks meant for what it covered.
//!
//! Numbers only - no locks, no card - so the build machine can hold it
//! to what Windows does.

use alloc::vec::Vec;

/// How far an owner is looked for up the line: a window's owner's owner,
/// and so on. Nothing real is a sixteenth as deep, and a ring of owners
/// - which Windows refuses to make - ends here instead of never.
const DEEP: usize = 32;

/// The nearest of `id`'s owners that is in `order`. An owner that is not
/// on the screen still stands between a window and the owner above it.
fn holder<T: Copy + PartialEq>(order: &[T], id: T, owner: &impl Fn(T) -> Option<T>) -> Option<T> {
    let mut at = id;
    for _ in 0..DEEP {
        at = owner(at)?;
        if at == id {
            return None;
        }
        if order.contains(&at) {
            return Some(at);
        }
    }
    None
}

/// `id` and the owners above it that are in `order`, itself first.
fn line<T: Copy + PartialEq>(order: &[T], id: T, owner: &impl Fn(T) -> Option<T>) -> Vec<T> {
    let mut out = alloc::vec![id];
    while out.len() < DEEP {
        match holder(order, *out.last().unwrap(), owner) {
            Some(up) if !out.contains(&up) => out.push(up),
            _ => break,
        }
    }
    out
}

/// `node`, then everything in `among` it owns, each with what it owns in
/// turn: the lowest first, as `among` has them, but those in `last` -
/// the line to the window being raised - after the others at each step.
fn lay<T: Copy + PartialEq>(node: T, among: &[T], owner: &impl Fn(T) -> Option<T>, last: &[T], out: &mut Vec<T>) {
    if out.contains(&node) || out.len() > among.len() {
        return;
    }
    out.push(node);
    let owned: Vec<T> = among.iter().copied().filter(|w| holder(among, *w, owner) == Some(node)).collect();
    for w in owned.iter().filter(|w| !last.contains(w)) {
        lay(*w, among, owner, last, out);
    }
    for w in owned.iter().filter(|w| last.contains(w)) {
        lay(*w, among, owner, last, out);
    }
}

/// Brings `id` to the front, as making a window active does. `order` has
/// the lowest first. With it come the window that owns it, that one's
/// owner and so on, and everything any of them own: all of them above
/// every other window, each owner under what it owns, `id` above
/// whatever else its owner owns, and what `id` owns above `id`.
pub fn raise<T: Copy + PartialEq>(order: &mut Vec<T>, id: T, owner: impl Fn(T) -> Option<T>) {
    if !order.contains(&id) {
        return;
    }
    let up = line(order, id, &owner);
    let root = *up.last().unwrap();
    // The root itself by name: in a ring of owners no line ends at it.
    let family: Vec<T> = order.iter().copied()
        .filter(|w| *w == root || line(order, *w, &owner).last() == Some(&root)).collect();
    let mut laid = Vec::with_capacity(family.len());
    lay(root, &family, &owner, &up, &mut laid);
    // Whatever a ring of owners left out, where it was among them.
    for w in &family {
        if !laid.contains(w) {
            laid.push(*w);
        }
    }
    order.retain(|w| !family.contains(w));
    order.extend(laid);
}

/// Puts what `id` owns above it, and moves nothing else: for a window
/// that was put in the order without being brought to the front, which
/// does not bring its owner up with it either.
pub fn settle<T: Copy + PartialEq>(order: &mut Vec<T>, id: T, owner: impl Fn(T) -> Option<T>) {
    let Some(at) = order.iter().position(|w| *w == id) else { return };
    let below: Vec<T> = order[..at].iter().copied()
        .filter(|w| line(order, *w, &owner).contains(&id)).collect();
    if below.is_empty() {
        return;
    }
    order.retain(|w| !below.contains(w));
    let at = order.iter().position(|w| *w == id).unwrap_or(order.len() - 1);
    for (n, w) in below.into_iter().enumerate() {
        order.insert(at + 1 + n, w);
    }
}

/// Whether every window in `order` is above the owner it has there.
/// Asked by the build machine's tests, of every order the two above make.
#[allow(dead_code)]
pub fn owners_below<T: Copy + PartialEq>(order: &[T], owner: impl Fn(T) -> Option<T>) -> bool {
    order.iter().enumerate().all(|(i, w)| {
        holder(order, *w, &owner).is_none_or(|up| order[..i].contains(&up))
    })
}
