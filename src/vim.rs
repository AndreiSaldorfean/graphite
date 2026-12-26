//! A Vim engine: keys in, cursor moves and buffer edits out, plus actions the
//! view carries out (scrolling, change navigation, `dp` / `do`, `:w`).
//!
//! Motions are values (`Motion`), so the same code moves the cursor and
//! gives operators (`d`, `c`, `y`, `>`, `<`) and visual mode their range.
//! Columns are char indices.
//!
//! With `plain` set it is an ordinary editor instead: always inserting,
//! Shift+arrows select, Ctrl-Z / Ctrl-Y undo and redo, Ctrl-C / Ctrl-X copy
//! and cut.

use crate::buffer::Buffer;

/// A key as the engine sees it. Printable keys arrive as `Char` (already
/// shifted: `$`, `G`, `{`), so the engine never deals with keyboard layouts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Ctrl(char),
    Esc,
    Enter,
    Backspace,
    Delete,
    Tab,
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
    /// Shift+arrow / Home / End (selecting, in plain mode)
    ShiftLeft,
    ShiftRight,
    ShiftUp,
    ShiftDown,
    ShiftHome,
    ShiftEnd,
    /// Ctrl+Left / Ctrl+Right
    WordLeft,
    WordRight,
}

pub trait Text {
    fn line_count(&self) -> usize;
    fn line(&self, i: usize) -> &str;
}

impl Text for Vec<String> {
    fn line_count(&self) -> usize {
        self.len()
    }
    fn line(&self, i: usize) -> &str {
        &self[i]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cursor {
    pub line: usize,
    pub col: usize,
    /// the column `j`/`k` aim for (`usize::MAX` after `$`)
    pub want: usize,
}

/// What the view has to do besides moving the cursor or editing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    NextChange(usize),
    PrevChange(usize),
    OtherPane,
    CursorTop,
    CursorCenter,
    CursorBottom,
    /// scroll the view by this many lines
    Scroll(isize),
    /// `do`: take the other side's version of the change under the cursor
    DiffObtain,
    /// `dp`: put this side's version into the other side
    DiffPut,
    /// `gb`: open the commit that last changed the cursor's line
    Blame,
    /// an Ex command (`:w`, ...), without the colon
    Ex(String),
    /// an edit was refused
    ReadOnly,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Normal,
    Insert,
    /// `v`
    Visual,
    /// `V`
    VisualLine,
    /// typing an Ex command after `:`
    Command(String),
}

/// The selected text: `from` up to `to` (exclusive; columns may be a line's
/// length, meaning its newline), or whole lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub from: Pos,
    pub to: Pos,
    pub linewise: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// the end position is not included (`w`, `b`, `0`)
    Exclusive,
    /// the end position is included (`e`, `$`, `f`)
    Inclusive,
    /// whole lines (`j`, `G`, `dd`)
    Linewise,
}

#[derive(Clone, Copy, Debug)]
struct Motion {
    to: Pos,
    kind: Kind,
    /// `$`: keep aiming at the end of lines
    eol: bool,
}

#[derive(Default, Clone)]
struct Register {
    text: Vec<String>,
    linewise: bool,
}

#[derive(Default)]
pub struct Vim {
    pub mode: Mode,
    count: Option<usize>,
    /// pending operator and the count typed before it (`2d3w` = 6 words)
    op: Option<(char, usize)>,
    /// first key of a two-key command (`g`, `z`, `]`, `[`, `f`, `r`, Ctrl-w, ...)
    prefix: Option<Key>,
    last_find: Option<(char, char)>,
    register: Register,
    /// the other end of a visual selection
    anchor: Pos,
    /// ordinary editing instead of Vim
    pub plain: bool,
    /// plain mode: the other end of the selection (Shift+arrows, mouse drag)
    sel: Option<Pos>,
    /// text just yanked or copied, for the system clipboard
    yanked: Option<String>,
}

pub type Pos = (usize, usize);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Class {
    Newline,
    Space,
    Punct,
    Word,
}

fn class_of(ch: char) -> Class {
    if ch.is_whitespace() {
        Class::Space
    } else if ch.is_alphanumeric() || ch == '_' {
        Class::Word
    } else {
        Class::Punct
    }
}

fn char_len(s: &str) -> usize {
    s.chars().count()
}

/// Byte offset of char index `c` (clamped to the end).
fn byte_at(s: &str, c: usize) -> usize {
    s.char_indices().nth(c).map_or(s.len(), |(i, _)| i)
}

struct Nav<'a> {
    t: &'a dyn Text,
}

impl Nav<'_> {
    fn len(&self, l: usize) -> usize {
        char_len(self.t.line(l))
    }
    fn last(&self) -> usize {
        self.t.line_count().saturating_sub(1)
    }
    fn class(&self, (l, c): Pos) -> Class {
        self.t.line(l).chars().nth(c).map_or(Class::Newline, class_of)
    }
    /// Positions include a virtual newline at `col == len`.
    fn next(&self, (l, c): Pos) -> Option<Pos> {
        if c < self.len(l) {
            Some((l, c + 1))
        } else if l + 1 < self.t.line_count() {
            Some((l + 1, 0))
        } else {
            None
        }
    }
    fn prev(&self, (l, c): Pos) -> Option<Pos> {
        if c > 0 {
            Some((l, c - 1))
        } else if l > 0 {
            Some((l - 1, self.len(l - 1)))
        } else {
            None
        }
    }
    fn blank_line(&self, (l, c): Pos) -> bool {
        c == 0 && self.len(l) == 0
    }
    fn is_gap(&self, p: Pos) -> bool {
        matches!(self.class(p), Class::Space | Class::Newline)
    }

    fn word_forward(&self, start: Pos) -> Pos {
        let mut p = start;
        let c0 = self.class(p);
        if matches!(c0, Class::Word | Class::Punct) {
            loop {
                match self.next(p) {
                    Some(q) => p = q,
                    None => return p,
                }
                if self.class(p) != c0 {
                    break;
                }
            }
        }
        while self.is_gap(p) {
            if p != start && self.blank_line(p) {
                break;
            }
            match self.next(p) {
                Some(q) => p = q,
                None => break,
            }
        }
        p
    }

    fn word_end(&self, start: Pos) -> Pos {
        let Some(mut p) = self.next(start) else { return start };
        while self.is_gap(p) {
            match self.next(p) {
                Some(q) => p = q,
                None => return p,
            }
        }
        let c0 = self.class(p);
        while let Some(q) = self.next(p) {
            if q.0 != p.0 || self.class(q) != c0 {
                break;
            }
            p = q;
        }
        p
    }

    fn word_back(&self, start: Pos) -> Pos {
        let Some(mut p) = self.prev(start) else { return start };
        while self.is_gap(p) && !self.blank_line(p) {
            match self.prev(p) {
                Some(q) => p = q,
                None => return p,
            }
        }
        if self.blank_line(p) {
            return p;
        }
        let c0 = self.class(p);
        while let Some(q) = self.prev(p) {
            if q.0 != p.0 || self.class(q) != c0 {
                break;
            }
            p = q;
        }
        p
    }

    /// Normal mode never rests on the virtual newline of a non-empty line.
    fn clamp(&self, (l, c): Pos) -> Pos {
        let l = l.min(self.last());
        (l, c.min(self.len(l).saturating_sub(1)))
    }

    fn first_non_blank(&self, l: usize) -> usize {
        self.t.line(l).chars().position(|ch| !ch.is_whitespace()).unwrap_or(0)
    }

    fn find(&self, (l, c): Pos, kind: char, target: char) -> Option<usize> {
        let chars: Vec<char> = self.t.line(l).chars().collect();
        match kind {
            'f' => (c + 1..chars.len()).find(|&i| chars[i] == target),
            't' => (c + 2..chars.len()).find(|&i| chars[i] == target).map(|i| i - 1),
            'F' => (0..c).rev().find(|&i| chars[i] == target),
            'T' => (0..c.saturating_sub(1)).rev().find(|&i| chars[i] == target).map(|i| i + 1),
            _ => None,
        }
    }
}

impl Vim {
    /// Feeds one key. `page` is the number of lines visible (for Ctrl-d etc.).
    pub fn feed(&mut self, key: Key, buf: &mut Buffer, cur: &mut Cursor, page: usize) -> Option<Action> {
        if buf.lines.is_empty() && !buf.readonly {
            buf.lines.push(String::new()); // an empty file still has one line to type on
        }
        if self.plain {
            return if buf.lines.is_empty() { None } else { self.plain_key(key, buf, cur, page) };
        }
        match self.mode.clone() {
            Mode::Insert => self.insert_key(key, buf, cur),
            Mode::Command(s) => self.command_key(key, s),
            _ if buf.lines.is_empty() => None,
            Mode::Normal | Mode::Visual | Mode::VisualLine => {
                let visual = self.mode != Mode::Normal;
                let action = if visual { self.visual_key(key, buf, cur, page) } else { self.normal_key(key, buf, cur, page) };
                if !self.is_insert() {
                    buf.commit();
                }
                action
            }
        }
    }

    pub fn is_insert(&self) -> bool {
        self.mode == Mode::Insert
    }

