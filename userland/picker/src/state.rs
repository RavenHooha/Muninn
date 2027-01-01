//! What the picker is showing, and what the keys and the pointer do to it.
//!
//! Typing always goes to the name. The arrows always move through the
//! list, and put a file's name in the box as they pass it. Enter takes
//! what the box says if it was typed, and what is lit in the list if it
//! was not: a folder is gone into, a file is the answer. Backspace on an
//! empty box goes up a folder. So a person can type a whole path and
//! press Enter, or never type at all.
//!
//! Before anything is the answer it is held to what the asker said it
//! must be - there already, or in a folder that is - and to what is true
//! of this machine whatever the asker said: a name under which nothing
//! can be written, because the folder is on the laptop's Windows volume,
//! is refused here, while the person can still pick another, and not
//! later when the program tries to write.

use crate::files::{self, By, Entry, Place, Wrong};
use crate::look::{self, Lay};
use crate::text::{begins, lower, number, w};
use crate::wire::{self, Request, Want};
use crate::{GetKeyState, Handle, InvalidateRect, Rect, ReleaseCapture, SetCapture, CHOSEN, NOTHING};
use alloc::vec::Vec;

const VK_BACK: u32 = 0x08;
const VK_TAB: u32 = 0x09;
const VK_RETURN: u32 = 0x0D;
const VK_SHIFT: i32 = 0x10;
const VK_CONTROL: i32 = 0x11;
const VK_ESCAPE: u32 = 0x1B;
const VK_PRIOR: u32 = 0x21;
const VK_NEXT: u32 = 0x22;
const VK_END: u32 = 0x23;
const VK_HOME: u32 = 0x24;
const VK_LEFT: u32 = 0x25;
const VK_UP: u32 = 0x26;
const VK_RIGHT: u32 = 0x27;
const VK_DOWN: u32 = 0x28;
const VK_DELETE: u32 = 0x2E;
const VK_F4: u32 = 0x73;
const VK_F5: u32 = 0x74;

const SEPARATOR: u16 = b'\\' as u16;
const QUOTE: u16 = b'"' as u16;

/// What came of a key or a press.
pub enum Did {
    Nothing,
    Something,
    /// The picker is over, with this for whoever waits on it.
    Ended(u32),
}

/// Something the person is asked before a choice stands.
pub struct Question {
    pub words: Vec<u16>,
    /// The words on the button that says yes.
    pub yes: Vec<u16>,
    pub no: Vec<u16>,
    /// What is chosen if the answer is yes.
    chosen: Vec<Vec<u16>>,
}

pub struct State {
    pub window: Handle,
    pub request: Request,
    pub want: Want,
    /// The folder shown, as the kernel spells it.
    pub folder: Vec<u16>,
    pub entries: Vec<Entry>,
    /// The one lit in the list.
    pub at: Option<usize>,
    /// Those marked, where several may be chosen.
    pub marks: Vec<bool>,
    /// Where a run of marks begins.
    anchor: usize,
    /// The first row shown.
    pub top: usize,
    pub name: Vec<u16>,
    pub caret: usize,
    /// The name is as it was given, and the first letter typed replaces
    /// all of it.
    pub fresh: bool,
    /// The name was typed at since the list last moved, so it and not
    /// the list is what Enter means.
    typed: bool,
    /// Which kind of file is shown, and the pattern typed in place of it.
    pub kind_at: usize,
    pattern: Option<Vec<u16>>,
    pub kinds_open: bool,
    pub kinds_lit: usize,
    pub message: Vec<u16>,
    pub question: Option<Question>,
    /// The choice has been told and the asker has not yet said yes or no.
    pub waiting: bool,
    /// Nothing can be written in the folder shown.
    pub read_only: bool,
    pub by: By,
    pub backwards: bool,
    hidden: bool,
    pub places: Vec<Place>,
    /// The scroll bar is held: where in the thumb, from its top.
    held: Option<i32>,
    /// The parts of the path as they were last drawn, for the pointer.
    pub crumbs: Vec<(Rect, Vec<u16>)>,
}

