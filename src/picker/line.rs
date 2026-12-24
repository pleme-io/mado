use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Motion {
    Left,
    Right,
    WordNext,
    WordPrev,
    WordEnd,
    BigNext,
    BigPrev,
    BigEnd,
    ForwardWord,
    BackwardWord,
    Start,
    FirstNonBlank,
    End,
    Find { to: char, till: bool, back: bool },
}

impl Motion {
    #[must_use]
    pub fn inclusive(self) -> bool {
        matches!(
            self,
            Self::WordEnd | Self::BigEnd | Self::End | Self::Find { back: false, .. }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Object {
    Word,
    AWord,
    BigWord,
    ABigWord,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Span {
    To(Motion),
    Object(Object),
    Line,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Entry {
    Before,
    After,
    FirstNonBlank,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Edit {
    Move(Motion),
    Delete(Span),
    Change(Span),
    Copy(Span),
    Replace(char),
    Enter(Entry),
    Put { after: bool },
    Undo,
    Redo,
    Kill(Motion),
    Erase(Motion),
    Yank,
    Transpose,
    Rub,
    Forward,
}

impl Edit {
    #[must_use]
    pub fn enters_insert(self) -> bool {
        matches!(self, Self::Change(_) | Self::Enter(_))
    }

    #[must_use]
    pub fn is_change(self) -> bool {
        !matches!(
            self,
            Self::Move(_) | Self::Copy(_) | Self::Undo | Self::Redo
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Blank,
    Word,
    Punct,
}

fn class(c: char, big: bool) -> Class {
    if c.is_whitespace() {
        Class::Blank
    } else if big || c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Punct
    }
}

fn next_start(cs: &[char], at: usize, big: bool) -> usize {
    let n = cs.len();
    if at >= n {
        return n;
    }
    let mut j = at;
    let k = class(cs[j], big);
    if k != Class::Blank {
        while j < n && class(cs[j], big) == k {
            j += 1;
        }
    }
    while j < n && class(cs[j], big) == Class::Blank {
        j += 1;
    }
    j
}

fn prev_start(cs: &[char], at: usize, big: bool) -> usize {
    let mut j = at.min(cs.len());
    if j == 0 {
        return 0;
    }
    j -= 1;
    while j > 0 && class(cs[j], big) == Class::Blank {
        j -= 1;
    }
    let k = class(cs[j], big);
    while j > 0 && class(cs[j - 1], big) == k {
        j -= 1;
    }
    j
}

fn end_of(cs: &[char], at: usize, big: bool) -> usize {
    let n = cs.len();
    if n == 0 {
        return 0;
    }
    let mut j = at + 1;
    while j < n && class(cs[j], big) == Class::Blank {
        j += 1;
    }
    if j >= n {
        return n - 1;
    }
    let k = class(cs[j], big);
    while j + 1 < n && class(cs[j + 1], big) == k {
        j += 1;
    }
    j
}

fn alnum(c: char) -> bool {
    c.is_alphanumeric()
}

fn forward_word(cs: &[char], at: usize) -> usize {
    let n = cs.len();
    let mut j = at.min(n);
    while j < n && !alnum(cs[j]) {
        j += 1;
    }
    while j < n && alnum(cs[j]) {
        j += 1;
    }
    j
}

fn backward_word(cs: &[char], at: usize) -> usize {
    let mut j = at.min(cs.len());
    while j > 0 && !alnum(cs[j - 1]) {
        j -= 1;
    }
    while j > 0 && alnum(cs[j - 1]) {
        j -= 1;
    }
    j
}

fn find_char(
    cs: &[char],
    at: usize,
    count: usize,
    to: char,
    till: bool,
    back: bool,
) -> Option<usize> {
    let nth = count.max(1) - 1;
    if back {
        let hit = (0..at.min(cs.len()))
            .rev()
            .filter(|&i| cs[i] == to)
            .nth(nth)?;
        Some(if till { hit + 1 } else { hit })
    } else {
        let hit = (at + 1..cs.len()).filter(|&i| cs[i] == to).nth(nth)?;
        Some(if till { hit - 1 } else { hit })
    }
}

fn first_non_blank(cs: &[char]) -> usize {
    cs.iter().position(|c| !c.is_whitespace()).unwrap_or(0)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    pub cursor: usize,
}

impl Line {
    #[must_use]
    pub fn new(text: &str, cursor: usize) -> Self {
        let mut line = Self {
            text: text.to_owned(),
            cursor,
        };
        line.cursor = line.cursor.min(line.len());
        line
    }

    #[must_use]
    pub fn at_end(text: &str) -> Self {
        Self::new(text, usize::MAX)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.text.chars().count()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    fn chars(&self) -> Vec<char> {
        self.text.chars().collect()
    }

    fn set(&mut self, cs: &[char]) {
        self.text = cs.iter().collect();
    }

    pub fn normalize(&mut self) {
        self.cursor = self.cursor.min(self.len().saturating_sub(1));
    }

    #[must_use]
    pub fn target(&self, motion: Motion, count: usize, normal: bool) -> usize {
        let cs = self.chars();
        let n = cs.len();
        let count = count.max(1);
        let mut at = self.cursor.min(n);
        if let Motion::Find { to, till, back } = motion {
            return find_char(&cs, at, count, to, till, back).unwrap_or(at);
        }
        for _ in 0..count {
            at = match motion {
                Motion::Left => at.saturating_sub(1),
                Motion::Right => (at + 1).min(n),
                Motion::WordNext => next_start(&cs, at, false),
                Motion::BigNext => next_start(&cs, at, true),
                Motion::WordPrev => prev_start(&cs, at, false),
                Motion::BigPrev => prev_start(&cs, at, true),
                Motion::WordEnd => end_of(&cs, at, false),
                Motion::BigEnd => end_of(&cs, at, true),
                Motion::ForwardWord => forward_word(&cs, at),
                Motion::BackwardWord => backward_word(&cs, at),
                Motion::Start => 0,
                Motion::FirstNonBlank => first_non_blank(&cs),
                Motion::End => {
                    if normal {
                        n.saturating_sub(1)
                    } else {
                        n
                    }
                }
                Motion::Find { .. } => at,
            };
        }
        at
    }

    #[must_use]
    pub fn span(&self, span: Span, count: usize, change: bool) -> Range<usize> {
        let cs = self.chars();
        let n = cs.len();
        let at = self.cursor.min(n);
        match span {
            Span::Line => 0..n,
            Span::Object(object) => object_range(&cs, at, object),
            Span::To(motion) => {
                let on_word = cs.get(at).is_some_and(|c| !c.is_whitespace());
                let motion = match motion {
                    Motion::WordNext if change && on_word => Motion::WordEnd,
                    Motion::BigNext if change && on_word => Motion::BigEnd,
                    m => m,
                };
                if n == 0 {
                    return 0..0;
                }
                if let Motion::Find { to, till, back } = motion
                    && find_char(&cs, at, count, to, till, back).is_none()
                {
                    return at..at;
                }
                let to = self.target(motion, count, true);
                if motion.inclusive() {
                    if motion == Motion::End {
                        at..n
                    } else {
                        at.min(to)..(at.max(to) + 1).min(n)
                    }
                } else {
                    at.min(to)..at.max(to)
                }
            }
        }
    }

    fn cut(&mut self, range: Range<usize>) -> String {
        let mut cs = self.chars();
        let range = range.start.min(cs.len())..range.end.min(cs.len());
        let gone: String = cs.drain(range.clone()).collect();
        self.set(&cs);
        self.cursor = range.start;
        gone
    }

    fn insert(&mut self, text: &str) {
        let mut cs = self.chars();
        let at = self.cursor.min(cs.len());
        let add: Vec<char> = text.chars().collect();
        let len = add.len();
        cs.splice(at..at, add);
        self.set(&cs);
        self.cursor = at + len;
    }

    pub fn type_text(&mut self, text: &str) {
        self.insert(text);
    }

    pub fn apply(&mut self, edit: Edit, count: usize, normal: bool, register: &mut String) {
        let count = count.max(1);
        let n = self.len();
        match edit {
            Edit::Move(motion) => {
                self.cursor = self.target(motion, count, normal);
            }
            Edit::Delete(span) | Edit::Change(span) => {
                let change = matches!(edit, Edit::Change(_));
                let range = self.span(span, count, change);
                if !range.is_empty() {
                    *register = self.cut(range);
                } else if change {
                    self.cursor = range.start;
                }
            }
            Edit::Copy(span) => {
                let range = self.span(span, count, false);
                if !range.is_empty() {
                    *register = self.chars()[range.clone()].iter().collect();
                    self.cursor = range.start;
                }
            }
            Edit::Replace(c) => {
                let at = self.cursor;
                if at + count <= n {
                    let mut cs = self.chars();
                    for slot in &mut cs[at..at + count] {
                        *slot = c;
                    }
                    self.set(&cs);
                    self.cursor = at + count - 1;
                }
            }
            Edit::Enter(entry) => {
                self.cursor = match entry {
                    Entry::Before => self.cursor.min(n),
                    Entry::After => (self.cursor + 1).min(n),
                    Entry::FirstNonBlank => first_non_blank(&self.chars()),
                    Entry::End => n,
                };
            }
            Edit::Put { after } => {
                if register.is_empty() {
                    return;
                }
                if after && n > 0 {
                    self.cursor = (self.cursor + 1).min(n);
                }
                let text = register.repeat(count);
                self.insert(&text);
                if normal {
                    self.cursor = self.cursor.saturating_sub(1);
                }
            }
            Edit::Kill(motion) | Edit::Erase(motion) => {
                let to = self.target(motion, 1, false);
                let at = self.cursor.min(n);
                let range = at.min(to)..at.max(to);
                if !range.is_empty() {
                    let gone = self.cut(range);
                    if matches!(edit, Edit::Kill(_)) {
                        *register = gone;
                    }
                }
            }
            Edit::Yank => {
                if !register.is_empty() {
                    let text = register.clone();
                    self.insert(&text);
                }
            }
            Edit::Transpose => {
                if n < 2 || self.cursor == 0 {
                    return;
                }
                let mut cs = self.chars();
                let at = self.cursor.min(n);
                let (a, b) = if at >= n {
                    (n - 2, n - 1)
                } else {
                    (at - 1, at)
                };
                cs.swap(a, b);
                self.set(&cs);
                self.cursor = (b + 1).min(n);
            }
            Edit::Rub => {
                for _ in 0..count {
                    if self.cursor == 0 {
                        break;
                    }
                    let at = self.cursor;
                    self.cut(at - 1..at);
                }
            }
            Edit::Forward => {
                let at = self.cursor;
                if at < n {
                    self.cut(at..(at + count).min(n));
                }
            }
            Edit::Undo | Edit::Redo => {}
        }
        if normal {
            self.normalize();
        }
    }
}

fn object_range(cs: &[char], at: usize, object: Object) -> Range<usize> {
    let n = cs.len();
    if n == 0 {
        return 0..0;
    }
    let at = at.min(n - 1);
    let big = matches!(object, Object::BigWord | Object::ABigWord);
    let k = class(cs[at], big);
    let mut start = at;
    while start > 0 && class(cs[start - 1], big) == k {
        start -= 1;
    }
    let mut end = at + 1;
    while end < n && class(cs[end], big) == k {
        end += 1;
    }
    if matches!(object, Object::Word | Object::BigWord) {
        return start..end;
    }
    if k == Class::Blank {
        if end < n {
            let k2 = class(cs[end], big);
            while end < n && class(cs[end], big) == k2 {
                end += 1;
            }
        }
        return start..end;
    }
    let trailing = end;
    while end < n && class(cs[end], big) == Class::Blank {
        end += 1;
    }
    if end > trailing {
        return start..end;
    }
    while start > 0 && class(cs[start - 1], big) == Class::Blank {
        start -= 1;
    }
    start..end
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct History {
    undo: Vec<Line>,
    redo: Vec<Line>,
    open: bool,
}

impl History {
    pub fn record(&mut self, before: &Line) {
        self.undo.push(before.clone());
        self.redo.clear();
    }

    pub fn begin_insert(&mut self, before: &Line) {
        if !self.open {
            self.record(before);
            self.open = true;
        }
    }

    pub fn end_insert(&mut self, now: &Line) {
        if self.open && self.undo.last().is_some_and(|l| l.text == now.text) {
            self.undo.pop();
        }
        self.open = false;
    }

    pub fn undo(&mut self, now: &Line) -> Option<Line> {
        let back = self.undo.pop()?;
        self.redo.push(now.clone());
        Some(back)
    }

    pub fn redo(&mut self, now: &Line) -> Option<Line> {
        let next = self.redo.pop()?;
        self.undo.push(now.clone());
        Some(next)
    }

    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaretShape {
    Bar,
    Block,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caret {
    pub at: usize,
    pub shape: CaretShape,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Carets {
    pub filter: Option<usize>,
    pub rename: Option<usize>,
    pub name: Option<usize>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str, cursor: usize, edit: Edit, count: usize, normal: bool) -> (String, usize) {
        let mut line = Line::new(text, cursor);
        let mut reg = String::new();
        line.apply(edit, count, normal, &mut reg);
        (line.text, line.cursor)
    }

    fn mv(text: &str, cursor: usize, m: Motion) -> usize {
        Line::new(text, cursor).target(m, 1, true)
    }

    #[test]
    fn word_motions_follow_vim_on_one_line() {
        let t = "foo.bar  baz-qux";
        assert_eq!(mv(t, 0, Motion::WordNext), 3);
        assert_eq!(mv(t, 3, Motion::WordNext), 4);
        assert_eq!(mv(t, 4, Motion::WordNext), 9);
        assert_eq!(mv(t, 0, Motion::BigNext), 9);
        assert_eq!(mv(t, 9, Motion::WordPrev), 4);
        assert_eq!(mv(t, 9, Motion::BigPrev), 0);
        assert_eq!(mv(t, 0, Motion::WordEnd), 2);
        assert_eq!(mv(t, 2, Motion::WordEnd), 3);
        assert_eq!(mv(t, 0, Motion::BigEnd), 6);
        assert_eq!(mv(t, 12, Motion::End), 15);
        assert_eq!(mv("  x", 2, Motion::FirstNonBlank), 2);
        assert_eq!(mv(t, 5, Motion::Start), 0);
        assert_eq!(
            mv(t, 13, Motion::WordNext),
            16,
            "past the last word is the end"
        );
        assert_eq!(
            Line::new("ab cd", 0).target(Motion::WordNext, 2, true),
            5,
            "a count repeats the motion"
        );
    }

    #[test]
    fn readline_words_are_alphanumeric_runs() {
        let l = Line::at_end("git push --force");
        assert_eq!(l.target(Motion::BackwardWord, 1, false), 11);
        assert_eq!(
            Line::new("git push", 0).target(Motion::ForwardWord, 1, false),
            3
        );
        assert_eq!(
            Line::new("git push", 3).target(Motion::ForwardWord, 1, false),
            8
        );
    }

    #[test]
    fn h_and_l_stay_on_the_line_in_normal_mode() {
        assert_eq!(run("abc", 0, Edit::Move(Motion::Left), 1, true).1, 0);
        assert_eq!(run("abc", 2, Edit::Move(Motion::Right), 1, true).1, 2);
        assert_eq!(run("abc", 2, Edit::Move(Motion::Right), 1, false).1, 3);
        assert_eq!(run("abc", 0, Edit::Move(Motion::End), 1, true).1, 2);
    }

    #[test]
    fn delete_operators_cut_the_vim_range() {
        let t = "alpha beta gamma";
        assert_eq!(
            run(t, 6, Edit::Delete(Span::To(Motion::WordNext)), 1, true),
            ("alpha gamma".into(), 6)
        );
        assert_eq!(
            run(t, 6, Edit::Delete(Span::To(Motion::WordEnd)), 1, true),
            ("alpha  gamma".into(), 6)
        );
        assert_eq!(
            run(t, 6, Edit::Delete(Span::To(Motion::WordPrev)), 1, true),
            ("beta gamma".into(), 0)
        );
        assert_eq!(
            run(t, 6, Edit::Delete(Span::To(Motion::End)), 1, true),
            ("alpha ".into(), 5)
        );
        assert_eq!(
            run(t, 6, Edit::Delete(Span::To(Motion::Start)), 1, true),
            ("beta gamma".into(), 0)
        );
        assert_eq!(
            run(t, 7, Edit::Delete(Span::Object(Object::Word)), 1, true),
            ("alpha  gamma".into(), 6)
        );
        assert_eq!(
            run(t, 7, Edit::Delete(Span::Object(Object::AWord)), 1, true),
            ("alpha gamma".into(), 6)
        );
        assert_eq!(
            run(t, 12, Edit::Delete(Span::Object(Object::AWord)), 1, true),
            ("alpha beta".into(), 9),
            "aw on the last word takes the space before it"
        );
        assert_eq!(
            run(t, 3, Edit::Delete(Span::Line), 1, true),
            (String::new(), 0)
        );
        assert_eq!(
            run(t, 0, Edit::Delete(Span::To(Motion::WordNext)), 2, true),
            ("gamma".into(), 0),
            "2dw"
        );
        assert_eq!(
            run(t, 14, Edit::Delete(Span::To(Motion::WordNext)), 1, true),
            ("alpha beta gam".into(), 13),
            "dw on the last word stops at the end"
        );
    }

    #[test]
    fn x_and_capital_x_take_counts() {
        assert_eq!(
            run("abcdef", 1, Edit::Delete(Span::To(Motion::Right)), 3, true),
            ("aef".into(), 1)
        );
        assert_eq!(
            run("abcdef", 3, Edit::Delete(Span::To(Motion::Left)), 2, true),
            ("adef".into(), 1)
        );
        assert_eq!(
            run("ab", 1, Edit::Delete(Span::To(Motion::Right)), 5, true),
            ("a".into(), 0)
        );
        assert_eq!(
            run("", 0, Edit::Delete(Span::To(Motion::Right)), 1, true),
            (String::new(), 0)
        );
    }

    #[test]
    fn cw_acts_like_ce_on_a_word_and_change_keeps_the_cursor_at_the_cut() {
        assert_eq!(
            run(
                "alpha beta",
                0,
                Edit::Change(Span::To(Motion::WordNext)),
                1,
                false
            ),
            (" beta".into(), 0)
        );
        assert_eq!(
            run(
                "alpha beta",
                6,
                Edit::Change(Span::To(Motion::WordPrev)),
                1,
                false
            ),
            ("beta".into(), 0)
        );
        assert_eq!(
            run(
                "alpha beta",
                7,
                Edit::Change(Span::Object(Object::Word)),
                1,
                false
            ),
            ("alpha ".into(), 6)
        );
        assert_eq!(
            run("alpha beta", 3, Edit::Change(Span::Line), 1, false),
            (String::new(), 0)
        );
        assert_eq!(
            run(
                "alpha beta",
                3,
                Edit::Change(Span::To(Motion::End)),
                1,
                false
            ),
            ("alp".into(), 3)
        );
    }

    #[test]
    fn replace_entry_and_put_follow_vim() {
        assert_eq!(
            run("abc", 1, Edit::Replace('x'), 1, true),
            ("axc".into(), 1)
        );
        assert_eq!(
            run("abc", 0, Edit::Replace('x'), 2, true),
            ("xxc".into(), 1)
        );
        assert_eq!(
            run("abc", 2, Edit::Replace('x'), 2, true),
            ("abc".into(), 2)
        );
        assert_eq!(run("abc", 1, Edit::Enter(Entry::After), 1, false).1, 2);
        assert_eq!(run("abc", 1, Edit::Enter(Entry::End), 1, false).1, 3);
        assert_eq!(
            run("  abc", 4, Edit::Enter(Entry::FirstNonBlank), 1, false).1,
            2
        );
        let mut line = Line::new("alpha beta", 0);
        let mut reg = String::new();
        line.apply(Edit::Delete(Span::To(Motion::WordNext)), 1, true, &mut reg);
        assert_eq!(reg, "alpha ");
        line.apply(Edit::Move(Motion::End), 1, true, &mut reg);
        line.apply(Edit::Put { after: true }, 1, true, &mut reg);
        assert_eq!((line.text.as_str(), line.cursor), ("betaalpha ", 9));
        line.apply(Edit::Move(Motion::Start), 1, true, &mut reg);
        line.apply(Edit::Put { after: false }, 1, true, &mut reg);
        assert_eq!(line.text, "alpha betaalpha ");
    }

    #[test]
    fn readline_kills_yank_and_transpose() {
        let mut reg = String::new();
        let mut line = Line::new("alpha beta", 3);
        line.apply(Edit::Kill(Motion::End), 1, false, &mut reg);
        assert_eq!(
            (line.text.as_str(), line.cursor, reg.as_str()),
            ("alp", 3, "ha beta")
        );
        line.apply(Edit::Yank, 1, false, &mut reg);
        assert_eq!((line.text.as_str(), line.cursor), ("alpha beta", 10));
        line.apply(Edit::Kill(Motion::BigPrev), 1, false, &mut reg);
        assert_eq!((line.text.as_str(), reg.as_str()), ("alpha ", "beta"));
        line.apply(Edit::Kill(Motion::Start), 1, false, &mut reg);
        assert_eq!((line.text.as_str(), line.cursor), ("", 0));
        let mut t = Line::new("abc", 1);
        t.apply(Edit::Transpose, 1, false, &mut reg);
        assert_eq!((t.text.as_str(), t.cursor), ("bac", 2));
        let mut t = Line::at_end("abc");
        t.apply(Edit::Transpose, 1, false, &mut reg);
        assert_eq!((t.text.as_str(), t.cursor), ("acb", 3));
        let mut t = Line::new("abc", 1);
        t.apply(Edit::Rub, 1, false, &mut reg);
        assert_eq!((t.text.as_str(), t.cursor), ("bc", 0));
        t.apply(Edit::Forward, 1, false, &mut reg);
        assert_eq!((t.text.as_str(), t.cursor), ("c", 0));
    }

    #[test]
    fn typing_inserts_at_the_cursor() {
        let mut line = Line::new("ac", 1);
        line.type_text("b");
        assert_eq!((line.text.as_str(), line.cursor), ("abc", 2));
        let mut line = Line::new("\u{1f30a}x", 1);
        line.type_text("y");
        assert_eq!(line.text, "\u{1f30a}yx");
    }

    #[test]
    fn history_undoes_and_redoes_and_an_insert_is_one_step() {
        let mut h = History::default();
        let start = Line::at_end("abc");
        h.begin_insert(&start);
        let mid = Line::at_end("abcdef");
        h.end_insert(&mid);
        h.record(&mid);
        let end = Line::new("abc", 2);
        assert_eq!(h.undo(&end).map(|l| l.text), Some("abcdef".into()));
        assert_eq!(h.undo(&mid).map(|l| l.text), Some("abc".into()));
        assert_eq!(h.undo(&start), None);
        assert_eq!(h.redo(&start).map(|l| l.text), Some("abcdef".into()));
        let mut quiet = History::default();
        quiet.begin_insert(&start);
        quiet.end_insert(&start);
        assert_eq!(quiet.undo(&start), None, "an empty insert leaves no step");
    }

    #[test]
    fn find_motions_stop_on_or_before_the_character_and_miss_quietly() {
        let f = |to, till, back| Motion::Find { to, till, back };
        let t = "a-b-c";
        assert_eq!(mv(t, 0, f('-', false, false)), 1);
        assert_eq!(mv(t, 0, f('c', true, false)), 3);
        assert_eq!(mv(t, 4, f('-', false, true)), 3);
        assert_eq!(mv(t, 4, f('a', true, true)), 1);
        assert_eq!(Line::new(t, 0).target(f('-', false, false), 2, true), 3);
        assert_eq!(mv(t, 2, f('z', false, false)), 2);
        let del = |at, m| run(t, at, Edit::Delete(Span::To(m)), 1, true).0;
        assert_eq!(del(0, f('b', false, false)), "-c");
        assert_eq!(del(0, f('b', true, false)), "b-c");
        assert_eq!(del(4, f('-', false, true)), "a-bc");
        assert_eq!(del(0, f('z', false, false)), t);
    }

    #[test]
    fn a_copy_fills_the_register_and_changes_nothing() {
        let mut line = Line::new("alpha beta", 6);
        let mut reg = String::new();
        line.apply(Edit::Copy(Span::Object(Object::Word)), 1, true, &mut reg);
        assert_eq!((line.text.as_str(), reg.as_str()), ("alpha beta", "beta"));
    }
}