    pub fn is_visual(&self) -> bool {
        matches!(self.mode, Mode::Visual | Mode::VisualLine)
    }

    /// Switches between Vim and ordinary editing.
    pub fn set_plain(&mut self, on: bool) {
        if self.plain != on {
            self.plain = on;
            self.reset();
            self.sel = None;
            self.mode = if on { Mode::Insert } else { Mode::Normal };
        }
    }

    /// What the status bar shows for the mode.
    pub fn mode_name(&self) -> &'static str {
        match (&self.mode, self.plain) {
            (_, true) => "",
            (Mode::Normal, _) => "NORMAL",
            (Mode::Insert, _) => "INSERT",
            (Mode::Visual, _) => "VISUAL",
            (Mode::VisualLine, _) => "VISUAL LINE",
            (Mode::Command(_), _) => "COMMAND",
        }
    }

    /// Back to normal mode (plain mode: drops the selection), e.g. when
    /// focus moves to the other pane.
    pub fn leave(&mut self, buf: &mut Buffer, cur: &mut Cursor) {
        if self.plain {
            self.sel = None;
            buf.commit();
        } else if self.mode != Mode::Normal {
            self.feed(Key::Esc, buf, cur, 1);
            if self.is_visual() || self.is_insert() {
                self.mode = Mode::Normal;
            }
        }
    }

    /// Starts a selection at `anchor` (mouse drag); the cursor is the other end.
    pub fn start_selection(&mut self, anchor: Pos) {
        if self.plain {
            self.sel = Some(anchor);
        } else {
            self.reset();
            self.anchor = anchor;
            self.mode = Mode::Visual;
        }
    }

    /// Ends a selection that turned out empty (a click, not a drag).
    pub fn drop_empty_selection(&mut self, cur: &Cursor) {
        let at = (cur.line, cur.col);
        if self.plain && self.sel == Some(at) {
            self.sel = None;
        } else if self.mode == Mode::Visual && self.anchor == at {
            self.mode = Mode::Normal;
        }
    }

    pub fn selection(&self, buf: &Buffer, cur: &Cursor) -> Option<Selection> {
        let at = (cur.line, cur.col);
        let (a, b) = order(self.anchor, at);
        match self.mode {
            _ if self.plain => {
                let (a, b) = order(self.sel?, at);
                (a != b).then_some(Selection { from: a, to: b, linewise: false })
            }
            Mode::Visual => {
                let len = buf.lines.get(b.0).map_or(0, |l| char_len(l));
                Some(Selection { from: a, to: (b.0, (b.1 + 1).min(len.max(b.1 + 1))), linewise: false })
            }
            Mode::VisualLine => Some(Selection { from: (a.0, 0), to: (b.0, 0), linewise: true }),
            _ => None,
        }
    }

    /// Text yanked (Vim) or copied (plain) since the last call.
    pub fn take_yank(&mut self) -> Option<String> {
        self.yanked.take()
    }

    /// Pasted text (Ctrl-V / middle click): typed in insert and plain mode.
    pub fn paste(&mut self, text: &str, buf: &mut Buffer, cur: &mut Cursor) -> Option<Action> {
        let text = text.replace("\r\n", "\n");
        if let Mode::Command(mut s) = self.mode.clone() {
            s.push_str(text.lines().next().unwrap_or(""));
            self.mode = Mode::Command(s);
            return None;
        }
        if !self.plain && self.mode != Mode::Insert {
            return None;
        }
        if buf.readonly {
            return Some(Action::ReadOnly);
        }
        if buf.lines.is_empty() {
            buf.lines.push(String::new());
        }
        buf.begin((cur.line, cur.col));
        if let Some((a, b)) = self.take_plain_selection(cur) {
            cut(buf, a, b);
            place_at(cur, a);
        }
        insert_text(buf, cur, &text);
        if self.plain {
            buf.commit();
        }
        None
    }

    /// Typed-but-unfinished command, for the status line (`2d`, `g`, ...).
    pub fn pending_text(&self) -> String {
        let mut s = String::new();
        if let Some((op, n)) = self.op {
            if n > 1 {
                s += &n.to_string();
            }
            s.push(op);
        }
        if let Some(c) = self.count {
            s += &c.to_string();
        }
        match self.prefix {
            Some(Key::Char(c)) => s.push(c),
            Some(Key::Ctrl(c)) => s += &format!("^{}", c.to_ascii_uppercase()),
            _ => {}
        }
        s
    }

    fn reset(&mut self) {
        self.count = None;
        self.op = None;
        self.prefix = None;
    }

    // ------------------------------------------------------------ normal mode

    fn normal_key(&mut self, key: Key, buf: &mut Buffer, cur: &mut Cursor, page: usize) -> Option<Action> {
        if key == Key::Esc {
            self.reset();
            return None;
        }
        if let Some(first) = self.prefix.take() {
            return self.prefixed(first, key, buf, cur);
        }
        if let Key::Char(d @ '0'..='9') = key
            && (d != '0' || self.count.is_some())
        {
            let v = d.to_digit(10).unwrap() as usize;
            self.count = Some(self.count.unwrap_or(0).saturating_mul(10).saturating_add(v).min(1_000_000));
            return None;
        }
        if matches!(key, Key::Char('g' | 'z' | ']' | '[' | 'f' | 't' | 'F' | 'T' | 'r') | Key::Ctrl('w'))
            || (self.op.is_some() && matches!(key, Key::Char('i' | 'a')))
        {
            self.prefix = Some(key);
            return None;
        }
        let explicit = self.count.take();
        let n = explicit.unwrap_or(1);

        // operator pending: `dd`, `do`, `dp`, or a motion
        if let Some((op, n0)) = self.op {
            let n = n * n0;
            let explicit = explicit.or((n0 > 1).then_some(n0));
            self.op = None;
            match key {
                Key::Char(c) if c == op => {
                    let last = (cur.line + n - 1).min(buf.lines.len() - 1);
                    return self.operate(op, (cur.line, 0), Motion { to: (last, 0), kind: Kind::Linewise, eol: false }, buf, cur);
                }
                Key::Char('o') if op == 'd' => return Some(Action::DiffObtain),
                Key::Char('p') if op == 'd' => return Some(Action::DiffPut),
                _ => {}
            }
            let mut m = self.motion(key, n, explicit, buf, cur)?;
            // `cw` changes to the end of the word, like `ce`
            if op == 'c' && key == Key::Char('w') && !matches!(Nav { t: buf }.class((cur.line, cur.col)), Class::Space | Class::Newline) {
                m = Motion { to: (0..n).fold((cur.line, cur.col), |p, _| Nav { t: buf }.word_end(p)), kind: Kind::Inclusive, eol: false };
            }
            // `dw` on a line's last word stops at the end of that line
            if key == Key::Char('w') && m.to.0 > cur.line {
                m = Motion { to: (cur.line, char_len(&buf.lines[cur.line])), kind: Kind::Exclusive, eol: false };
            }
            return self.operate(op, (cur.line, cur.col), m, buf, cur);
        }

        if let Some(m) = self.motion(key, n, explicit, buf, cur) {
            move_to(m, key, buf, cur);
            return None;
        }
        if let Some(action) = self.view_key(key, n, buf, cur, page) {
            return action;
        }

        match key {
            Key::Char(':') => {
                self.mode = Mode::Command(String::new());
                return None;
            }
            Key::Char('y') => {
                self.op = Some(('y', n));
                return None;
            }
            Key::Char('Y') => return self.operate('y', (cur.line, 0), Motion { to: ((cur.line + n - 1).min(buf.lines.len() - 1), 0), kind: Kind::Linewise, eol: false }, buf, cur),
            // operators wait for their motion (`do` / `dp` work in read-only panes too)
            Key::Char(op @ ('d' | 'c' | '>' | '<')) => {
                self.op = Some((op, n));
                return None;
            }
            Key::Char('v') | Key::Char('V') => {
                self.anchor = (cur.line, cur.col);
                self.mode = if key == Key::Char('v') { Mode::Visual } else { Mode::VisualLine };
                return None;
            }
            _ => {}
        }

        // everything below edits
        let edits = matches!(
            key,
            Key::Char('i' | 'a' | 'I' | 'A' | 'o' | 'O' | 'x' | 'X' | 'D' | 'C' | 's' | 'S' | 'J' | 'p' | 'P' | 'u' | '~') | Key::Ctrl('r') | Key::Delete
        );
        if !edits {
            return None;
        }
        if buf.readonly {
            return Some(Action::ReadOnly);
        }
        let nav_len = |buf: &Buffer, l: usize| char_len(&buf.lines[l]);
        buf.begin((cur.line, cur.col));
        match key {
            Key::Char('i') => self.mode = Mode::Insert,
            Key::Char('a') => {
                cur.col = (cur.col + 1).min(nav_len(buf, cur.line));
                self.mode = Mode::Insert;
            }
            Key::Char('I') => {
                cur.col = Nav { t: buf }.first_non_blank(cur.line);
                self.mode = Mode::Insert;
            }
            Key::Char('A') => {
                cur.col = nav_len(buf, cur.line);
                self.mode = Mode::Insert;
            }
            Key::Char('o') | Key::Char('O') => {
                let indent = leading_ws(&buf.lines[cur.line]);
                let at = if key == Key::Char('o') { cur.line + 1 } else { cur.line };
                buf.replace(at, at, vec![indent.clone()]);
                *cur = Cursor { line: at, col: char_len(&indent), want: 0 };
                self.mode = Mode::Insert;
            }
            Key::Char('x') | Key::Delete
                if nav_len(buf, cur.line) > 0 => {
                    let to = (cur.line, (cur.col + n).min(nav_len(buf, cur.line)));
                    return self.operate('d', (cur.line, cur.col), Motion { to, kind: Kind::Exclusive, eol: false }, buf, cur);
                }
            Key::Char('X')
                if cur.col > 0 => {
                    let from = cur.col.saturating_sub(n);
                    return self.operate('d', (cur.line, cur.col), Motion { to: (cur.line, from), kind: Kind::Exclusive, eol: false }, buf, cur);
                }
            Key::Char('D') | Key::Char('C') => {
                let op = if key == Key::Char('D') { 'd' } else { 'c' };
                let to = (cur.line, nav_len(buf, cur.line));
                return self.operate(op, (cur.line, cur.col), Motion { to, kind: Kind::Exclusive, eol: false }, buf, cur);
            }
            Key::Char('s') => {
                let to = (cur.line, (cur.col + n).min(nav_len(buf, cur.line)));
                return self.operate('c', (cur.line, cur.col), Motion { to, kind: Kind::Exclusive, eol: false }, buf, cur);
            }
            Key::Char('S') => {
                let last = (cur.line + n - 1).min(buf.lines.len() - 1);
                return self.operate('c', (cur.line, 0), Motion { to: (last, 0), kind: Kind::Linewise, eol: false }, buf, cur);
            }
            Key::Char('J') => join(buf, cur, cur.line, cur.line + n.max(2) - 1),
            Key::Char('p') | Key::Char('P') => self.put(key == Key::Char('p'), n, buf, cur),
            Key::Char('~') => {
                let line = &buf.lines[cur.line];
                let end = (cur.col + n).min(char_len(line));
                let (a, b) = (byte_at(line, cur.col), byte_at(line, end));
                let flipped: String = line[a..b].chars().map(|c| if c.is_uppercase() { c.to_lowercase().next().unwrap() } else { c.to_uppercase().next().unwrap() }).collect();
                let new = format!("{}{}{}", &line[..a], flipped, &line[b..]);
                buf.set_line(cur.line, new);
                cur.col = end.min(char_len(&buf.lines[cur.line]).saturating_sub(1));
            }
            Key::Char('u') => {
                for _ in 0..n {
                    if let Some(p) = buf.undo() {
                        self.place(buf, cur, p);
                    }
                }
            }
            Key::Ctrl('r') => {
                for _ in 0..n {
                    if let Some(p) = buf.redo() {
                        self.place(buf, cur, p);
                    }
                }
            }
            _ => {}
        }
        None
    }

    fn place(&self, buf: &Buffer, cur: &mut Cursor, (l, c): Pos) {
        let nav = Nav { t: buf };
        let (l, c) = if self.plain { (l.min(nav.last()), c.min(nav.len(l.min(nav.last())))) } else { nav.clamp((l, c)) };
        *cur = Cursor { line: l, col: c, want: c };
    }

    /// Keys that only scroll or switch panes, the same in normal and visual mode.
    fn view_key(&mut self, key: Key, n: usize, buf: &Buffer, cur: &mut Cursor, page: usize) -> Option<Option<Action>> {
        let half = (page / 2).max(1) as isize * n as isize;
        let full = page.saturating_sub(2).max(1) as isize * n as isize;
        Some(match key {
            Key::Ctrl('d') => self.scroll_lines(buf, cur, half),
            Key::Ctrl('u') => self.scroll_lines(buf, cur, -half),
            Key::Ctrl('f') | Key::PageDown => self.scroll_lines(buf, cur, full),
            Key::Ctrl('b') | Key::PageUp => self.scroll_lines(buf, cur, -full),
            Key::Ctrl('e') => Some(Action::Scroll(n as isize)),
            Key::Ctrl('y') => Some(Action::Scroll(-(n as isize))),
            Key::Tab => Some(Action::OtherPane),
            Key::Ctrl('s') => Some(Action::Ex("w".into())),
            _ => return None,
        })
    }

    // ------------------------------------------------------------ visual mode

    fn visual_key(&mut self, key: Key, buf: &mut Buffer, cur: &mut Cursor, page: usize) -> Option<Action> {
        if let Some(first) = self.prefix.take() {
            return self.visual_prefixed(first, key, buf, cur);
        }
        if let Key::Char(d @ '0'..='9') = key
            && (d != '0' || self.count.is_some())
        {
            let v = d.to_digit(10).unwrap() as usize;
            self.count = Some(self.count.unwrap_or(0).saturating_mul(10).saturating_add(v).min(1_000_000));
            return None;
        }
        if matches!(key, Key::Char('g' | 'z' | ']' | '[' | 'f' | 't' | 'F' | 'T' | 'r' | 'i' | 'a') | Key::Ctrl('w')) {
            self.prefix = Some(key);
            return None;
        }
        let explicit = self.count.take();
        let n = explicit.unwrap_or(1);
        if let Some(m) = self.motion(key, n, explicit, buf, cur) {
            move_to(m, key, buf, cur);
            return None;
        }
        if let Some(action) = self.view_key(key, n, buf, cur, page) {
            return action;
        }
        let linewise = self.mode == Mode::VisualLine;
        match key {
            Key::Esc | Key::Ctrl('c') | Key::Ctrl('[') => {
                self.mode = Mode::Normal;
                return None;
            }
            Key::Char('v') | Key::Char('V') => {
                let want = if key == Key::Char('v') { Mode::Visual } else { Mode::VisualLine };
                self.mode = if self.mode == want { Mode::Normal } else { want };
                return None;
            }
            Key::Char('o') | Key::Char('O') => {
                let other = self.anchor;
                self.anchor = (cur.line, cur.col);
                *cur = Cursor { line: other.0, col: other.1, want: other.1 };
                return None;
            }
            Key::Char(':') => {
                self.mode = Mode::Command(String::new());
                return None;
            }
            Key::Char('y') | Key::Char('Y') => {
                let (from, m) = self.visual_range(cur, linewise || key == Key::Char('Y'));
                self.mode = Mode::Normal;
                return self.operate('y', from, m, buf, cur);
            }
            _ => {}
        }
        let edits = matches!(key, Key::Char('d' | 'x' | 'X' | 'D' | 'c' | 's' | 'S' | 'C' | 'R' | '>' | '<' | '~' | 'u' | 'U' | 'J' | 'p' | 'P') | Key::Delete);
        if !edits {
            return None;
        }
        if buf.readonly {
            self.mode = Mode::Normal;
            return Some(Action::ReadOnly);
        }
        let (from, m) = self.visual_range(cur, linewise || matches!(key, Key::Char('X' | 'D' | 'S' | 'C' | 'R')));
        self.mode = Mode::Normal;
        buf.begin((cur.line, cur.col));
        match key {
            Key::Char('c' | 's' | 'S' | 'C' | 'R') => self.operate('c', from, m, buf, cur),
            Key::Char(op @ ('>' | '<')) => {
                for _ in 0..n {
                    self.operate(op, from, m, buf, cur);
                }
                None
            }
            Key::Char(op @ ('~' | 'u' | 'U')) => {
                let (a, b) = span(buf, from, m);
                map_chars(buf, a, b, |c| match op {
                    'u' => c.to_lowercase().next().unwrap_or(c),
                    'U' => c.to_uppercase().next().unwrap_or(c),
                    _ if c.is_uppercase() => c.to_lowercase().next().unwrap_or(c),
                    _ => c.to_uppercase().next().unwrap_or(c),
                });
                self.place(buf, cur, a);
                None
            }
            Key::Char('J') => {
                let (a, b) = (from.0.min(m.to.0), from.0.max(m.to.0));
                cur.line = a;
                join(buf, cur, a, b.max(a + 1));
                None
            }
            Key::Char('p' | 'P') => {
                let reg = self.register.clone();
                if reg.text.is_empty() {
                    return None;
                }
                let (a, _) = span(buf, from, m);
                let whole = m.kind == Kind::Linewise && from.0.min(m.to.0) == 0 && from.0.max(m.to.0) + 1 == buf.lines.len();
                self.operate('d', from, m, buf, cur);
                self.register = reg.clone();
                if m.kind == Kind::Linewise {
                    let text = reg.text.clone();
                    buf.replace(a.0, a.0 + usize::from(whole), text);
                    self.place(buf, cur, (a.0, 0));
                } else {
                    *cur = Cursor { line: a.0, col: a.1, want: a.1 };
                    self.put(reg.linewise, 1, buf, cur);
                }
                None
            }
            _ => self.operate('d', from, m, buf, cur),
        }
    }

    /// The visual selection as an operator range.
    fn visual_range(&self, cur: &Cursor, linewise: bool) -> (Pos, Motion) {
        if linewise {
            ((self.anchor.0, 0), Motion { to: (cur.line, 0), kind: Kind::Linewise, eol: false })
        } else {
            (self.anchor, Motion { to: (cur.line, cur.col), kind: Kind::Inclusive, eol: false })
        }
    }

    fn visual_prefixed(&mut self, first: Key, key: Key, buf: &mut Buffer, cur: &mut Cursor) -> Option<Action> {
        match (first, key) {
            (Key::Char(ia @ ('i' | 'a')), Key::Char(obj)) => {
                self.count = None;
                match self.text_object(ia, obj, buf, cur) {
                    Some((s, e, true)) => {
                        self.mode = Mode::VisualLine;
                        self.anchor = (s.0, 0);
                        *cur = Cursor { line: e.0, col: 0, want: 0 };
                    }
                    Some((s, e, false)) if e > s => {
                        let last = Nav { t: buf }.prev(e).unwrap_or(s);
                        self.anchor = s;
                        *cur = Cursor { line: last.0, col: last.1, want: last.1 };
                    }
                    _ => {}
                }
                None
            }
            (Key::Char('r'), Key::Char(ch)) => {
                if buf.readonly {
                    self.mode = Mode::Normal;
                    return Some(Action::ReadOnly);
                }
                let (from, m) = self.visual_range(cur, self.mode == Mode::VisualLine);
                self.mode = Mode::Normal;
                buf.begin((cur.line, cur.col));
                let (a, b) = span(buf, from, m);
                map_chars(buf, a, b, |_| ch);
                self.place(buf, cur, a);
                None
            }
            (Key::Char('g' | 'f' | 't' | 'F' | 'T'), _) => {
                self.prefix = Some(first);
                let explicit = self.count.take();
                if let Some(m) = self.motion(key, explicit.unwrap_or(1), explicit, buf, cur) {
                    move_to(m, key, buf, cur);
                }
                self.prefix = None;
                None
            }
            _ => self.prefixed(first, key, buf, cur),
        }
    }

    // ------------------------------------------------------------ text objects

    /// `iw`, `a(`, `i"`, ...: the object's start and (exclusive) end, or
    /// whole lines (`true`; both ends inclusive line numbers).
    fn text_object(&self, ia: char, obj: char, buf: &Buffer, cur: &Cursor) -> Option<(Pos, Pos, bool)> {
        let inner = ia == 'i';
        let l = cur.line;
        let chars: Vec<char> = buf.lines[l].chars().collect();
        match obj {
            'w' | 'W' => {
                if chars.is_empty() {
                    return None;
                }
                let class = |ch: char| match class_of(ch) {
                    Class::Punct if obj == 'W' => Class::Word,
                    k => k,
                };
                let c = cur.col.min(chars.len() - 1);
                let k = class(chars[c]);
                let (mut s, mut e) = (c, c);
                while s > 0 && class(chars[s - 1]) == k {
                    s -= 1;
                }
                while e + 1 < chars.len() && class(chars[e + 1]) == k {
                    e += 1;
                }
                if !inner {
                    if k == Class::Space {
                        if e + 1 < chars.len() {
                            let k2 = class(chars[e + 1]);
                            e += 1;
                            while e + 1 < chars.len() && class(chars[e + 1]) == k2 {
                                e += 1;
                            }
                        }
                    } else {
                        let mut t = e;
                        while t + 1 < chars.len() && chars[t + 1].is_whitespace() {
                            t += 1;
                        }
                        if t > e {
                            e = t;
                        } else {
                            while s > 0 && chars[s - 1].is_whitespace() {
                                s -= 1;
                            }
                        }
                    }
                }
                Some(((l, s), (l, e + 1), false))
            }
            '"' | '\'' | '`' => {
                let quotes: Vec<usize> = (0..chars.len()).filter(|&i| chars[i] == obj && (i == 0 || chars[i - 1] != '\\')).collect();
                let pairs: Vec<(usize, usize)> = quotes.chunks(2).filter(|p| p.len() == 2).map(|p| (p[0], p[1])).collect();
                let c = cur.col;
                let &(s, e) = pairs.iter().find(|&&(s, e)| s <= c && c <= e).or_else(|| pairs.iter().find(|&&(s, _)| s > c))?;
                if inner {
                    Some(((l, s + 1), (l, e), false))
                } else {
                    let mut t = e;
                    while t + 1 < chars.len() && chars[t + 1].is_whitespace() {
                        t += 1;
                    }
                    Some(((l, s), (l, t + 1), false))
                }
            }
            'b' | '(' | ')' => self.bracket('(', ')', inner, buf, cur),
            'B' | '{' | '}' => self.bracket('{', '}', inner, buf, cur),
            '[' | ']' => self.bracket('[', ']', inner, buf, cur),
            '<' | '>' => self.bracket('<', '>', inner, buf, cur),
            _ => None,
        }
    }

    fn bracket(&self, open: char, close: char, inner: bool, buf: &Buffer, cur: &Cursor) -> Option<(Pos, Pos, bool)> {
        let nav = Nav { t: buf };
        let ch = |p: Pos| buf.lines[p.0].chars().nth(p.1).unwrap_or('\n');
        let start = (cur.line, cur.col);
        let mut p = start;
        let mut depth = 0isize;
        let o = loop {
            let c = ch(p);
            if c == open {
                if depth == 0 {
                    break p;
                }
                depth -= 1;
            } else if c == close && p != start {
                depth += 1;
            }
            p = nav.prev(p)?;
        };
        let mut p = nav.next(o)?;
        let mut depth = 0isize;
        let c = loop {
            let k = ch(p);
            if k == open {
                depth += 1;
            } else if k == close {
                if depth == 0 {
                    break p;
                }
                depth -= 1;
            }
            p = nav.next(p)?;
        };
        if !inner {
            return Some((o, (c.0, c.1 + 1), false));
        }
        let s = (o.0, o.1 + 1);
        let before_close = &buf.lines[c.0][..byte_at(&buf.lines[c.0], c.1)];
        // a block whose brackets end and start their lines: the lines between
        if o.0 < c.0 && o.1 + 1 == nav.len(o.0) && before_close.trim().is_empty() {
            return if c.0 > o.0 + 1 { Some(((o.0 + 1, 0), (c.0 - 1, 0), true)) } else { Some((s, s, false)) };
        }
        Some((s, c, false))
    }

    // ------------------------------------------------------------ plain editing

    fn take_plain_selection(&mut self, cur: &Cursor) -> Option<(Pos, Pos)> {
        let (a, b) = order(self.sel.take()?, (cur.line, cur.col));
        (a != b).then_some((a, b))
    }

    fn plain_key(&mut self, key: Key, buf: &mut Buffer, cur: &mut Cursor, page: usize) -> Option<Action> {
        self.mode = Mode::Insert;
        let pos = (cur.line, cur.col);
        let (shift, mv) = match key {
            Key::ShiftLeft => (true, Key::Left),
            Key::ShiftRight => (true, Key::Right),
            Key::ShiftUp => (true, Key::Up),
            Key::ShiftDown => (true, Key::Down),
            Key::ShiftHome => (true, Key::Home),
            Key::ShiftEnd => (true, Key::End),
            k => (false, k),
        };
        if matches!(mv, Key::Left | Key::Right | Key::Up | Key::Down | Key::Home | Key::End | Key::PageUp | Key::PageDown | Key::WordLeft | Key::WordRight) {
            buf.commit();
            if shift {
                self.sel.get_or_insert(pos);
            } else if let Some((a, b)) = self.take_plain_selection(cur)
                && matches!(mv, Key::Left | Key::Right)
            {
                place_at(cur, if mv == Key::Left { a } else { b });
                return None;
            }
            let nav = Nav { t: buf };
            match mv {
                Key::PageUp | Key::PageDown => {
                    let by = page.saturating_sub(2).max(1) as isize;
                    return self.scroll_lines(buf, cur, if mv == Key::PageUp { -by } else { by });
                }
                Key::WordLeft => place_at(cur, nav.word_back(pos)),
                Key::WordRight => place_at(cur, nav.word_forward(pos)),
                Key::Home => {
                    // first non-blank, then column 0 (like VS Code)
                    let fnb = nav.first_non_blank(cur.line);
                    place_at(cur, (cur.line, if cur.col == fnb { 0 } else { fnb }));
                }
                Key::Up | Key::Down => {
                    let l = if mv == Key::Up { cur.line.saturating_sub(1) } else { (cur.line + 1).min(nav.last()) };
                    cur.line = l;
                    cur.col = cur.want.min(nav.len(l));
                }
                _ => {
                    self.insert_key(mv, buf, cur);
                }
            }
            return None;
        }
        match key {
            Key::Esc => self.sel = None,
            Key::Ctrl('a') => {
                self.sel = Some((0, 0));
                let last = buf.lines.len() - 1;
                place_at(cur, (last, char_len(&buf.lines[last])));
            }
            Key::Ctrl('c') | Key::Ctrl('x') => {
                let sel = self.take_plain_selection(cur);
                let (a, b) = sel.unwrap_or(((cur.line, 0), (cur.line + 1, 0)));
                let whole_line = sel.is_none();
                self.yanked = Some(if whole_line { format!("{}\n", buf.lines[cur.line]) } else { region_text(buf, a, b).join("\n") });
                if key == Key::Ctrl('x') {
                    if buf.readonly {
                        return Some(Action::ReadOnly);
                    }
                    buf.begin(pos);
                    if whole_line {
                        let rest = buf.lines.len() - 1;
                        buf.replace(cur.line, cur.line + 1, if rest == 0 { vec![String::new()] } else { vec![] });
                        let l = cur.line.min(buf.lines.len() - 1);
                        place_at(cur, (l, cur.col.min(char_len(&buf.lines[l]))));
                    } else {
                        cut(buf, a, b);
                        place_at(cur, a);
                    }
                    buf.commit();
                } else {
                    self.sel = sel.map(|(a, b)| if (cur.line, cur.col) == b { a } else { b });
                }
            }
            Key::Ctrl('z') | Key::Ctrl('y') | Key::Ctrl('Z') => {
                self.sel = None;
                let p = if key == Key::Ctrl('z') { buf.undo() } else { buf.redo() };
                if let Some(p) = p {
                    self.place(buf, cur, p);
                }
            }
            Key::Ctrl('s') => return Some(Action::Ex("w".into())),
            Key::Tab if buf.readonly => return Some(Action::OtherPane),
            Key::Char(_) | Key::Enter | Key::Backspace | Key::Delete | Key::Tab | Key::Ctrl('w') => {
                if buf.readonly {
                    return Some(Action::ReadOnly);
                }
                buf.begin(pos);
                if let Some((a, b)) = self.take_plain_selection(cur) {
                    cut(buf, a, b);
                    place_at(cur, a);
                    if matches!(key, Key::Backspace | Key::Delete) {
                        buf.commit();
                        return None;
                    }
                }
                self.insert_key(key, buf, cur);
                // typing a word is one undo step
                if !matches!(key, Key::Char(c) if !c.is_whitespace()) {
                    buf.commit();
                }
            }
            _ => {}
        }
        None
    }

    fn prefixed(&mut self, first: Key, key: Key, buf: &mut Buffer, cur: &mut Cursor) -> Option<Action> {
        // `di(`, `ciw`, `ya"`: an operator over a text object
        if let (Key::Char(ia @ ('i' | 'a')), Key::Char(obj)) = (first, key)
            && let Some((op, _)) = self.op.take()
        {
            self.count = None;
            let (s, e, linewise) = self.text_object(ia, obj, buf, cur)?;
            let m = if linewise { Motion { to: (e.0, 0), kind: Kind::Linewise, eol: false } } else { Motion { to: e, kind: Kind::Exclusive, eol: false } };
            let from = if linewise { (s.0, 0) } else { s };
            return self.operate(op, from, m, buf, cur);
        }
        // `gg`, `g_`, `f{c}`, ... are motions: same path as any motion
        let blame = (first, key) == (Key::Char('g'), Key::Char('b')) && self.op.is_none();
        if let Key::Char('g' | 'f' | 't' | 'F' | 'T') = first
            && !blame
        {
            self.prefix = Some(first);
            let r = self.prefixed_motion(key, buf, cur);
            self.prefix = None;
            return r;
        }
        let n = self.count.take().unwrap_or(1);
        match (first, key) {
            (Key::Char('z'), Key::Char('z' | '.')) => Some(Action::CursorCenter),
            (Key::Char('g'), Key::Char('b')) => Some(Action::Blame),
            (Key::Char('z'), Key::Char('t') | Key::Enter) => Some(Action::CursorTop),
            (Key::Char('z'), Key::Char('b' | '-')) => Some(Action::CursorBottom),
            (Key::Char(']'), Key::Char('c')) => Some(Action::NextChange(n)),
            (Key::Char('['), Key::Char('c')) => Some(Action::PrevChange(n)),
            (Key::Ctrl('w'), Key::Char('h' | 'l' | 'w' | 'p') | Key::Ctrl('w' | 'h' | 'l')) => Some(Action::OtherPane),
            (Key::Char('r'), Key::Char(ch)) => {
                if buf.readonly {
                    return Some(Action::ReadOnly);
                }
                let line = buf.lines[cur.line].clone();
                if cur.col + n <= char_len(&line) {
                    let (a, b) = (byte_at(&line, cur.col), byte_at(&line, cur.col + n));
                    buf.begin((cur.line, cur.col));
                    buf.set_line(cur.line, format!("{}{}{}", &line[..a], ch.to_string().repeat(n), &line[b..]));
                    cur.col += n - 1;
                }
                None
            }
            _ => {
                self.reset();
                None
            }
        }
    }

    /// The second key of a prefixed motion, then the same path as any motion.
    fn prefixed_motion(&mut self, key: Key, buf: &mut Buffer, cur: &mut Cursor) -> Option<Action> {
        let explicit = self.count.take();
        let n = explicit.unwrap_or(1);
        if let Some((op, n0)) = self.op.take() {
            let m = self.motion(key, n * n0, explicit.or((n0 > 1).then_some(n0)), buf, cur)?;
            return self.operate(op, (cur.line, cur.col), m, buf, cur);
        }
        let m = self.motion(key, n, explicit, buf, cur)?;
        let (l, c) = Nav { t: buf }.clamp(m.to);
        *cur = Cursor { line: l, col: c, want: c };
        None
    }

    /// The motion for `key` (with a pending prefix), or None if it isn't one.
    fn motion(&mut self, key: Key, n: usize, explicit: Option<usize>, buf: &Buffer, cur: &Cursor) -> Option<Motion> {
        let nav = Nav { t: buf };
        let last = nav.last();
        let pos = (cur.line, cur.col);
        let ex = |to| Some(Motion { to, kind: Kind::Exclusive, eol: false });
        let inc = |to| Some(Motion { to, kind: Kind::Inclusive, eol: false });
        let lines = |l: usize| Some(Motion { to: (l.min(last), 0), kind: Kind::Linewise, eol: false });
        if let Some(prefix) = self.prefix.take() {
            return match (prefix, key) {
                (Key::Char('g'), Key::Char('g')) => {
                    let l = explicit.map_or(0, |c| c.saturating_sub(1).min(last));
                    Some(Motion { to: (l, nav.first_non_blank(l)), kind: Kind::Linewise, eol: false })
                }
                (Key::Char('g'), Key::Char('_')) => {
                    let l = (cur.line + n - 1).min(last);
                    let chars: Vec<char> = buf.lines[l].chars().collect();
                    inc((l, chars.iter().rposition(|c| !c.is_whitespace()).unwrap_or(0)))
                }
                (Key::Char(kind @ ('f' | 't' | 'F' | 'T')), Key::Char(ch)) => {
                    self.last_find = Some((kind, ch));
                    let mut p = pos;
                    for _ in 0..n {
                        p = (p.0, nav.find(p, kind, ch)?);
                    }
                    if matches!(kind, 'f' | 't') { inc(p) } else { ex(p) }
                }
                _ => None,
            };
        }
        match key {
            Key::Char('h') | Key::Left | Key::Backspace => ex((cur.line, cur.col.saturating_sub(n))),
            Key::Char('l') | Key::Right | Key::Char(' ') => ex((cur.line, (cur.col + n).min(nav.len(cur.line)))),
            Key::Char('j') | Key::Down | Key::Ctrl('n') | Key::Ctrl('j') => lines(cur.line + n),
            Key::Char('k') | Key::Up | Key::Ctrl('p') => lines(cur.line.saturating_sub(n)),
            Key::Enter | Key::Char('+') => {
                let l = (cur.line + n).min(last);
                Some(Motion { to: (l, nav.first_non_blank(l)), kind: Kind::Linewise, eol: false })
            }
            Key::Char('-') => {
                let l = cur.line.saturating_sub(n);
                Some(Motion { to: (l, nav.first_non_blank(l)), kind: Kind::Linewise, eol: false })
            }
            Key::Char('0') | Key::Home => ex((cur.line, 0)),
            Key::Char('^') => ex((cur.line, nav.first_non_blank(cur.line))),
            Key::Char('$') | Key::End => {
                let l = (cur.line + n - 1).min(last);
                Some(Motion { to: (l, nav.len(l).saturating_sub(1)), kind: Kind::Inclusive, eol: true })
            }
            Key::Char('w') | Key::WordRight => ex((0..n).fold(pos, |p, _| nav.word_forward(p))),
            Key::Char('e') => inc((0..n).fold(pos, |p, _| nav.word_end(p))),
            Key::Char('b') | Key::WordLeft => ex((0..n).fold(pos, |p, _| nav.word_back(p))),
            Key::Char('G') => {
                let l = explicit.map_or(last, |c| c.saturating_sub(1).min(last));
                Some(Motion { to: (l, nav.first_non_blank(l)), kind: Kind::Linewise, eol: false })
            }
            Key::Char('}') => {
                let mut l = cur.line;
                for _ in 0..n {
                    l = (l + 1..=last).find(|&i| nav.len(i) == 0 && nav.len(i - 1) != 0).unwrap_or(last);
                }
                ex((l, 0))
            }
            Key::Char('{') => {
                let mut l = cur.line;
                for _ in 0..n {
                    l = (1..l).rev().find(|&i| nav.len(i) == 0 && nav.len(i + 1) != 0).unwrap_or(0);
                }
                ex((l, 0))
            }
            Key::Char(';') | Key::Char(',') => {
                let (kind, ch) = self.last_find?;
                let kind = if key == Key::Char(',') { flip(kind) } else { kind };
                let mut p = pos;
                for _ in 0..n {
                    // repeating `t` must not get stuck right before the target
                    let from = match kind {
                        't' => (p.0, p.1 + 1),
                        'T' => (p.0, p.1.saturating_sub(1)),
                        _ => p,
                    };
                    if let Some(c) = nav.find(from, kind, ch) {
                        p = (p.0, c);
                    }
                }
                if matches!(kind, 'f' | 't') { inc(p) } else { ex(p) }
            }
            _ => None,
        }
    }

    /// Applies operator `op` (`d`, `c`, `y`) from `from` over motion `m`.
    fn operate(&mut self, op: char, from: Pos, m: Motion, buf: &mut Buffer, cur: &mut Cursor) -> Option<Action> {
        if op != 'y' && buf.readonly {
            return Some(Action::ReadOnly);
        }
        buf.begin((cur.line, cur.col));
        if matches!(op, '>' | '<') {
            let (a, b) = (from.0.min(m.to.0), from.0.max(m.to.0));
            let unit = buf.indent_unit().to_string();
            let lines = buf.lines[a..=b]
                .iter()
                .map(|l| match op {
                    '>' if l.is_empty() => String::new(),
                    '>' => format!("{unit}{l}"),
                    _ => dedent(l, &unit),
                })
                .collect();
            buf.replace(a, b + 1, lines);
            let c = Nav { t: buf }.first_non_blank(a);
            *cur = Cursor { line: a, col: c, want: c };
            return None;
        }
        if m.kind == Kind::Linewise {
            let (a, b) = (from.0.min(m.to.0), from.0.max(m.to.0));
            self.register = Register { text: buf.lines[a..=b].to_vec(), linewise: true };
            if op == 'y' {
                self.yanked = Some(self.register.text.iter().map(|l| format!("{l}\n")).collect());
            }
            match op {
                'y' => {}
                'd' => {
                    let rest = buf.lines.len() - (b - a + 1);
                    buf.replace(a, b + 1, if rest == 0 { vec![String::new()] } else { vec![] });
                    let l = a.min(buf.lines.len() - 1);
                    let c = Nav { t: buf }.first_non_blank(l);
                    *cur = Cursor { line: l, col: c, want: c };
                }
                _ => {
                    let indent = leading_ws(&buf.lines[a]);
                    buf.replace(a, b + 1, vec![indent.clone()]);
                    *cur = Cursor { line: a, col: char_len(&indent), want: 0 };
                    self.mode = Mode::Insert;
                }
            }
            return None;
        }
        let (a, b) = span(buf, from, m);
        let text = region_text(buf, a, b);
        if op == 'y' {
            self.yanked = Some(text.join("\n"));
            self.register = Register { text, linewise: false };
            let (l, c) = a;
            *cur = Cursor { line: l, col: c, want: c };
            return None;
        }
        self.register = Register { text, linewise: false };
        cut(buf, a, b);
        *cur = Cursor { line: a.0, col: a.1, want: a.1 };
        if op == 'c' {
            self.mode = Mode::Insert;
        } else {
            let (l, c) = Nav { t: buf }.clamp((a.0, a.1));
            *cur = Cursor { line: l, col: c, want: c };
        }
        None
    }

    fn put(&mut self, after: bool, n: usize, buf: &mut Buffer, cur: &mut Cursor) {
        let reg = self.register.clone();
        if reg.text.is_empty() {
            return;
        }
        if reg.linewise {
            let at = if after { cur.line + 1 } else { cur.line };
            let lines: Vec<String> = (0..n).flat_map(|_| reg.text.iter().cloned()).collect();
            buf.replace(at, at, lines);
            let c = Nav { t: buf }.first_non_blank(at);
            *cur = Cursor { line: at, col: c, want: c };
            return;
        }
        let line = buf.lines[cur.line].clone();
        let col = if after && !line.is_empty() { cur.col + 1 } else { cur.col }.min(char_len(&line));
        let at = byte_at(&line, col);
        let (head, tail) = (&line[..at], &line[at..]);
        let mut text = reg.text.clone();
        if n > 1 && text.len() == 1 {
            text[0] = text[0].repeat(n);
        }
        let mut new = text.clone();
        new[0] = format!("{head}{}", new[0]);
        let last = new.len() - 1;
        let end_col = char_len(&new[last]).saturating_sub(1);
        new[last].push_str(tail);
        buf.replace(cur.line, cur.line + 1, new);
        if last == 0 {
            *cur = Cursor { line: cur.line, col: end_col, want: end_col };
        } else {
            *cur = Cursor { line: cur.line, col, want: col };
        }
    }

    /// Ctrl-d and friends: the cursor and the view move together.
    fn scroll_lines(&mut self, buf: &Buffer, cur: &mut Cursor, by: isize) -> Option<Action> {
        let last = buf.lines.len() as isize - 1;
        let line = (cur.line as isize + by).clamp(0, last) as usize;
        let moved = line as isize - cur.line as isize;
        cur.line = line;
        cur.col = Nav { t: buf }.first_non_blank(line);
        cur.want = cur.col;
        Some(Action::Scroll(moved))
    }

    // ------------------------------------------------------------ insert mode

    fn insert_key(&mut self, key: Key, buf: &mut Buffer, cur: &mut Cursor) -> Option<Action> {
        let line = buf.lines[cur.line].clone();
        let at = byte_at(&line, cur.col);
        match key {
            Key::Esc | Key::Ctrl('c') | Key::Ctrl('[') if !self.plain => {
                buf.commit();
                self.mode = Mode::Normal;
                cur.col = cur.col.saturating_sub(1);
                cur.want = cur.col;
            }
            Key::Char(ch) => {
                buf.set_line(cur.line, format!("{}{ch}{}", &line[..at], &line[at..]));
                cur.col += 1;
            }
            Key::Tab => {
                let unit = buf.indent_unit();
                buf.set_line(cur.line, format!("{}{unit}{}", &line[..at], &line[at..]));
                cur.col += char_len(unit);
            }
            Key::Enter => {
                let indent = leading_ws(&line);
                let rest = format!("{indent}{}", line[at..].trim_start());
                buf.replace(cur.line, cur.line + 1, vec![line[..at].to_string(), rest]);
                *cur = Cursor { line: cur.line + 1, col: char_len(&indent), want: 0 };
            }
            Key::Backspace => {
                if cur.col > 0 {
                    let prev = byte_at(&line, cur.col - 1);
                    buf.set_line(cur.line, format!("{}{}", &line[..prev], &line[at..]));
                    cur.col -= 1;
                } else if cur.line > 0 {
                    let above = buf.lines[cur.line - 1].clone();
                    let col = char_len(&above);
                    buf.replace(cur.line - 1, cur.line + 1, vec![format!("{above}{line}")]);
                    *cur = Cursor { line: cur.line - 1, col, want: col };
                }
            }
            Key::Delete => {
                if cur.col < char_len(&line) {
                    let next = byte_at(&line, cur.col + 1);
                    buf.set_line(cur.line, format!("{}{}", &line[..at], &line[next..]));
                } else if cur.line + 1 < buf.lines.len() {
                    let below = buf.lines[cur.line + 1].clone();
                    buf.replace(cur.line, cur.line + 2, vec![format!("{line}{below}")]);
                }
            }
            Key::Ctrl('w') => {
                let nav = Nav { t: buf };
                let to = if cur.col == 0 { 0 } else { nav.word_back((cur.line, cur.col)).1.min(cur.col) };
                let from = byte_at(&line, to);
                buf.set_line(cur.line, format!("{}{}", &line[..from], &line[at..]));
                cur.col = to;
            }
            Key::Left => cur.col = cur.col.saturating_sub(1),
            Key::Right => cur.col = (cur.col + 1).min(char_len(&line)),
            Key::Up | Key::Down => {
                let l = if key == Key::Up { cur.line.saturating_sub(1) } else { (cur.line + 1).min(buf.lines.len() - 1) };
                cur.line = l;
                cur.col = cur.col.min(char_len(&buf.lines[l]));
            }
            Key::Home => cur.col = 0,
            Key::End => cur.col = char_len(&line),
            Key::Ctrl('s') => return Some(Action::Ex("w".into())),
            _ => {}
        }
        cur.want = cur.col;
        None
    }

    // ------------------------------------------------------------ command line

    fn command_key(&mut self, key: Key, mut s: String) -> Option<Action> {
        match key {
            Key::Esc => self.mode = Mode::Normal,
            Key::Enter => {
                self.mode = Mode::Normal;
                return Some(Action::Ex(s.trim().to_string()));
            }
            Key::Backspace => {
                if s.pop().is_none() {
                    self.mode = Mode::Normal;
                } else {
                    self.mode = Mode::Command(s);
                }
            }
            Key::Char(c) => {
                s.push(c);
                self.mode = Mode::Command(s);
            }
            _ => {}
        }
        None
    }
}