fn held(key: i32) -> bool {
    unsafe { GetKeyState(key) < 0 }
}

impl State {
    pub fn new(window: Handle, request: Request) -> State {
        let want = request.want.unwrap_or(Want::Open);
        let kind_at = if request.type_at < request.types.len() { request.type_at } else { 0 };
        let name = request.name.clone();
        let hidden = request.hidden;
        State {
            window,
            want,
            folder: Vec::new(),
            entries: Vec::new(),
            at: None,
            marks: Vec::new(),
            anchor: 0,
            top: 0,
            caret: name.len(),
            fresh: !name.is_empty(),
            name,
            typed: false,
            kind_at,
            pattern: None,
            kinds_open: false,
            kinds_lit: 0,
            message: Vec::new(),
            question: None,
            waiting: false,
            read_only: false,
            by: By::Name,
            backwards: false,
            hidden,
            places: files::places(),
            held: None,
            crumbs: Vec::new(),
            request,
        }
    }

    pub fn title(&self) -> Vec<u16> {
        if !self.request.title.is_empty() {
            return self.request.title.clone();
        }
        w(match self.want {
            Want::Open => "Open a file",
            Want::OpenMany => "Open files",
            Want::Save => "Save as",
            Want::Folder => "Choose a folder",
        })
    }

    /// The words on the button that says yes.
    pub fn accept_words(&self) -> Vec<u16> {
        if let Some(q) = &self.question {
            return q.yes.clone();
        }
        if !self.request.accept.is_empty() {
            return self.request.accept.clone();
        }
        w(match self.want {
            Want::Open | Want::OpenMany => "Open",
            Want::Save => "Save",
            Want::Folder => "Choose",
        })
    }

    /// What is said under the list when there is nothing else to say.
    pub fn hint(&self) -> Vec<u16> {
        if self.waiting {
            return Vec::new();
        }
        match (self.want, self.lit_folder()) {
            (Want::Folder, Some(name)) => {
                let mut m = w("Enter goes into ");
                m.extend_from_slice(name);
                m.extend(w(". Ctrl+Enter chooses it."));
                m
            }
            (Want::Folder, None) => w("Ctrl+Enter chooses the folder shown."),
            _ => Vec::new(),
        }
    }

    /// The folder lit in the list by the arrows or a press, if one is.
    fn lit_folder(&self) -> Option<&[u16]> {
        if self.typed {
            return None;
        }
        self.at.and_then(|i| self.entries.get(i)).filter(|e| e.folder).map(|e| &e.name[..])
    }

    pub fn cancel_words(&self) -> Vec<u16> {
        match &self.question {
            Some(q) => q.no.clone(),
            None => w("Cancel"),
        }
    }

    /// The first showing: the folder asked for if it is there, and the
    /// person's own if it is not.
    pub fn begin(&mut self) {
        let asked = self.request.folder.clone();
        let there = !asked.is_empty()
            && files::typed(&[SEPARATOR], &asked).ok().filter(|p| files::kind(p) == Some(true)).is_some();
        let folder = if there { files::typed(&[SEPARATOR], &asked).unwrap_or_default() } else { files::home() };
        self.show_folder(folder);
        if !self.request.types.is_empty() {
            wire::say("type", &number(self.kind_at as u64 + 1));
        }
        self.redraw();
    }

    pub fn redraw(&self) {
        unsafe { InvalidateRect(self.window, core::ptr::null(), 0) };
    }

    fn lay(&self) -> Lay {
        look::lay(self.window, !self.request.types.is_empty())
    }

    /// The patterns files are held to: the one typed, else the kind's.
    fn patterns(&self) -> Vec<Vec<u16>> {
        if self.want == Want::Folder {
            // Nothing fits this: folders are all that a folder is
            // chosen among.
            return alloc::vec![alloc::vec![0]];
        }
        match &self.pattern {
            Some(p) => alloc::vec![p.clone()],
            None => self.request.types.get(self.kind_at).map(|k| k.1.clone()).unwrap_or_default(),
        }
    }

    /// Reads the folder again, keeping what was lit if it is still there.
    fn list(&mut self) {
        let was = self.at.and_then(|i| self.entries.get(i)).map(|e| e.name.clone());
        self.entries =
            files::list(&self.folder, &self.patterns(), self.hidden, self.by, self.backwards).unwrap_or_default();
        self.marks = alloc::vec![false; self.entries.len()];
        self.at = was.and_then(|name| self.entries.iter().position(|e| e.name == name));
        self.top = 0;
        self.in_view();
    }

    /// Goes to a folder that is there.
    fn show_folder(&mut self, folder: Vec<u16>) {
        self.folder = folder;
        self.at = None;
        self.list();
        self.typed = false;
        self.kinds_open = false;
        // A name that could not be written under here, asked of a name
        // nothing has: the answer is the folder's.
        self.read_only = !files::writable(&files::join(&self.folder, &w("a name nothing has")));
        self.message = if self.want == Want::Save && self.read_only {
            w("Nothing can be saved in this folder: it is on the Windows volume, which Muninn only reads.")
        } else {
            Vec::new()
        };
        wire::say("folder", &self.folder);
        wire::say("marked", &[]);
    }

    /// Goes to a folder by the list, a place or the path, which leaves
    /// a name that is being saved under where it is.
    fn go(&mut self, folder: Vec<u16>) {
        if self.want != Want::Save {
            self.set_name(Vec::new());
        }
        self.show_folder(folder);
    }

    fn up(&mut self) {
        if self.folder.len() > 1 {
            let from = files::last(&self.folder).to_vec();
            self.go(files::parent(&self.folder));
            // The folder come out of is the one lit, so that Enter goes
            // back in.
            self.at = self.entries.iter().position(|e| e.name == from);
            self.in_view();
            self.tell_marked();
        }
    }

    fn set_name(&mut self, name: Vec<u16>) {
        self.caret = name.len();
        self.name = name;
        self.fresh = false;
    }

    fn rows(&self) -> usize {
        self.lay().rows.max(1)
    }

    /// Scrolls so that what is lit can be seen.
    fn in_view(&mut self) {
        let rows = self.rows();
        if let Some(at) = self.at {
            if at < self.top {
                self.top = at;
            } else if at >= self.top + rows {
                self.top = at + 1 - rows;
            }
        }
        self.top = self.top.min(self.entries.len().saturating_sub(rows));
    }

    fn tell_marked(&self) {
        match self.at.and_then(|i| self.entries.get(i)) {
            Some(e) => wire::say("marked", &files::join(&self.folder, &e.name)),
            None => wire::say("marked", &[]),
        }
    }

    fn marked(&self) -> Vec<usize> {
        (0..self.entries.len()).filter(|&i| self.marks[i] && !self.entries[i].folder).collect()
    }

    /// The names of the files marked, each in quotes, as the box shows
    /// several.
    fn names_marked(&self) -> Vec<u16> {
        let mut all = Vec::new();
        for i in self.marked() {
            if !all.is_empty() {
                all.push(b' ' as u16);
            }
            all.push(QUOTE);
            all.extend_from_slice(&self.entries[i].name);
            all.push(QUOTE);
        }
        all
    }