fn order(p: Pos, q: Pos) -> (Pos, Pos) {
    if p <= q { (p, q) } else { (q, p) }
}

fn place_at(cur: &mut Cursor, (l, c): Pos) {
    *cur = Cursor { line: l, col: c, want: c };
}

/// Moves the cursor for a motion (`j` / `k` keep the wanted column).
fn move_to(m: Motion, key: Key, buf: &Buffer, cur: &mut Cursor) {
    let nav = Nav { t: buf };
    let (l, c) = nav.clamp(m.to);
    cur.line = l;
    if matches!(key, Key::Char('j' | 'k') | Key::Down | Key::Up | Key::Ctrl('n' | 'j' | 'p')) {
        cur.col = if cur.want == usize::MAX { nav.len(l).saturating_sub(1) } else { cur.want.min(nav.len(l).saturating_sub(1)) };
    } else {
        cur.col = c;
        cur.want = if m.eol { usize::MAX } else { c };
    }
}

/// A charwise or linewise operator range as ordered positions, end exclusive.
fn span(buf: &Buffer, from: Pos, m: Motion) -> (Pos, Pos) {
    if m.kind == Kind::Linewise {
        let (a, b) = (from.0.min(m.to.0), from.0.max(m.to.0));
        return ((a, 0), (b, char_len(&buf.lines[b])));
    }
    let (mut a, mut b) = order(from, m.to);
    if m.kind == Kind::Inclusive {
        b.1 = (b.1 + 1).min(char_len(&buf.lines[b.0]));
    }
    a.1 = a.1.min(char_len(&buf.lines[a.0]));
    b.1 = b.1.min(char_len(&buf.lines[b.0]));
    (a, b)
}