    /// Lights one entry: by the arrows or a press, which is not typing.
    /// `extend` marks from where the run began to here, `toggle` turns
    /// this one's mark over, and neither leaves it the only one marked.
    fn light(&mut self, at: usize, extend: bool, toggle: bool) {
        if at >= self.entries.len() {
            return;
        }
        let many = self.want == Want::OpenMany;
        if many && extend {
            let (from, to) = (self.anchor.min(at), self.anchor.max(at));
            for (i, m) in self.marks.iter_mut().enumerate() {
                *m = i >= from && i <= to;
            }
        } else if many && toggle {
            self.marks[at] = !self.marks[at];
            self.anchor = at;
        } else {
            self.marks.fill(false);
            self.marks[at] = true;
            self.anchor = at;
        }
        self.at = Some(at);
        self.typed = false;
        self.question = None;
        if many && self.marked().len() > 1 {
            let names = self.names_marked();
            self.set_name(names);
        } else if !self.entries[at].folder {
            let name = self.entries[at].name.clone();
            self.set_name(name);
        }
        self.in_view();
        self.tell_marked();
    }

    /// The name was typed at: the list lights the first thing that
    /// begins with it.
    fn name_typed(&mut self) {
        self.typed = true;
        self.fresh = false;
        self.question = None;
        if !self.read_only || self.want != Want::Save {
            self.message.clear();
        }
        self.marks.fill(false);
        let lit = if self.name.contains(&SEPARATOR) || self.name.contains(&(b'/' as u16)) {
            None
        } else {
            files::beginning(&self.entries, &self.name)
        };
        if lit != self.at {
            self.at = lit;
            self.in_view();
            self.tell_marked();
        }
    }

    /// A letter typed.
    pub fn letter(&mut self, c: u16) {
        if self.waiting || c < 0x20 || c == 0x7F {
            return;
        }
        if self.question.is_some() {
            match lower(c) {
                0x79 => {
                    if let Some(q) = self.question.take() {
                        self.choose(q.chosen);
                    }
                }
                0x6E => self.question = None,
                _ => return,
            }
            self.redraw();
            return;
        }
        if self.fresh {
            self.name.clear();
            self.caret = 0;
        }
        self.name.insert(self.caret, c);
        self.caret += 1;
        self.name_typed();
        self.redraw();
    }

    /// A key that is not a letter. `alt` for one pressed with Alt.
    pub fn key(&mut self, key: u32, alt: bool) -> Did {
        let (shift, control) = (held(VK_SHIFT), held(VK_CONTROL));
        if self.waiting {
            // The asker has the choice and has not answered. Escape
            // still gets a person out.
            if key == VK_ESCAPE {
                wire::say("none", &[]);
                return Did::Ended(NOTHING);
            }
            return Did::Nothing;
        }
        if alt {
            return match key {
                VK_UP => {
                    self.up();
                    self.redraw();
                    Did::Something
                }
                VK_DOWN if !self.request.types.is_empty() => {
                    self.open_kinds();
                    Did::Something
                }
                _ => Did::Nothing,
            };
        }
        if self.kinds_open {
            let n = self.request.types.len();
            match key {
                VK_UP => self.kinds_lit = self.kinds_lit.saturating_sub(1),
                VK_DOWN => self.kinds_lit = (self.kinds_lit + 1).min(n.saturating_sub(1)),
                VK_RETURN => self.set_kind(self.kinds_lit),
                VK_ESCAPE | VK_F4 => self.kinds_open = false,
                _ => return Did::Nothing,
            }
            self.redraw();
            return Did::Something;
        }
        let n = self.entries.len();
        let page = self.rows().saturating_sub(1).max(1);
        // The keys that move through the list, and where each goes.
        let to = match key {
            _ if n == 0 => None,
            VK_UP => Some(self.at.map_or(n - 1, |i| i.saturating_sub(1))),
            VK_DOWN => Some(self.at.map_or(0, |i| (i + 1).min(n - 1))),
            VK_PRIOR => Some(self.at.map_or(0, |i| i.saturating_sub(page))),
            VK_NEXT => Some(self.at.map_or(0, |i| (i + page).min(n - 1))),
            VK_HOME if control => Some(0),
            VK_END if control => Some(n - 1),
            _ => None,
        };
        if let Some(at) = to {
            self.light(at, shift, false);
            self.redraw();
            return Did::Something;
        }
        match key {
            VK_ESCAPE => {
                if self.question.take().is_none() {
                    wire::say("none", &[]);
                    return Did::Ended(NOTHING);
                }
            }
            VK_RETURN => self.accept(control),
            VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT => {}
            VK_HOME => {
                self.caret = 0;
                self.fresh = false;
            }
            VK_END => {
                self.caret = self.name.len();
                self.fresh = false;
            }
            VK_LEFT => {
                self.caret = self.before(self.caret);
                self.fresh = false;
            }
            VK_RIGHT => {
                self.caret = self.after(self.caret);
                self.fresh = false;
            }
            VK_BACK => {
                if self.fresh {
                    self.name.clear();
                    self.caret = 0;
                    self.name_typed();
                } else if self.caret > 0 {
                    let from = self.before(self.caret);
                    self.name.drain(from..self.caret);
                    self.caret = from;
                    self.name_typed();
                } else if self.name.is_empty() {
                    self.up();
                }
            }
            VK_DELETE => {
                if self.fresh {
                    self.name.clear();
                    self.caret = 0;
                } else {
                    let to = self.after(self.caret);
                    self.name.drain(self.caret..to);
                }
                self.name_typed();
            }
            VK_TAB => {
                // What is lit finishes what was typed.
                if let Some(e) = self.at.and_then(|i| self.entries.get(i))
                    && begins(&e.name, &self.name)
                {
                    let name = e.name.clone();
                    self.set_name(name);
                }
            }
            VK_F4 if !self.request.types.is_empty() => {
                self.open_kinds();
                return Did::Something;
            }
            VK_F5 => self.list(),
            // Ctrl+A: every file, where several may be chosen.
            0x41 if control && self.want == Want::OpenMany => {
                for (m, e) in self.marks.iter_mut().zip(&self.entries) {
                    *m = !e.folder;
                }
                let names = self.names_marked();
                self.set_name(names);
                self.typed = false;
            }
            // Ctrl+H: what is hidden, shown or not.
            0x48 if control => {
                self.hidden = !self.hidden;
                self.list();
            }
            _ => return Did::Nothing,
        }
        self.redraw();
        Did::Something
    }