fn region_text(buf: &Buffer, a: Pos, b: Pos) -> Vec<String> {
    let b = (b.0.min(buf.lines.len() - 1), if b.0 >= buf.lines.len() { usize::MAX } else { b.1 });
    let first = &buf.lines[a.0];
    let last = &buf.lines[b.0];
    let (ab, bb) = (byte_at(first, a.1), byte_at(last, b.1));
    if a.0 == b.0 {
        vec![first[ab..bb.max(ab)].to_string()]
    } else {
        let mut t = vec![first[ab..].to_string()];
        t.extend(buf.lines[a.0 + 1..b.0].iter().cloned());
        t.push(last[..bb].to_string());
        t
    }
}

/// Deletes from `a` up to `b` (exclusive).
fn cut(buf: &mut Buffer, a: Pos, b: Pos) {
    let first = &buf.lines[a.0];
    let last = &buf.lines[b.0];
    let joined = format!("{}{}", &first[..byte_at(first, a.1)], &last[byte_at(last, b.1)..]);
    buf.replace(a.0, b.0 + 1, vec![joined]);
}

/// Replaces every char from `a` up to `b` (exclusive) with `f(char)`.
fn map_chars(buf: &mut Buffer, a: Pos, b: Pos, f: impl Fn(char) -> char) {
    let lines = (a.0..=b.0)
        .map(|l| {
            let line = &buf.lines[l];
            let from = if l == a.0 { a.1 } else { 0 };
            let to = if l == b.0 { b.1 } else { usize::MAX };
            line.chars().enumerate().map(|(i, c)| if i >= from && i < to { f(c) } else { c }).collect()
        })
        .collect();
    buf.replace(a.0, b.0 + 1, lines);
}