    /// One place back in the name, not into the middle of a letter that
    /// takes two units.
    fn before(&self, at: usize) -> usize {
        let mut at = at.saturating_sub(1);
        if at > 0 && (0xDC00..0xE000).contains(&self.name[at]) {
            at -= 1;
        }
        at
    }

    fn after(&self, at: usize) -> usize {
        let mut at = (at + 1).min(self.name.len());
        if at < self.name.len() && (0xDC00..0xE000).contains(&self.name[at]) {
            at += 1;
        }
        at
    }

    fn open_kinds(&mut self) {
        self.kinds_open = !self.kinds_open;
        self.kinds_lit = self.kind_at;
        self.redraw();
    }

    fn set_kind(&mut self, at: usize) {
        self.kinds_open = false;
        if at < self.request.types.len() && (at != self.kind_at || self.pattern.is_some()) {
            self.kind_at = at;
            self.pattern = None;
            self.list();
            wire::say("type", &number(at as u64 + 1));
        }
    }

    fn say_wrong(&mut self, why: Wrong) {
        self.message = match why {
            Wrong::Drive(letter) => {
                let mut m = w("There is no drive ");
                m.push(letter);
                m.extend(w(": here."));
                m
            }
            Wrong::Letter => w("A name cannot have any of  < > : \" | ? *  in it."),
        };
    }

    fn say_about(&mut self, before: &str, path: &[u16], after: &str) {
        let mut m = w(before);
        m.extend_from_slice(path);
        m.extend(w(after));
        self.message = m;
    }