fn insert_text(buf: &mut Buffer, cur: &mut Cursor, text: &str) {
    let line = buf.lines[cur.line].clone();
    let at = byte_at(&line, cur.col);
    let mut new: Vec<String> = text.split('\n').map(str::to_string).collect();
    let n = new.len();
    let tail_col = char_len(&new[n - 1]);
    new[0] = format!("{}{}", &line[..at], new[0]);
    new[n - 1].push_str(&line[at..]);
    let col = if n == 1 { cur.col + tail_col } else { tail_col };
    let l = cur.line;
    buf.replace(l, l + 1, new);
    place_at(cur, (l + n - 1, col));
}

/// `J`: joins lines `first..=last` with single spaces.
fn join(buf: &mut Buffer, cur: &mut Cursor, first: usize, last: usize) {
    let last = last.min(buf.lines.len() - 1);
    if last <= first {
        return;
    }
    let mut joined = buf.lines[first].trim_end().to_string();
    for l in first + 1..=last {
        let next = buf.lines[l].trim_start();
        cur.col = char_len(&joined);
        if !next.is_empty() && !joined.is_empty() && !next.starts_with(')') {
            joined.push(' ');
        }
        joined.push_str(next);
    }
    cur.line = first;
    buf.replace(first, last + 1, vec![joined]);
}