    /// Enter, or the button: what the box and the list come to.
    /// `button` is the button itself or Ctrl+Enter, which for a folder
    /// chooses the one shown where Enter alone goes into the one lit.
    fn accept(&mut self, button: bool) {
        if self.question.is_some() {
            // Asked, and to be answered Y or N: Enter is not an answer
            // to "replace it?".
            return;
        }
        let lit = if self.typed { None } else { self.at };
        let text: Vec<u16> = {
            let t = &self.name[..];
            let from = t.iter().position(|&c| c != b' ' as u16).unwrap_or(t.len());
            let to = t.iter().rposition(|&c| c != b' ' as u16).map_or(from, |i| i + 1);
            t[from..to].to_vec()
        };
        // A folder lit in the list is gone into - or, where a folder is
        // what is wanted and the button was pressed, is the answer.
        if let Some(i) = lit
            && self.entries[i].folder
        {
            let into = files::join(&self.folder, &self.entries[i].name);
            if button && self.want == Want::Folder {
                self.choose(alloc::vec![into]);
            } else {
                self.go(into);
            }
            return;
        }
        if self.want == Want::Folder {
            self.accept_folder(&text, button);
            return;
        }
        // Several marked, and the box still says what the marks say.
        if self.want == Want::OpenMany && !self.typed && self.marked().len() > 1 {
            let chosen = self.marked().into_iter().map(|i| files::join(&self.folder, &self.entries[i].name)).collect();
            self.settle(chosen);
            return;
        }
        if text.is_empty() {
            self.message = w("Type a name, or pick a file.");
            return;
        }
        // Several names typed, each in quotes.
        let names: Vec<Vec<u16>> = if self.want == Want::OpenMany && text.contains(&QUOTE) {
            text.split(|&c| c == QUOTE).map(|p| p.to_vec()).filter(|p| p.iter().any(|&c| c != b' ' as u16)).collect()
        } else {
            alloc::vec![text.iter().copied().filter(|&c| c != QUOTE).collect()]
        };
        if let [one] = &names[..] {
            // A pattern typed is the kind of file to show.
            let star = |c: &u16| *c == b'*' as u16 || *c == b'?' as u16;
            if files::last(one).iter().any(star) && !one.contains(&SEPARATOR) && !one.contains(&(b'/' as u16)) {
                self.pattern = Some(one.clone());
                self.set_name(Vec::new());
                self.typed = false;
                self.list();
                return;
            }
        }
        let mut chosen = Vec::new();
        for name in &names {
            let path = match files::typed(&self.folder, name) {
                Ok(path) => path,
                Err(why) => return self.say_wrong(why),
            };
            match files::kind(&path) {
                // A folder typed is gone to, and the name has been used.
                Some(true) if names.len() == 1 => {
                    self.set_name(Vec::new());
                    self.show_folder(path);
                    return;
                }
                Some(true) => return self.say_about("", &path, " is a folder."),
                _ => chosen.push(path),
            }
        }
        self.settle(chosen);
    }

    fn accept_folder(&mut self, text: &[u16], button: bool) {
        let folder = if text.is_empty() {
            self.folder.clone()
        } else {
            match files::typed(&self.folder, text) {
                Ok(path) => path,
                Err(why) => return self.say_wrong(why),
            }
        };
        if files::kind(&folder) != Some(true) {
            return self.say_about("There is no folder ", &folder, ".");
        }
        if button {
            self.choose(alloc::vec![folder]);
        } else if !text.is_empty() {
            self.set_name(Vec::new());
            self.show_folder(folder);
        } else {
            self.message = w("Ctrl+Enter, or the button, chooses the folder shown.");
        }
    }

    /// The ending a name with none is saved with: the one the kind of
    /// file chosen stands for, if it stands for one, else the one the
    /// asker gave. Only where the asker gave one at all: a program that
    /// gave none wants the name as typed.
    fn ending(&self) -> Vec<u16> {
        if self.request.extension.is_empty() {
            return Vec::new();
        }
        let plain = |e: &[u16]| !e.is_empty() && !e.iter().any(|&c| c == b'*' as u16 || c == b'?' as u16 || c == b'.' as u16);
        if self.pattern.is_none()
            && let Some(first) = self.request.types.get(self.kind_at).and_then(|k| k.1.first())
            && let [0x2A, 0x2E, ending @ ..] = &first[..]
            && plain(ending)
        {
            return ending.to_vec();
        }
        self.request.extension.clone()
    }