fn dedent(line: &str, unit: &str) -> String {
    if let Some(r) = line.strip_prefix(unit).or_else(|| line.strip_prefix('\t')) {
        return r.to_string();
    }
    let n = line.chars().take(4).take_while(|&c| c == ' ').count();
    line[n..].to_string()
}

fn leading_ws(line: &str) -> String {
    line.chars().take_while(|c| c.is_whitespace()).collect()
}

fn flip(kind: char) -> char {
    match kind {
        'f' => 'F',
        'F' => 'f',
        't' => 'T',
        _ => 't',
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::Lines;

    fn buf(s: &str) -> Buffer {
        Buffer::new(Lines { lines: s.split('\n').map(str::to_string).collect(), crlf: false, final_newline: true }, false)
    }

    /// Feeds keys in Vim notation; returns the text and cursor.
    fn run(text: &str, start: (usize, usize), keys: &str) -> (String, (usize, usize)) {
        run_with(Vim::default(), text, start, keys)
    }

    fn plain(text: &str, start: (usize, usize), keys: &str) -> (String, (usize, usize)) {
        let mut vim = Vim::default();
        vim.set_plain(true);
        run_with(vim, text, start, keys)
    }

    fn run_with(mut vim: Vim, text: &str, start: (usize, usize), keys: &str) -> (String, (usize, usize)) {
        let mut b = buf(text);
        let mut cur = Cursor { line: start.0, col: start.1, want: start.1 };
        let mut rest = keys;
        while let Some(ch) = rest.chars().next() {
            let (key, len) = if let Some(r) = rest.strip_prefix("<Esc>") {
                (Key::Esc, rest.len() - r.len())
            } else if let Some(r) = rest.strip_prefix("<CR>") {
                (Key::Enter, rest.len() - r.len())
            } else if let Some(r) = rest.strip_prefix("<BS>") {
                (Key::Backspace, rest.len() - r.len())
            } else if let Some(r) = rest.strip_prefix("<C-r>") {
                (Key::Ctrl('r'), rest.len() - r.len())
            } else if let Some(r) = rest.strip_prefix("<S-Right>") {
                (Key::ShiftRight, rest.len() - r.len())
            } else if let Some(r) = rest.strip_prefix("<C-z>") {
                (Key::Ctrl('z'), rest.len() - r.len())
            } else {
                (Key::Char(ch), ch.len_utf8())
            };
            vim.feed(key, &mut b, &mut cur, 20);
            rest = &rest[len..];
        }
        (b.lines.join("\n"), (cur.line, cur.col))
    }

    fn pos(text: &str, start: (usize, usize), keys: &str) -> (usize, usize) {
        run(text, start, keys).1
    }

    #[test]
    fn word_motions() {
        let t = "fn foo(a: u8) {\n\n    bar\n}";
        assert_eq!(pos(t, (0, 0), "w"), (0, 3));
        assert_eq!(pos(t, (0, 0), "ww"), (0, 6));
        assert_eq!(pos(t, (0, 0), "3w"), (0, 7));
        assert_eq!(pos(t, (0, 14), "w"), (1, 0));
        assert_eq!(pos(t, (1, 0), "w"), (2, 4));
        assert_eq!(pos(t, (0, 0), "e"), (0, 1));
        assert_eq!(pos(t, (0, 1), "e"), (0, 5));
        assert_eq!(pos(t, (2, 4), "b"), (1, 0));
        assert_eq!(pos(t, (0, 6), "b"), (0, 3));
    }

    #[test]
    fn line_motions_and_counts() {
        let t = "  one\ntwo\nthree";
        assert_eq!(pos(t, (0, 0), "^"), (0, 2));
        assert_eq!(pos(t, (0, 0), "$"), (0, 4));
        assert_eq!(pos(t, (0, 0), "G"), (2, 0));
        assert_eq!(pos(t, (2, 3), "gg"), (0, 2));
        assert_eq!(pos(t, (0, 0), "2G"), (1, 0));
        assert_eq!(pos(t, (0, 0), "2j"), (2, 0));
        assert_eq!(pos(t, (0, 0), "10l"), (0, 4));
    }

    #[test]
    fn vertical_keeps_wanted_column() {
        let t = "abcdef\nab\nabcdef";
        assert_eq!(pos(t, (0, 4), "j"), (1, 1));
        assert_eq!(pos(t, (0, 4), "jj"), (2, 4));
        assert_eq!(pos(t, (1, 0), "$k"), (0, 5));
    }

    #[test]
    fn find_in_line() {
        let t = "let x = foo(bar, baz);";
        assert_eq!(pos(t, (0, 0), "f("), (0, 11));
        assert_eq!(pos(t, (0, 0), "t("), (0, 10));
        assert_eq!(pos(t, (0, 0), "fa;"), (0, 18));
        assert_eq!(pos(t, (0, 0), "ta;"), (0, 17));
        assert_eq!(pos(t, (0, 20), "F("), (0, 11));
    }

    #[test]
    fn delete_change_yank_put() {
        assert_eq!(run("foo bar baz", (0, 0), "dw").0, "bar baz");
        assert_eq!(run("foo bar baz", (0, 0), "2dw").0, "baz");
        assert_eq!(run("foo bar baz", (0, 0), "d2w").0, "baz");
        assert_eq!(run("foo bar baz", (0, 4), "de").0, "foo  baz");
        assert_eq!(run("foo bar baz", (0, 4), "D").0, "foo ");
        assert_eq!(run("foo bar baz", (0, 4), "cwqux<Esc>").0, "foo qux baz");
        assert_eq!(run("foo bar", (0, 0), "dt ").0, " bar");
        assert_eq!(run("foo bar", (0, 4), "dw").0, "foo ");
        assert_eq!(run("a\nb\nc", (0, 0), "dd").0, "b\nc");
        assert_eq!(run("a\nb\nc", (0, 0), "2dd").0, "c");
        assert_eq!(run("a\nb\nc", (0, 0), "dj").0, "c");
        assert_eq!(run("a\nb\nc", (2, 0), "dk").0, "a");
        assert_eq!(run("a\nb", (0, 0), "yyp").0, "a\na\nb");
        assert_eq!(run("a\nb", (0, 0), "ddp").0, "b\na");
        assert_eq!(run("abc", (0, 0), "xp").0, "bac");
        assert_eq!(run("abc", (0, 1), "x").0, "ac");
        assert_eq!(run("abc", (0, 0), "rz").0, "zbc");
        assert_eq!(run("a\n  b", (0, 0), "J").0, "a b");
    }

    #[test]
    fn insert_mode() {
        assert_eq!(run("ac", (0, 0), "ab<Esc>").0, "abc");
        assert_eq!(run("ab", (0, 0), "Ax<Esc>").0, "abx");
        assert_eq!(run("  ab", (0, 3), "I-<Esc>").0, "  -ab");
        assert_eq!(run("  a", (0, 0), "onew<Esc>").0, "  a\n  new");
        assert_eq!(run("  a", (0, 0), "Onew<Esc>").0, "  new\n  a");
        assert_eq!(run("ab", (0, 1), "i<CR><Esc>").0, "a\nb");
        assert_eq!(run("ab", (0, 1), "i<BS><Esc>").0, "b");
        assert_eq!(run("a\nb", (1, 0), "i<BS><Esc>").0, "ab");
        assert_eq!(run("ab", (0, 0), "i<Esc>").1, (0, 0));
        assert_eq!(run("ab", (0, 1), "a<Esc>").1, (0, 1));
    }

    #[test]
    fn undo_redo() {
        assert_eq!(run("abc", (0, 0), "xxu").0, "bc");
        assert_eq!(run("abc", (0, 0), "xxuu").0, "abc");
        assert_eq!(run("abc", (0, 0), "xxuu<C-r>").0, "bc");
        // an insert session is one undo step
        assert_eq!(run("a", (0, 0), "Abcd<Esc>u").0, "a");
        assert_eq!(run("a b c", (0, 0), "dwdwu").0, "b c");
    }

    #[test]
    fn diff_commands_and_ex() {
        let mut b = buf("a");
        let mut vim = Vim::default();
        let mut cur = Cursor::default();
        assert_eq!(vim.feed(Key::Char('d'), &mut b, &mut cur, 10), None);
        assert_eq!(vim.feed(Key::Char('p'), &mut b, &mut cur, 10), Some(Action::DiffPut));
        assert_eq!(vim.feed(Key::Char('d'), &mut b, &mut cur, 10), None);
        assert_eq!(vim.feed(Key::Char('o'), &mut b, &mut cur, 10), Some(Action::DiffObtain));
        for k in [Key::Char(':'), Key::Char('w')] {
            assert_eq!(vim.feed(k, &mut b, &mut cur, 10), None);
        }
        assert_eq!(vim.feed(Key::Enter, &mut b, &mut cur, 10), Some(Action::Ex("w".into())));
        assert_eq!(b.lines, ["a"]);
    }

    #[test]
    fn read_only_refuses_edits_but_moves() {
        let mut b = Buffer::read_only(vec!["abc".into()]);
        let mut vim = Vim::default();
        let mut cur = Cursor::default();
        assert_eq!(vim.feed(Key::Char('x'), &mut b, &mut cur, 10), Some(Action::ReadOnly));
        vim.feed(Key::Char('l'), &mut b, &mut cur, 10);
        assert_eq!((b.lines[0].as_str(), cur.col), ("abc", 1));
    }

    #[test]
    fn two_key_actions() {
        let mut b = buf("a\nb");
        let mut vim = Vim::default();
        let mut cur = Cursor::default();
        assert_eq!(vim.feed(Key::Char(']'), &mut b, &mut cur, 10), None);
        assert_eq!(vim.feed(Key::Char('c'), &mut b, &mut cur, 10), Some(Action::NextChange(1)));
        assert_eq!(vim.feed(Key::Char('z'), &mut b, &mut cur, 10), None);
        assert_eq!(vim.feed(Key::Char('z'), &mut b, &mut cur, 10), Some(Action::CursorCenter));
        assert_eq!(vim.feed(Key::Char('g'), &mut b, &mut cur, 10), None);
        assert_eq!(vim.feed(Key::Char('b'), &mut b, &mut cur, 10), Some(Action::Blame));
        assert_eq!(vim.feed(Key::Ctrl('w'), &mut b, &mut cur, 10), None);
        assert_eq!(vim.feed(Key::Char('l'), &mut b, &mut cur, 10), Some(Action::OtherPane));
    }

    #[test]
    fn visual_mode() {
        assert_eq!(run("foo bar baz", (0, 0), "vwd").0, "ar baz");
        assert_eq!(run("foo bar baz", (0, 4), "veU").0, "foo BAR baz");
        assert_eq!(run("a\nb\nc", (0, 0), "Vjd").0, "c");
        assert_eq!(run("a\nb\nc", (1, 0), "Vy").1, (1, 0));
        assert_eq!(run("a\nb", (0, 0), "Vyjp").0, "a\nb\na");
        assert_eq!(run("one two", (0, 4), "yiwbviwp").0, "two two");
        assert_eq!(run("a\nb", (0, 0), "Vj>").0, "    a\n    b");
        assert_eq!(run("    a", (0, 0), "<<").0, "a");
        assert_eq!(run("abc", (0, 0), "vlrx").0, "xxc");
        assert_eq!(run("abcd", (0, 1), "vlohd").0, "d");
        assert_eq!(run("a\nb\nc", (0, 0), "VjJ").0, "a b\nc");
        assert_eq!(run("foo bar", (0, 0), "vecx<Esc>").0, "x bar");
    }

    #[test]
    fn text_objects() {
        assert_eq!(run("foo bar baz", (0, 5), "diw").0, "foo  baz");
        assert_eq!(run("foo bar baz", (0, 5), "daw").0, "foo baz");
        assert_eq!(run("f(a, (b), c)", (0, 3), "di(").0, "f()");
        assert_eq!(run("f(a, (b), c)", (0, 6), "da(").0, "f(a, , c)");
        assert_eq!(run("say \"hi there\" now", (0, 6), "ci\"yo<Esc>").0, "say \"yo\" now");
        assert_eq!(run("x = \"\"", (0, 0), "ci\"a<Esc>").0, "x = \"a\"");
        assert_eq!(run("fn f() {\n    a;\n    b;\n}", (1, 4), "di{").0, "fn f() {\n}");
        assert_eq!(run("[1, 2]", (0, 1), "yi[P").0, "[1, 21, 2]");
        assert_eq!(run("foo bar", (0, 5), "viwd").0, "foo ");
    }

    #[test]
    fn plain_editing() {
        assert_eq!(plain("ac", (0, 1), "b").0, "abc");
        assert_eq!(plain("abc", (0, 0), "<S-Right><S-Right>x").0, "xc");
        assert_eq!(plain("abc", (0, 3), "<BS>").0, "ab");
        assert_eq!(plain("ab", (0, 2), "<CR>c").0, "ab\nc");
        assert_eq!(plain("a", (0, 1), "bcd efg<C-z>").0, "abcd ");
        assert_eq!(plain("a", (0, 1), "bcd<C-z>").0, "a");
        // Vim keys are just text here
        assert_eq!(plain("", (0, 0), "dd").0, "dd");
    }

    #[test]
    fn yank_goes_to_clipboard_and_paste_inserts() {
        let mut b = buf("hello world");
        let mut vim = Vim::default();
        let mut cur = Cursor::default();
        for k in "yiw".chars() {
            vim.feed(Key::Char(k), &mut b, &mut cur, 10);
        }
        assert_eq!(vim.take_yank().as_deref(), Some("hello"));
        vim.feed(Key::Char('i'), &mut b, &mut cur, 10);
        vim.paste("a\nb", &mut b, &mut cur);
        assert_eq!(b.lines, ["a", "bhello world"]);
        assert_eq!((cur.line, cur.col), (1, 1));
    }
}