    /// Holds what would be chosen to what it must be, and asks what has
    /// to be asked first.
    fn settle(&mut self, mut chosen: Vec<Vec<u16>>) {
        let save = self.want == Want::Save;
        if save {
            let ending = self.ending();
            for path in chosen.iter_mut() {
                if !ending.is_empty() && !files::last(path).contains(&(b'.' as u16)) {
                    path.push(b'.' as u16);
                    path.extend_from_slice(&ending);
                }
            }
        }
        for path in &chosen {
            let there = files::kind(path);
            if there == Some(true) {
                return self.say_about("", path, " is a folder.");
            }
            let in_folder = files::kind(&files::parent(path)) == Some(true);
            if there.is_none() && !in_folder && (self.request.must_folder || self.request.must_file || save) {
                return self.say_about("There is no folder ", &files::parent(path), ".");
            }
            if there.is_none() && self.request.must_file {
                return self.say_about("There is no file ", path, ".");
            }
            if save && !files::writable(path) {
                return self.say_about(
                    "",
                    path,
                    " cannot be saved: it would be on the Windows volume, which Muninn only reads.",
                );
            }
        }
        if let [path] = &chosen[..] {
            let there = files::kind(path).is_some();
            let asked = if save && there && self.request.ask_replace {
                Some(("", " is already there. Replace it?", "Replace", "Keep it"))
            } else if !save && !there && self.request.ask_create {
                Some(("", " is not there. Make it?", "Make it", "No"))
            } else {
                None
            };
            if let Some((before, after, yes, no)) = asked {
                let mut words = w(before);
                words.extend_from_slice(files::last(path));
                words.extend(w(after));
                words.extend(w("   Y or N"));
                self.message.clear();
                self.question = Some(Question { words, yes: w(yes), no: w(no), chosen });
                return;
            }
        }
        self.choose(chosen);
    }

    /// Tells the asker what was chosen, and waits to hear that it will do.
    fn choose(&mut self, chosen: Vec<Vec<u16>>) {
        for path in &chosen {
            wire::say("chose", path);
        }
        wire::say("settle", &[]);
        self.waiting = true;
        self.message.clear();
    }

    /// A line from the asker while the window is up. Some with what the
    /// picker ended with, if that ends it.
    pub fn told(&mut self, word: &[u8], rest: &[u8]) -> Option<u32> {
        match word {
            b"yes" if self.waiting => return Some(CHOSEN),
            b"no" if self.waiting => {
                self.waiting = false;
                self.message = if rest.is_empty() { w("That cannot be chosen.") } else { crate::text::wide(rest) };
                self.redraw();
            }
            b"close" => {
                wire::say("none", &[]);
                return Some(NOTHING);
            }
            // The window this is for was brought to the front, where it
            // can do nothing while this is up: this comes forward.
            b"front" => unsafe {
                crate::SetForegroundWindow(self.window);
            },
            _ => {}
        }
        None
    }

    /// A press of the pointer's first button; `twice` for the second of
    /// two.
    pub fn press(&mut self, x: i32, y: i32, twice: bool) -> Did {
        if self.waiting {
            return Did::Nothing;
        }
        let lay = self.lay();
        if self.kinds_open {
            let rows = look::kinds_box(&lay, self.request.types.len());
            if rows.has(x, y) {
                self.set_kind(((y - rows.top - 1) / look::ROW).max(0) as usize);
            } else {
                self.kinds_open = false;
            }
            self.redraw();
            return Did::Something;
        }
        if lay.cancel.has(x, y) {
            if self.question.take().is_none() {
                wire::say("none", &[]);
                return Did::Ended(NOTHING);
            }
        } else if lay.accept.has(x, y) {
            match self.question.take() {
                Some(q) => self.choose(q.chosen),
                None => self.accept(true),
            }
        } else if self.question.is_some() {
            // Asked a question: the rest waits for the answer.
            return Did::Nothing;
        } else if lay.up.has(x, y) {
            self.up();
        } else if let Some((_, path)) = self.crumbs.iter().find(|(r, _)| r.has(x, y)) {
            let path = path.clone();
            self.go(path);
        } else if lay.places.has(x, y) {
            let at = ((y - lay.places.top - look::PAD) / look::ROW).max(0) as usize;
            if let Some(place) = self.places.get(at) {
                let path = place.path.clone();
                // A person's own folders are there once they go to them.
                if files::kind(&path) == Some(true) || files::make(&path) {
                    self.go(path);
                } else {
                    self.say_about("", &path, " is not there, and could not be made.");
                }
            }
        } else if lay.columns.has(x, y) {
            let by = look::column_at(&lay, x);
            if by == self.by {
                self.backwards = !self.backwards;
            } else {
                self.by = by;
                self.backwards = false;
            }
            self.list();
        } else if lay.bar.has(x, y) {
            let (thumb_top, thumb_h) = look::thumb(&lay, self.top, self.entries.len());
            if y >= thumb_top && y < thumb_top + thumb_h {
                self.held = Some(y - thumb_top);
                unsafe { SetCapture(self.window) };
            } else {
                // A press off the thumb is a page that way.
                let page = lay.rows.max(1);
                self.top = if y < thumb_top { self.top.saturating_sub(page) } else { self.top + page };
                self.top = self.top.min(self.entries.len().saturating_sub(lay.rows));
            }
        } else if lay.list.has(x, y) {
            let at = self.top + ((y - lay.list.top) / look::ROW) as usize;
            if at < self.entries.len() {
                if twice && self.at == Some(at) {
                    self.typed = false;
                    self.accept(false);
                } else {
                    self.light(at, held(VK_SHIFT), held(VK_CONTROL));
                }
            }
        } else if lay.kind.has(x, y) {
            self.open_kinds();
        } else if lay.name.has(x, y) {
            self.caret = look::caret_at(self, &lay, x);
            self.fresh = false;
        } else {
            return Did::Nothing;
        }
        self.redraw();
        Did::Something
    }

    /// The pointer moved: the scroll bar follows if it is held.
    pub fn drag(&mut self, y: i32) {
        let Some(grip) = self.held else { return };
        let lay = self.lay();
        let (_, thumb_h) = look::thumb(&lay, self.top, self.entries.len());
        let room = (lay.bar.height() - thumb_h).max(1);
        let over = self.entries.len().saturating_sub(lay.rows);
        let at = (y - grip - lay.bar.top).clamp(0, room);
        let top = (at as usize * over + room as usize / 2) / room as usize;
        if top != self.top {
            self.top = top;
            self.redraw();
        }
    }

    pub fn let_go(&mut self) {
        if self.held.take().is_some() {
            unsafe { ReleaseCapture() };
        }
    }

    /// The wheel, in the notches Windows counts: 120 to one.
    pub fn wheel(&mut self, turned: i32) {
        let rows = self.rows();
        let over = self.entries.len().saturating_sub(rows);
        let by = (turned.unsigned_abs() as usize * 3).div_ceil(120);
        let top = if turned > 0 { self.top.saturating_sub(by) } else { (self.top + by).min(over) };
        if top != self.top {
            self.top = top;
            self.redraw();
        }
    }

    /// Whether the button that says yes can be pressed.
    pub fn can_accept(&self) -> bool {
        !self.waiting && (self.question.is_some() || !(self.want == Want::Save && self.read_only))
    }

    /// The kind of file shown, as its box says it.
    pub fn kind_words(&self) -> Vec<u16> {
        match &self.pattern {
            Some(p) => p.clone(),
            None => self.request.types.get(self.kind_at).map(|k| k.0.clone()).unwrap_or_default(),
        }
    }
}
