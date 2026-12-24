use madori::event::{KeyCode, Modifiers};

use crate::config::{PickerHelp, PickerInsertKeys, PickerNormalKeys, PickerRenameEscape};
use crate::picker::line::{Edit, Entry, Motion, Object, Span};
use crate::picker::maps::{self, Map};
pub use crate::picker::search::{Direction, Search};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Insert,
    Normal,
    Search,
    Rename,
}

impl Mode {
    pub const ALL: [Self; 4] = [Self::Insert, Self::Normal, Self::Search, Self::Rename];

    #[must_use]
    pub fn tag(self) -> &'static str {
        match self {
            Self::Insert => "INSERT",
            Self::Normal => "NORMAL",
            Self::Search => "SEARCH",
            Self::Rename => "RENAME",
        }
    }

    #[must_use]
    pub fn types(self) -> bool {
        !matches!(self, Self::Normal)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    Session,
    Dir,
    Recovery,
}

impl Surface {
    pub const ALL: [Self; 3] = [Self::Session, Self::Dir, Self::Recovery];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Keymap {
    pub insert: PickerInsertKeys,
    pub normal: PickerNormalKeys,
    pub rename_escape: PickerRenameEscape,
    pub help: PickerHelp,
    pub maps: &'static [Map],
}

impl Keymap {
    #[must_use]
    pub fn of(config: &crate::config::PickerConfig) -> Self {
        Self::resolve(config).0
    }

    #[must_use]
    pub fn resolve(config: &crate::config::PickerConfig) -> (Self, Vec<String>) {
        let base = Self {
            insert: config.insert_keys,
            normal: config.normal_keys,
            rename_escape: config.rename_escape,
            help: config.help,
            maps: &[],
        };
        let (maps, refused) = maps::resolve(&config.bindings, base);
        (Self { maps, ..base }, refused)
    }

    #[must_use]
    pub fn edits_names(self, surface: Surface) -> bool {
        surface == Surface::Session && self.normal == PickerNormalKeys::Vim
    }

    #[must_use]
    pub fn all() -> Vec<Self> {
        let mut out = Vec::new();
        for insert in [
            PickerInsertKeys::Vim,
            PickerInsertKeys::Readline,
            PickerInsertKeys::Motion,
        ] {
            for normal in [
                PickerNormalKeys::Vim,
                PickerNormalKeys::Line,
                PickerNormalKeys::List,
            ] {
                out.push(Self {
                    insert,
                    normal,
                    ..Self::default()
                });
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verb {
    Down,
    Up,
    First,
    Last,
    Row(usize),
    HalfDown,
    HalfUp,
    PageDown,
    PageUp,
    Accept,
    Close,
    Normal,
    Discard,
    New,
    Delete,
    Rename,
    Reattach,
    Yank,
    Mark(char),
    Jump(char),
    Edit(Edit),
    Push(String),
    Filter,
    SearchOpen(Direction),
    SearchEdit,
    SearchConfirm,
    SearchCancel,
    NextMatch,
    PrevMatch,
    SearchName(Direction),
}

impl Verb {
    #[must_use]
    pub fn is_change(&self) -> bool {
        match self {
            Self::Delete | Self::Rename => true,
            Self::Edit(e) => e.is_change(),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Change,
    Delete,
    Yank,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Down,
    Up,
    First,
    Last,
    HalfDown,
    HalfUp,
    PageDown,
    PageUp,
    Accept,
    Close,
    Normal,
    Discard,
    New,
    Delete,
    Rename,
    Reattach,
    Yank,
    Repeat,
    Mark,
    Jump,
    Edit(Edit),
    Replace,
    Find { till: bool, back: bool },
    Filter,
    Operator(Op),
    Backspace,
    Search,
    SearchBack,
    Next,
    Prev,
    Star,
    Hash,
    Confirm,
    Cancel,
    Older,
    Newer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Arg {
    #[default]
    None,
    Char(char),
    Span(Span),
}

impl Kind {
    #[must_use]
    pub fn rank(self) -> u8 {
        match self {
            Self::Down | Self::Up => 0,
            Self::Accept | Self::Confirm => 1,
            Self::Normal | Self::Discard | Self::Cancel => 2,
            Self::Edit(Edit::Enter(_)) => 3,
            Self::Edit(Edit::Undo | Edit::Redo) => 5,
            Self::Delete => 6,
            Self::New => 7,
            Self::Filter => 8,
            Self::Search | Self::SearchBack => 9,
            Self::Close => 10,
            Self::Next | Self::Prev => 11,
            Self::Edit(Edit::Move(_)) | Self::Find { .. } => 12,
            Self::Edit(Edit::Put { .. } | Edit::Yank | Edit::Copy(_))
            | Self::Operator(Op::Yank) => 19,
            Self::Edit(_) | Self::Replace | Self::Operator(_) | Self::Backspace => 4,
            Self::First | Self::Last | Self::Older | Self::Newer => 13,
            Self::HalfDown | Self::HalfUp => 14,
            Self::PageDown | Self::PageUp => 15,
            Self::Star | Self::Hash => 16,
            Self::Rename => 17,
            Self::Yank => 18,
            Self::Repeat => 20,
            Self::Reattach => 21,
            Self::Mark => 22,
            Self::Jump => 23,
        }
    }

    #[must_use]
    pub fn glyph(self) -> &'static str {
        match self {
            Self::Down | Self::Up => "\u{2195}",
            Self::First | Self::Last => "\u{21a5}\u{21a7}",
            Self::HalfDown | Self::HalfUp => "\u{bd}",
            Self::PageDown | Self::PageUp => "\u{21de}\u{21df}",
            Self::Accept => "\u{2192}",
            Self::Close => "\u{2715}",
            Self::Edit(Edit::Enter(_)) => crate::picker::card::INSERT.symbol,
            Self::Normal => crate::picker::card::NORMAL.symbol,
            Self::Discard => "\u{2715}",
            Self::New => "\u{2295}",
            Self::Delete => "\u{2326}",
            Self::Rename => "\u{2254}",
            Self::Reattach => "\u{2299}",
            Self::Yank | Self::Operator(Op::Yank) => "\u{22a1}",
            Self::Filter => crate::picker::card::PROMPT,
            Self::Repeat => "\u{21aa}",
            Self::Mark => "\u{25c8}",
            Self::Jump => "\u{2197}",
            Self::Edit(Edit::Move(_)) | Self::Find { .. } => "\u{f246}",
            Self::Edit(Edit::Undo | Edit::Redo) => "\u{f0e2}",
            Self::Edit(Edit::Put { .. } | Edit::Yank) => "\u{f0ea}",
            Self::Edit(Edit::Kill(_) | Edit::Erase(_) | Edit::Rub | Edit::Forward)
            | Self::Backspace => "\u{232b}",
            Self::Edit(_) | Self::Replace | Self::Operator(_) => "\u{f040}",
            Self::Search | Self::SearchBack => "\u{f002}",
            Self::Next | Self::Prev => "\u{f0dc}",
            Self::Star | Self::Hash => "\u{f002}",
            Self::Confirm => "\u{2713}",
            Self::Cancel => "\u{2715}",
            Self::Older | Self::Newer => "\u{f1da}",
        }
    }

    fn verb(self, arg: Arg) -> Verb {
        let letter = match arg {
            Arg::Char(c) => c,
            _ => 'a',
        };
        match self {
            Self::Down => Verb::Down,
            Self::Up => Verb::Up,
            Self::First => Verb::First,
            Self::Last => Verb::Last,
            Self::HalfDown => Verb::HalfDown,
            Self::HalfUp => Verb::HalfUp,
            Self::PageDown => Verb::PageDown,
            Self::PageUp => Verb::PageUp,
            Self::Accept => Verb::Accept,
            Self::Close => Verb::Close,
            Self::Normal => Verb::Normal,
            Self::Discard => Verb::Discard,
            Self::New => Verb::New,
            Self::Delete => Verb::Delete,
            Self::Rename => Verb::Rename,
            Self::Reattach => Verb::Reattach,
            Self::Yank => Verb::Yank,
            Self::Repeat => Verb::Close,
            Self::Mark => Verb::Mark(letter),
            Self::Jump => Verb::Jump(letter),
            Self::Edit(e) => Verb::Edit(e),
            Self::Replace => Verb::Edit(Edit::Replace(letter)),
            Self::Find { till, back } => Verb::Edit(Edit::Move(Motion::Find {
                to: letter,
                till,
                back,
            })),
            Self::Filter => Verb::Filter,
            Self::Operator(op) => {
                let span = match arg {
                    Arg::Span(s) => s,
                    _ => Span::To(Motion::WordNext),
                };
                match op {
                    Op::Change => Verb::Edit(Edit::Change(span)),
                    Op::Delete => Verb::Edit(Edit::Delete(span)),
                    Op::Yank => Verb::Edit(Edit::Copy(span)),
                }
            }
            Self::Backspace => Verb::Edit(Edit::Rub),
            Self::Search => Verb::SearchOpen(Direction::Forward),
            Self::SearchBack => Verb::SearchOpen(Direction::Backward),
            Self::Next => Verb::NextMatch,
            Self::Prev => Verb::PrevMatch,
            Self::Star => Verb::SearchName(Direction::Forward),
            Self::Hash => Verb::SearchName(Direction::Backward),
            Self::Confirm => Verb::SearchConfirm,
            Self::Cancel => Verb::SearchCancel,
            Self::Older | Self::Newer => Verb::SearchEdit,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    All,
    Session,
    Dir,
    Line,
}

impl Scope {
    #[must_use]
    pub fn on(self, surface: Surface) -> bool {
        match self {
            Self::All => true,
            Self::Session => surface == Surface::Session,
            Self::Dir => surface == Surface::Dir,
            Self::Line => surface != Surface::Recovery,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    Always,
    VimInsert,
    Emacs,
    Readline,
    Motion,
    Vim,
    NotVim,
    EscSaves,
    EscDiscards,
    Edit,
    Line,
    List,
}

impl Variant {
    #[must_use]
    pub fn active(self, mode: Mode, keymap: Keymap) -> bool {
        use crate::config::{PickerInsertKeys as Ins, PickerNormalKeys as Nor};
        match self {
            Self::Always => true,
            Self::VimInsert => keymap.insert == Ins::Vim,
            Self::Emacs => keymap.insert != Ins::Vim,
            Self::Readline => match keymap.insert {
                Ins::Vim => false,
                Ins::Readline => true,
                Ins::Motion => mode != Mode::Insert,
            },
            Self::Motion => mode == Mode::Insert && keymap.insert == Ins::Motion,
            Self::Vim => keymap.normal == Nor::Vim,
            Self::NotVim => keymap.normal != Nor::Vim,
            Self::EscSaves => {
                keymap.normal == Nor::Vim && keymap.rename_escape == PickerRenameEscape::Save
            }
            Self::EscDiscards => {
                keymap.normal == Nor::Vim && keymap.rename_escape == PickerRenameEscape::Discard
            }
            Self::Edit => keymap.normal != Nor::List,
            Self::Line => keymap.normal == Nor::Line,
            Self::List => keymap.normal == Nor::List,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    pub modes: &'static [Mode],
    pub keys: &'static str,
    pub kind: Kind,
    pub help: &'static str,
    pub scope: Scope,
    pub when: Variant,
}

impl Binding {
    const fn session(self) -> Self {
        Self {
            scope: Scope::Session,
            ..self
        }
    }

    const fn line(self) -> Self {
        Self {
            scope: Scope::Line,
            ..self
        }
    }

    const fn dir(self) -> Self {
        Self {
            scope: Scope::Dir,
            ..self
        }
    }

    const fn when(self, when: Variant) -> Self {
        Self { when, ..self }
    }

    #[must_use]
    pub fn active(&self, mode: Mode, surface: Surface, keymap: Keymap) -> bool {
        self.modes.contains(&mode) && self.scope.on(surface) && self.when.active(mode, keymap)
    }
}

const fn row(
    modes: &'static [Mode],
    keys: &'static str,
    kind: Kind,
    help: &'static str,
) -> Binding {
    Binding {
        modes,
        keys,
        kind,
        help,
        scope: Scope::All,
        when: Variant::Always,
    }
}

const LETTER: &str = "{a-z}";
const CHAR: &str = "{c}";
const MOTION: &str = "{m}";
pub(crate) const ARGS: [&str; 3] = [LETTER, CHAR, MOTION];
pub const SPACE: &str = "<Space>";
const SHIFTED: &str = "~!@#$%^&*()_+{}|:\"<>?";

fn typed(token: &str) -> Option<&str> {
    if token == SPACE {
        Some(" ")
    } else if token.starts_with('<') {
        None
    } else {
        Some(token)
    }
}

use Kind as K;
use Mode::{Insert as I, Normal as N, Rename as R, Search as S};

const IN: &[Mode] = &[I];
const NO: &[Mode] = &[N];
const SE: &[Mode] = &[S];
const RE: &[Mode] = &[R];
const IR: &[Mode] = &[I, R];
const TYPING: &[Mode] = &[I, S, R];

const fn mv(m: Motion) -> Kind {
    K::Edit(Edit::Move(m))
}

const fn kill(m: Motion) -> Kind {
    K::Edit(Edit::Kill(m))
}

const fn find(till: bool, back: bool) -> Kind {
    K::Find { till, back }
}

const fn erase(m: Motion) -> Kind {
    K::Edit(Edit::Erase(m))
}

const fn ed(e: Edit) -> Kind {
    K::Edit(e)
}

pub const BINDINGS: &[Binding] = &[
    row(IN, "<Esc>", K::Normal, "normal"),
    row(IN, "<C-[>", K::Normal, ""),
    row(IN, "<CR>", K::Accept, "open"),
    row(IN, "<C-j>", K::Down, "move").when(Variant::Emacs),
    row(IN, "<C-k>", K::Up, "move").when(Variant::Motion),
    row(IN, "<C-n>", K::Down, "move"),
    row(IN, "<C-p>", K::Up, "move"),
    row(IN, "<Tab>", K::Down, ""),
    row(IN, "<S-Tab>", K::Up, ""),
    row(IN, "<Down>", K::Down, ""),
    row(IN, "<Up>", K::Up, ""),
    row(IN, "<C-s>", K::Close, ""),
    row(IN, "<Home>", K::First, "").when(Variant::Emacs),
    row(IN, "<End>", K::Last, "").when(Variant::Emacs),
    row(IN, "<PageDown>", K::PageDown, ""),
    row(IN, "<PageUp>", K::PageUp, ""),
    row(IN, "<C-d>", K::Delete, "")
        .session()
        .when(Variant::Motion),
    row(IN, "<C-e>", K::Rename, "")
        .session()
        .when(Variant::Motion),
    row(IN, "<C-r>", K::Reattach, "")
        .session()
        .when(Variant::Emacs),
    row(IR, "<BS>", ed(Edit::Rub), ""),
    row(IR, "<C-h>", ed(Edit::Rub), ""),
    row(TYPING, "<C-a>", mv(Motion::Start), "cursor").when(Variant::Emacs),
    row(TYPING, "<C-e>", mv(Motion::End), "cursor").when(Variant::Readline),
    row(TYPING, "<C-b>", mv(Motion::Left), "").when(Variant::Emacs),
    row(TYPING, "<C-f>", mv(Motion::Right), "").when(Variant::Emacs),
    row(TYPING, "<M-b>", mv(Motion::BackwardWord), "").when(Variant::Emacs),
    row(TYPING, "<M-f>", mv(Motion::ForwardWord), "").when(Variant::Emacs),
    row(TYPING, "<Left>", mv(Motion::Left), ""),
    row(TYPING, "<Right>", mv(Motion::Right), ""),
    row(TYPING, "<C-w>", kill(Motion::BigPrev), "kill").when(Variant::Emacs),
    row(TYPING, "<C-u>", kill(Motion::Start), "kill").when(Variant::Emacs),
    row(TYPING, "<C-u>", erase(Motion::Start), "erase").when(Variant::VimInsert),
    row(TYPING, "<C-k>", kill(Motion::End), "kill").when(Variant::Readline),
    row(TYPING, "<C-d>", ed(Edit::Forward), "").when(Variant::Readline),
    row(TYPING, "<C-y>", ed(Edit::Yank), "paste").when(Variant::Emacs),
    row(TYPING, "<C-t>", ed(Edit::Transpose), "").when(Variant::Emacs),
    row(IN, "<C-c>", K::Normal, "").when(Variant::VimInsert),
    row(TYPING, "<C-w>", erase(Motion::WordPrev), "erase").when(Variant::VimInsert),
    row(TYPING, "<Home>", mv(Motion::Start), "").when(Variant::VimInsert),
    row(TYPING, "<End>", mv(Motion::End), "").when(Variant::VimInsert),
    row(TYPING, "<C-r>\"", ed(Edit::Yank), "").when(Variant::VimInsert),
    row(SE, "<C-b>", mv(Motion::Start), "").when(Variant::VimInsert),
    row(SE, "<C-e>", mv(Motion::End), "").when(Variant::VimInsert),
    row(NO, "<Esc>", K::Close, "close"),
    row(NO, "q", K::Close, "close"),
    row(NO, "<C-[>", K::Close, ""),
    row(NO, "<C-s>", K::Close, ""),
    row(NO, "j", K::Down, "move"),
    row(NO, "k", K::Up, "move"),
    row(NO, "<Down>", K::Down, ""),
    row(NO, "<Up>", K::Up, ""),
    row(NO, "<C-n>", K::Down, ""),
    row(NO, "<C-p>", K::Up, ""),
    row(NO, "gg", K::First, "first/last"),
    row(NO, "G", K::Last, "first/last"),
    row(NO, "<Home>", K::First, "").when(Variant::NotVim),
    row(NO, "<End>", K::Last, "").when(Variant::NotVim),
    row(NO, "J", K::HalfDown, "half page").when(Variant::NotVim),
    row(NO, "K", K::HalfUp, "half page").when(Variant::NotVim),
    row(NO, "<C-d>", K::HalfDown, "half page"),
    row(NO, "<C-u>", K::HalfUp, "half page"),
    row(NO, "<Space>", K::PageDown, "page").when(Variant::NotVim),
    row(NO, "<C-f>", K::PageDown, "page"),
    row(NO, "<C-b>", K::PageUp, "page"),
    row(NO, "<PageDown>", K::PageDown, ""),
    row(NO, "<PageUp>", K::PageUp, ""),
    row(NO, "<CR>", K::Accept, "open"),
    row(NO, "/", K::Search, "search"),
    row(NO, "?", K::SearchBack, "search"),
    row(NO, "n", K::Next, "match"),
    row(NO, "N", K::Prev, "match"),
    row(NO, "*", K::Star, "name"),
    row(NO, "#", K::Hash, "name"),
    row(NO, "yy", K::Yank, "yank").session(),
    row(NO, "Y", K::Yank, "").session().when(Variant::Vim),
    row(NO, "o", K::New, "new").session().when(Variant::Vim),
    row(NO, "O", K::New, "").session().when(Variant::Vim),
    row(NO, ".", K::Repeat, "repeat").line(),
    row(NO, "m{a-z}", K::Mark, "mark").session(),
    row(NO, "'{a-z}", K::Jump, "jump").session(),
    row(NO, "`{a-z}", K::Jump, "jump").session(),
    row(NO, "i", ed(Edit::Enter(Entry::Before)), "filter")
        .line()
        .when(Variant::Line),
    row(NO, "i", ed(Edit::Enter(Entry::Before)), "insert")
        .line()
        .when(Variant::Vim),
    row(NO, "a", ed(Edit::Enter(Entry::After)), "filter")
        .line()
        .when(Variant::Line),
    row(NO, "a", ed(Edit::Enter(Entry::After)), "insert")
        .line()
        .when(Variant::Vim),
    row(NO, "I", ed(Edit::Enter(Entry::FirstNonBlank)), "filter")
        .line()
        .when(Variant::Line),
    row(NO, "I", ed(Edit::Enter(Entry::FirstNonBlank)), "insert")
        .line()
        .when(Variant::Vim),
    row(NO, "A", ed(Edit::Enter(Entry::End)), "filter")
        .line()
        .when(Variant::Line),
    row(NO, "A", ed(Edit::Enter(Entry::End)), "insert")
        .line()
        .when(Variant::Vim),
    row(NO, "h", mv(Motion::Left), "cursor")
        .line()
        .when(Variant::Edit),
    row(NO, "l", mv(Motion::Right), "cursor")
        .line()
        .when(Variant::Edit),
    row(NO, "<Left>", mv(Motion::Left), "")
        .line()
        .when(Variant::Edit),
    row(NO, "<Right>", mv(Motion::Right), "")
        .line()
        .when(Variant::Edit),
    row(NO, "w", mv(Motion::WordNext), "cursor")
        .line()
        .when(Variant::Edit),
    row(NO, "b", mv(Motion::WordPrev), "cursor")
        .line()
        .when(Variant::Edit),
    row(NO, "e", mv(Motion::WordEnd), "cursor")
        .line()
        .when(Variant::Edit),
    row(NO, "W", mv(Motion::BigNext), "")
        .line()
        .when(Variant::Edit),
    row(NO, "B", mv(Motion::BigPrev), "")
        .line()
        .when(Variant::Edit),
    row(NO, "E", mv(Motion::BigEnd), "")
        .line()
        .when(Variant::Edit),
    row(NO, "0", mv(Motion::Start), "cursor")
        .line()
        .when(Variant::Edit),
    row(NO, "^", mv(Motion::FirstNonBlank), "")
        .line()
        .when(Variant::Edit),
    row(NO, "$", mv(Motion::End), "cursor")
        .line()
        .when(Variant::Edit),
    row(NO, "x", ed(Edit::Delete(Span::To(Motion::Right))), "edit")
        .line()
        .when(Variant::Edit),
    row(NO, "X", ed(Edit::Delete(Span::To(Motion::Left))), "")
        .line()
        .when(Variant::Edit),
    row(NO, "r{c}", K::Replace, "").line().when(Variant::Edit),
    row(NO, "s", ed(Edit::Change(Span::To(Motion::Right))), "")
        .line()
        .when(Variant::Edit),
    row(NO, "S", ed(Edit::Change(Span::Line)), "")
        .line()
        .when(Variant::Edit),
    row(NO, "cc", ed(Edit::Change(Span::Line)), "")
        .line()
        .when(Variant::Edit),
    row(NO, "C", ed(Edit::Change(Span::To(Motion::End))), "")
        .line()
        .when(Variant::Edit),
    row(NO, "c{m}", K::Operator(Op::Change), "edit")
        .line()
        .when(Variant::Edit),
    row(NO, "dd", ed(Edit::Delete(Span::Line)), "")
        .line()
        .when(Variant::Line),
    row(NO, "dd", ed(Edit::Delete(Span::Line)), "")
        .dir()
        .when(Variant::Vim),
    row(NO, "dd", K::Delete, "delete")
        .session()
        .when(Variant::Vim),
    row(NO, "gi", K::Filter, "filter").line().when(Variant::Vim),
    row(NO, "y{m}", K::Operator(Op::Yank), "yank")
        .line()
        .when(Variant::Vim),
    row(NO, "f{c}", find(false, false), "")
        .line()
        .when(Variant::Vim),
    row(NO, "t{c}", find(true, false), "")
        .line()
        .when(Variant::Vim),
    row(NO, "F{c}", find(false, true), "")
        .line()
        .when(Variant::Vim),
    row(NO, "T{c}", find(true, true), "")
        .line()
        .when(Variant::Vim),
    row(NO, "<Space>", mv(Motion::Right), "")
        .line()
        .when(Variant::Vim),
    row(NO, "<BS>", mv(Motion::Left), "")
        .line()
        .when(Variant::Vim),
    row(NO, "<Home>", mv(Motion::Start), "")
        .line()
        .when(Variant::Vim),
    row(NO, "<End>", mv(Motion::End), "")
        .line()
        .when(Variant::Vim),
    row(NO, "D", ed(Edit::Delete(Span::To(Motion::End))), "")
        .line()
        .when(Variant::Edit),
    row(NO, "d{m}", K::Operator(Op::Delete), "edit")
        .line()
        .when(Variant::Edit),
    row(NO, "u", ed(Edit::Undo), "undo")
        .line()
        .when(Variant::Edit),
    row(NO, "<C-r>", ed(Edit::Redo), "undo")
        .line()
        .when(Variant::Edit),
    row(NO, "p", ed(Edit::Put { after: true }), "paste")
        .line()
        .when(Variant::Edit),
    row(NO, "P", ed(Edit::Put { after: false }), "paste")
        .line()
        .when(Variant::Edit),
    row(NO, "R", K::Rename, "rename")
        .session()
        .when(Variant::Line),
    row(NO, "gd", K::Delete, "delete")
        .session()
        .when(Variant::Line),
    row(NO, "gr", K::Reattach, "reattach")
        .session()
        .when(Variant::Edit),
    row(NO, "l", K::Accept, "open").when(Variant::List),
    row(NO, "i", ed(Edit::Enter(Entry::End)), "filter")
        .line()
        .when(Variant::List),
    row(NO, "a", ed(Edit::Enter(Entry::End)), "filter")
        .line()
        .when(Variant::List),
    row(NO, "dd", K::Delete, "delete")
        .session()
        .when(Variant::List),
    row(NO, "cw", K::Rename, "rename")
        .session()
        .when(Variant::List),
    row(NO, "r", K::Rename, "rename")
        .session()
        .when(Variant::List),
    row(NO, "<C-r>", K::Reattach, "")
        .session()
        .when(Variant::List),
    row(SE, "<CR>", K::Confirm, "find"),
    row(SE, "<Esc>", K::Cancel, "cancel"),
    row(SE, "<C-[>", K::Cancel, ""),
    row(SE, "<C-c>", K::Cancel, ""),
    row(SE, "<C-p>", K::Older, "history"),
    row(SE, "<C-n>", K::Newer, "history"),
    row(SE, "<Up>", K::Older, ""),
    row(SE, "<Down>", K::Newer, ""),
    row(SE, "<BS>", K::Backspace, ""),
    row(SE, "<C-h>", K::Backspace, ""),
    row(SE, "<C-s>", K::Close, ""),
    row(RE, "<CR>", K::Confirm, "rename")
        .session()
        .when(Variant::NotVim),
    row(RE, "<Esc>", K::Cancel, "cancel")
        .session()
        .when(Variant::NotVim),
    row(RE, "<Esc>", K::Normal, "rename")
        .session()
        .when(Variant::EscSaves),
    row(RE, "<Esc>", K::Discard, "discard")
        .session()
        .when(Variant::EscDiscards),
    row(RE, "<C-[>", K::Discard, "")
        .session()
        .when(Variant::EscDiscards),
    row(RE, "<C-c>", K::Discard, "")
        .session()
        .when(Variant::EscDiscards),
    row(RE, "<CR>", K::Normal, "rename")
        .session()
        .when(Variant::Vim),
    row(RE, "<C-[>", K::Normal, "")
        .session()
        .when(Variant::EscSaves),
    row(RE, "<C-c>", K::Normal, "")
        .session()
        .when(Variant::EscSaves),
    row(RE, "<C-s>", K::Close, "").session().when(Variant::Vim),
];

#[must_use]
pub fn token(key: KeyCode, text: Option<&str>, mods: Modifiers) -> Option<String> {
    let ctrl = mods.ctrl && !mods.meta && !mods.alt;
    let alt = mods.alt && !mods.ctrl && !mods.meta;
    let named = match key {
        KeyCode::Space | KeyCode::Char(' ') if !ctrl && !mods.meta && !mods.alt => Some(SPACE),
        KeyCode::Escape => Some("<Esc>"),
        KeyCode::Enter => Some("<CR>"),
        KeyCode::Backspace => Some("<BS>"),
        KeyCode::Up => Some("<Up>"),
        KeyCode::Down => Some("<Down>"),
        KeyCode::Left => Some("<Left>"),
        KeyCode::Right => Some("<Right>"),
        KeyCode::Home => Some("<Home>"),
        KeyCode::End => Some("<End>"),
        KeyCode::PageUp => Some("<PageUp>"),
        KeyCode::PageDown => Some("<PageDown>"),
        KeyCode::Tab if mods.shift => Some("<S-Tab>"),
        KeyCode::Tab => Some("<Tab>"),
        _ => None,
    };
    if let Some(n) = named {
        return Some(n.to_owned());
    }
    if let KeyCode::Char(c) = key {
        if ctrl {
            return Some(format!("<C-{}>", c.to_ascii_lowercase()));
        }
        if alt {
            return c
                .is_ascii_alphanumeric()
                .then(|| format!("<M-{}>", c.to_ascii_lowercase()));
        }
        if mods.meta || mods.alt {
            return None;
        }
        let t = text
            .filter(|t| !t.is_empty())
            .map_or_else(|| c.to_string(), str::to_owned);
        return Some(t);
    }
    None
}

pub(crate) fn split(keys: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = keys;
    while !rest.is_empty() {
        if let Some(arg) = ARGS.iter().find(|a| rest.starts_with(**a)) {
            out.push((*arg).to_owned());
            rest = &rest[arg.len()..];
        } else if rest.starts_with('<')
            && let Some(end) = rest.find('>')
            && end > 1
        {
            out.push(rest[..=end].to_owned());
            rest = &rest[end + 1..];
        } else {
            let c = rest.chars().next().unwrap_or_default();
            out.push(c.to_string());
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

fn single(token: &str) -> Option<char> {
    if token == SPACE {
        return Some(' ');
    }
    let mut cs = token.chars();
    match (cs.next(), cs.next()) {
        (Some(c), None) => Some(c),
        _ => None,
    }
}

fn motion_of(token: &str, surface: Surface, keymap: Keymap) -> Option<Motion> {
    BINDINGS.iter().find_map(|b| match b.kind {
        Kind::Edit(Edit::Move(m)) if b.keys == token && b.active(Mode::Normal, surface, keymap) => {
            Some(m)
        }
        _ => None,
    })
}

fn find_of(token: &str, surface: Surface, keymap: Keymap) -> Option<Kind> {
    BINDINGS.iter().find_map(|b| {
        (matches!(b.kind, Kind::Find { .. })
            && b.keys.strip_suffix(CHAR) == Some(token)
            && b.active(Mode::Normal, surface, keymap))
        .then_some(b.kind)
    })
}

enum Parse<T> {
    Done(T),
    More,
    Fail,
}

fn object_of(around: &str, word: &str) -> Option<Object> {
    match (around, word) {
        ("i", "w") => Some(Object::Word),
        ("a", "w") => Some(Object::AWord),
        ("i", "W") => Some(Object::BigWord),
        ("a", "W") => Some(Object::ABigWord),
        _ => None,
    }
}

fn span_of(rest: &[String], surface: Surface, keymap: Keymap) -> Parse<Span> {
    match rest {
        [] => Parse::More,
        [t] if t == "i" || t == "a" => Parse::More,
        [t] if find_of(t, surface, keymap).is_some() => Parse::More,
        [t] => motion_of(t, surface, keymap).map_or(Parse::Fail, |m| Parse::Done(Span::To(m))),
        [a, w] => match (find_of(a, surface, keymap), single(w)) {
            (Some(Kind::Find { till, back }), Some(to)) => {
                Parse::Done(Span::To(Motion::Find { to, till, back }))
            }
            (Some(_), _) => Parse::Fail,
            (None, _) => object_of(a, w).map_or(Parse::Fail, |o| Parse::Done(Span::Object(o))),
        },
        _ => Parse::Fail,
    }
}

enum Match {
    Full(Kind, Arg),
    Prefix,
    None,
}

fn lookup(mode: Mode, surface: Surface, keymap: Keymap, seq: &[String]) -> Match {
    let mut prefix = false;
    for b in BINDINGS {
        if !b.active(mode, surface, keymap) {
            continue;
        }
        let want = split(b.keys);
        let mut arg = Arg::None;
        let mut state = Parse::Done(());
        for (i, tok) in seq.iter().enumerate() {
            match want.get(i).map(String::as_str) {
                Some(MOTION) => {
                    state = match span_of(&seq[i..], surface, keymap) {
                        Parse::Done(span) => {
                            arg = Arg::Span(span);
                            Parse::Done(())
                        }
                        Parse::More => Parse::More,
                        Parse::Fail => Parse::Fail,
                    };
                    break;
                }
                Some(LETTER) => match single(tok) {
                    Some(c) if c.is_ascii_lowercase() => arg = Arg::Char(c),
                    _ => state = Parse::Fail,
                },
                Some(CHAR) => match single(tok) {
                    Some(c) => arg = Arg::Char(c),
                    None => state = Parse::Fail,
                },
                Some(w) if w == tok.as_str() => {}
                _ => state = Parse::Fail,
            }
            if matches!(state, Parse::Fail) {
                break;
            }
        }
        match state {
            Parse::Fail => continue,
            Parse::More => prefix = true,
            Parse::Done(()) => {
                let used = if matches!(arg, Arg::Span(_)) {
                    want.len()
                } else {
                    seq.len()
                };
                if used == want.len() {
                    return Match::Full(b.kind, arg);
                }
                if seq.len() < want.len() {
                    prefix = true;
                }
            }
        }
    }
    if prefix { Match::Prefix } else { Match::None }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VimState {
    pub mode: Mode,
    pub keymap: Keymap,
    pub register: String,
    pending: Vec<String>,
    held: Vec<String>,
    count: Option<usize>,
    last_change: Option<Vec<(Verb, usize)>>,
    recording: Option<Vec<(Verb, usize)>>,
    pub search: Search,
}

impl VimState {
    #[must_use]
    pub fn opened() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_keymap(keymap: Keymap) -> Self {
        Self {
            keymap,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn reopened(&self) -> Self {
        Self {
            search: self.search.reopened(),
            keymap: self.keymap,
            register: self.register.clone(),
            ..Self::default()
        }
    }

    fn prompt(&mut self, kind: Kind, arg: Arg, token: &str) -> Vec<(Verb, usize)> {
        match kind {
            Kind::Confirm => {
                self.mode = Mode::Normal;
                self.search.confirm();
                vec![(Verb::SearchConfirm, 1)]
            }
            Kind::Cancel => {
                self.mode = Mode::Normal;
                self.search.cancel();
                vec![(Verb::SearchCancel, 1)]
            }
            Kind::Close => {
                let mut out = self.prompt(Kind::Cancel, arg, token);
                out.push((Verb::Close, 1));
                out
            }
            Kind::Older | Kind::Newer => {
                self.search.recall(kind == Kind::Older);
                vec![(Verb::SearchEdit, 1)]
            }
            Kind::Backspace => {
                if self
                    .search
                    .prompt
                    .as_ref()
                    .is_some_and(|p| p.line.is_empty())
                {
                    return self.prompt(Kind::Cancel, arg, token);
                }
                self.prompt(Kind::Edit(Edit::Rub), arg, token)
            }
            Kind::Edit(edit) => {
                let register = &mut self.register;
                self.search
                    .edit(|line| line.apply(edit, 1, false, register));
                vec![(Verb::SearchEdit, 1)]
            }
            _ => Vec::new(),
        }
    }

    #[must_use]
    pub fn pending(&self) -> String {
        let count = self.count.map(|c| c.to_string()).unwrap_or_default();
        format!("{count}{}{}", self.pending.concat(), self.held.concat())
    }

    fn record(&mut self, verb: &Verb, n: usize) {
        if let (Some(script), Verb::Push(_) | Verb::Edit(_)) = (self.recording.as_mut(), verb) {
            script.push((verb.clone(), n));
        }
    }

    pub fn abort_insert(&mut self) {
        self.mode = Mode::Normal;
        self.recording = None;
    }

    fn act(&mut self, verb: Verb, n: usize, mode: Mode, surface: Surface) -> Vec<(Verb, usize)> {
        match verb {
            Verb::SearchOpen(dir) => {
                self.mode = Mode::Search;
                self.search.open(dir);
                vec![(verb, 1)]
            }
            Verb::Filter | Verb::New => {
                self.mode = Mode::Insert;
                vec![(verb, 1)]
            }
            Verb::Discard => {
                self.abort_insert();
                vec![(Verb::Discard, 1)]
            }
            Verb::Normal => {
                self.mode = Mode::Normal;
                if let Some(mut script) = self.recording.take() {
                    script.push((Verb::Normal, 1));
                    self.last_change = Some(script);
                }
                vec![(Verb::Normal, 1)]
            }
            Verb::Edit(edit) if edit.enters_insert() && mode == Mode::Normal => {
                self.mode = if self.keymap.edits_names(surface) {
                    Mode::Rename
                } else {
                    Mode::Insert
                };
                self.recording = Some(vec![(verb.clone(), n)]);
                vec![(verb, n)]
            }
            v => {
                if matches!(mode, Mode::Insert | Mode::Rename) {
                    self.record(&v, n);
                } else if v.is_change() {
                    self.last_change = Some(vec![(v.clone(), n)]);
                }
                vec![(v, n)]
            }
        }
    }

    fn repeat(&self, count: Option<usize>) -> Vec<(Verb, usize)> {
        let mut script = self.last_change.clone().unwrap_or_default();
        if let (Some(c), Some(first)) = (count, script.first_mut()) {
            first.1 = c;
        }
        script
    }

    fn mode_on(&self, surface: Surface) -> Mode {
        if surface == Surface::Recovery && self.mode == Mode::Insert {
            Mode::Normal
        } else {
            self.mode
        }
    }

    pub fn expand(&mut self, token: &str, surface: Surface) -> Vec<String> {
        if self.keymap.maps.is_empty() || !self.pending.is_empty() {
            return vec![token.to_owned()];
        }
        self.held.push(token.to_owned());
        maps::expand(self.keymap.maps, self.mode_on(surface), &mut self.held)
    }

    pub fn feed(&mut self, token: &str, surface: Surface) -> Vec<(Verb, usize)> {
        let mode = self.mode_on(surface);
        if mode == Mode::Normal && self.pending.is_empty() {
            if let Some(d) = token.chars().next().and_then(|c| c.to_digit(10))
                && token.len() == 1
                && (d > 0 || self.count.is_some())
            {
                self.count = Some(
                    self.count
                        .unwrap_or(0)
                        .saturating_mul(10)
                        .saturating_add(d as usize)
                        .min(9999),
                );
                return Vec::new();
            }
        }
        self.pending.push(token.to_owned());
        match lookup(mode, surface, self.keymap, &self.pending) {
            Match::Prefix => Vec::new(),
            Match::Full(kind, arg) => {
                let count = self.count.take();
                let n = count.unwrap_or(1);
                self.pending.clear();
                if mode == Mode::Search {
                    return self.prompt(kind, arg, token);
                }
                if kind == Kind::Repeat {
                    return self.repeat(count);
                }
                if let (Kind::First | Kind::Last, Some(row)) = (kind, count) {
                    return vec![(Verb::Row(row), 1)];
                }
                self.act(kind.verb(arg), n, mode, surface)
            }
            Match::None => {
                self.pending.clear();
                self.count = None;
                match (mode, typed(token)) {
                    (Mode::Insert | Mode::Rename, Some(text)) => {
                        let verb = Verb::Push(text.to_owned());
                        self.record(&verb, 1);
                        vec![(verb, 1)]
                    }
                    (Mode::Search, Some(text)) => {
                        self.search.edit(|line| line.type_text(text));
                        vec![(Verb::SearchEdit, 1)]
                    }
                    _ => Vec::new(),
                }
            }
        }
    }
}

#[must_use]
pub fn rename_verb(token: &str, keymap: Keymap) -> Option<Verb> {
    let seq = [token.to_owned()];
    match lookup(Mode::Rename, Surface::Session, keymap, &seq) {
        Match::Full(Kind::Confirm | Kind::Cancel, _) => None,
        Match::Full(kind, arg) => Some(kind.verb(arg)),
        _ => None,
    }
}

#[must_use]
pub fn reach(keys: &str) -> (usize, bool, usize) {
    let tokens = split(keys);
    let chord = tokens.iter().any(|t| {
        let mut cs = t.chars();
        t.starts_with("<C-")
            || t.starts_with("<M-")
            || t.starts_with("<S-")
            || matches!((cs.next(), cs.next()), (Some(c), None) if c.is_uppercase() || SHIFTED.contains(c))
    });
    (tokens.len(), chord, keys.len())
}

const SHORT_RANK: u8 = 10;
const SHORT_KEYS: usize = 2;

fn help_groups(
    mode: Mode,
    surface: Surface,
    keymap: Keymap,
) -> Vec<(&'static str, Kind, Vec<&'static str>)> {
    let mut groups: Vec<(&'static str, Kind, Vec<&'static str>)> = Vec::new();
    for b in BINDINGS {
        if b.help.is_empty() || !b.active(mode, surface, keymap) {
            continue;
        }
        if keymap.help == PickerHelp::Short && b.kind.rank() > SHORT_RANK {
            continue;
        }
        let own = || keymap.maps.iter().filter(|m| m.mode == mode);
        let shown: Vec<&'static str> = own()
            .filter(|m| m.to.concat() == b.keys)
            .map(|m| m.keys.as_str())
            .chain((!own().any(|m| m.keys == b.keys)).then_some(b.keys))
            .collect();
        if shown.is_empty() {
            continue;
        }
        match groups.iter_mut().find(|(h, _, _)| *h == b.help) {
            Some((_, kind, keys)) => {
                for key in shown {
                    if !keys.contains(&key) {
                        keys.push(key);
                    }
                }
                if b.kind.rank() < kind.rank() {
                    *kind = b.kind;
                }
            }
            None => groups.push((b.help, b.kind, shown)),
        }
    }
    for (_, _, keys) in &mut groups {
        keys.sort_by_key(|k| reach(k));
        if keymap.help == PickerHelp::Short {
            keys.truncate(SHORT_KEYS);
        }
    }
    groups.sort_by_key(|(_, kind, _)| kind.rank());
    groups
}

fn joined(keys: &[String]) -> String {
    let sep = if keys.iter().any(|k| k.contains('/')) {
        " "
    } else {
        "/"
    };
    keys.join(sep)
}

#[must_use]
pub fn help(mode: Mode, surface: Surface) -> String {
    help_in(mode, surface, crate::config::PickerLabels::Words)
}

#[must_use]
pub fn help_in(mode: Mode, surface: Surface, labels: crate::config::PickerLabels) -> String {
    help_with(
        mode,
        surface,
        labels,
        Keymap {
            help: PickerHelp::Full,
            ..Keymap::default()
        },
    )
}

#[must_use]
pub fn help_with(
    mode: Mode,
    surface: Surface,
    labels: crate::config::PickerLabels,
    keymap: Keymap,
) -> String {
    help_groups(mode, surface, keymap)
        .iter()
        .map(|(h, kind, keys)| match labels {
            crate::config::PickerLabels::Words => format!(
                "{} {h}",
                joined(&keys.iter().map(|k| (*k).to_owned()).collect::<Vec<_>>())
            ),
            crate::config::PickerLabels::Symbols => format!(
                "{} {}",
                joined(
                    &keys
                        .iter()
                        .map(|k| crate::picker::card::key(k))
                        .collect::<Vec<_>>()
                ),
                kind.glyph()
            ),
        })
        .collect::<Vec<_>>()
        .join("  ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    fn sample(arg: &str) -> &str {
        match arg {
            MOTION => "w",
            CHAR => "x",
            LETTER => "a",
            t => t,
        }
    }

    fn feed_all(state: &mut VimState, keys: &str, surface: Surface) -> Vec<(Verb, usize)> {
        split(keys)
            .into_iter()
            .flat_map(|t| state.feed(sample(&t), surface))
            .collect()
    }

    fn line() -> Keymap {
        Keymap {
            insert: PickerInsertKeys::Readline,
            normal: PickerNormalKeys::Line,
            help: PickerHelp::Full,
            ..Keymap::default()
        }
    }

    fn in_mode(mode: Mode) -> VimState {
        in_keymap(mode, line())
    }

    fn vim(mode: Mode) -> VimState {
        in_keymap(mode, Keymap::default())
    }

    fn line_help(mode: Mode, surface: Surface) -> String {
        help_with(mode, surface, crate::config::PickerLabels::Words, line())
    }

    fn in_keymap(mode: Mode, keymap: Keymap) -> VimState {
        VimState {
            mode,
            keymap,
            ..VimState::default()
        }
    }

    fn list() -> Keymap {
        Keymap {
            insert: PickerInsertKeys::Motion,
            normal: PickerNormalKeys::List,
            ..Keymap::default()
        }
    }

    fn sample_arg(keys: &str) -> Arg {
        if keys.contains(MOTION) {
            Arg::Span(Span::To(Motion::WordNext))
        } else if keys.contains(CHAR) {
            Arg::Char('x')
        } else if keys.contains(LETTER) {
            Arg::Char('a')
        } else {
            Arg::None
        }
    }

    #[test]
    fn every_binding_in_the_table_produces_its_verb_in_every_keymap() {
        for keymap in Keymap::all() {
            for b in BINDINGS {
                for mode in [Mode::Insert, Mode::Normal] {
                    if !b.active(mode, Surface::Session, keymap) {
                        continue;
                    }
                    let mut s = in_keymap(mode, keymap);
                    let got = feed_all(&mut s, b.keys, Surface::Session);
                    let want = match b.kind {
                        Kind::Repeat => Vec::new(),
                        k => vec![(k.verb(sample_arg(b.keys)), 1)],
                    };
                    assert_eq!(got, want, "{keymap:?} {mode:?} {:?}", b.keys);
                }
            }
        }
    }

    #[test]
    fn the_session_only_verbs_do_nothing_on_the_dir_picker() {
        for keymap in Keymap::all() {
            for b in BINDINGS
                .iter()
                .filter(|b| b.scope == Scope::Session && b.modes.contains(&Mode::Normal))
            {
                let mut s = in_keymap(Mode::Normal, keymap);
                let got = feed_all(&mut s, b.keys, Surface::Dir);
                assert!(
                    got.iter().all(|(v, _)| !matches!(
                        v,
                        Verb::Delete
                            | Verb::Rename
                            | Verb::Reattach
                            | Verb::Yank
                            | Verb::Mark(_)
                            | Verb::Jump(_)
                    )),
                    "{} -> {got:?}",
                    b.keys
                );
            }
        }
    }

    #[test]
    fn the_recovery_menu_takes_no_line_edit() {
        let mut s = VimState::opened();
        for keys in ["x", "w", "dd", "cw", "u", "p", "i"] {
            assert!(
                feed_all(&mut s, keys, Surface::Recovery)
                    .iter()
                    .all(|(v, _)| !matches!(v, Verb::Edit(_))),
                "{keys}"
            );
        }
        assert_eq!(s.feed("j", Surface::Recovery), vec![(Verb::Down, 1)]);
        assert_eq!(s.feed("q", Surface::Recovery), vec![(Verb::Close, 1)]);
    }

    #[test]
    fn it_opens_in_insert_mode_and_typing_filters() {
        let mut s = VimState::opened();
        assert_eq!(s.mode, Mode::Insert);
        assert_eq!(
            s.feed("j", Surface::Session),
            vec![(Verb::Push("j".into()), 1)]
        );
        assert_eq!(
            s.feed("5", Surface::Session),
            vec![(Verb::Push("5".into()), 1)]
        );
    }

    #[test]
    fn esc_goes_to_normal_then_esc_closes() {
        let mut s = VimState::opened();
        assert_eq!(s.feed("<Esc>", Surface::Session), vec![(Verb::Normal, 1)]);
        assert_eq!(s.mode, Mode::Normal);
        assert_eq!(s.feed("<Esc>", Surface::Session), vec![(Verb::Close, 1)]);
    }

    #[test]
    fn q_closes_in_normal_mode() {
        let mut s = in_mode(Mode::Normal);
        assert_eq!(s.feed("q", Surface::Dir), vec![(Verb::Close, 1)]);
    }

    #[test]
    fn i_a_capital_i_and_capital_a_enter_insert_at_their_points() {
        for (k, entry) in [
            ("i", Entry::Before),
            ("a", Entry::After),
            ("I", Entry::FirstNonBlank),
            ("A", Entry::End),
        ] {
            let mut s = in_mode(Mode::Normal);
            assert_eq!(
                s.feed(k, Surface::Session),
                vec![(Verb::Edit(Edit::Enter(entry)), 1)]
            );
            assert_eq!(s.mode, Mode::Insert, "{k}");
        }
        for k in ["i", "a"] {
            let mut s = in_keymap(Mode::Normal, list());
            assert_eq!(
                s.feed(k, Surface::Session),
                vec![(Verb::Edit(Edit::Enter(Entry::End)), 1)],
                "the list keymap keeps i and a as filter-at-the-end"
            );
        }
        let mut s = in_mode(Mode::Normal);
        assert!(s.feed("o", Surface::Session).is_empty(), "o is unbound");
    }

    #[test]
    fn the_line_operators_parse_motions_objects_and_counts() {
        let cases: &[(&str, Verb, usize)] = &[
            (
                "cw",
                Verb::Edit(Edit::Change(Span::To(Motion::WordNext))),
                1,
            ),
            ("ce", Verb::Edit(Edit::Change(Span::To(Motion::WordEnd))), 1),
            (
                "cb",
                Verb::Edit(Edit::Change(Span::To(Motion::WordPrev))),
                1,
            ),
            (
                "ciw",
                Verb::Edit(Edit::Change(Span::Object(Object::Word))),
                1,
            ),
            (
                "caw",
                Verb::Edit(Edit::Change(Span::Object(Object::AWord))),
                1,
            ),
            ("cc", Verb::Edit(Edit::Change(Span::Line)), 1),
            ("C", Verb::Edit(Edit::Change(Span::To(Motion::End))), 1),
            (
                "dw",
                Verb::Edit(Edit::Delete(Span::To(Motion::WordNext))),
                1,
            ),
            ("de", Verb::Edit(Edit::Delete(Span::To(Motion::WordEnd))), 1),
            (
                "db",
                Verb::Edit(Edit::Delete(Span::To(Motion::WordPrev))),
                1,
            ),
            (
                "diw",
                Verb::Edit(Edit::Delete(Span::Object(Object::Word))),
                1,
            ),
            (
                "daw",
                Verb::Edit(Edit::Delete(Span::Object(Object::AWord))),
                1,
            ),
            ("dd", Verb::Edit(Edit::Delete(Span::Line)), 1),
            ("D", Verb::Edit(Edit::Delete(Span::To(Motion::End))), 1),
            ("d$", Verb::Edit(Edit::Delete(Span::To(Motion::End))), 1),
            ("d0", Verb::Edit(Edit::Delete(Span::To(Motion::Start))), 1),
            (
                "2dw",
                Verb::Edit(Edit::Delete(Span::To(Motion::WordNext))),
                2,
            ),
            ("3x", Verb::Edit(Edit::Delete(Span::To(Motion::Right))), 3),
            ("X", Verb::Edit(Edit::Delete(Span::To(Motion::Left))), 1),
            ("s", Verb::Edit(Edit::Change(Span::To(Motion::Right))), 1),
            ("S", Verb::Edit(Edit::Change(Span::Line)), 1),
            ("rz", Verb::Edit(Edit::Replace('z')), 1),
            ("r<Space>", Verb::Edit(Edit::Replace(' ')), 1),
            ("u", Verb::Edit(Edit::Undo), 1),
            ("<C-r>", Verb::Edit(Edit::Redo), 1),
            ("p", Verb::Edit(Edit::Put { after: true }), 1),
            ("P", Verb::Edit(Edit::Put { after: false }), 1),
            ("0", Verb::Edit(Edit::Move(Motion::Start)), 1),
            ("^", Verb::Edit(Edit::Move(Motion::FirstNonBlank)), 1),
            ("$", Verb::Edit(Edit::Move(Motion::End)), 1),
            ("3l", Verb::Edit(Edit::Move(Motion::Right)), 3),
            ("W", Verb::Edit(Edit::Move(Motion::BigNext)), 1),
            ("R", Verb::Rename, 1),
            ("gd", Verb::Delete, 1),
            ("gr", Verb::Reattach, 1),
        ];
        for (keys, verb, n) in cases {
            let mut s = in_mode(Mode::Normal);
            let got: Vec<_> = split(keys)
                .into_iter()
                .flat_map(|t| s.feed(&t, Surface::Session))
                .collect();
            assert_eq!(got, vec![(verb.clone(), *n)], "{keys}");
        }
        let mut s = in_mode(Mode::Normal);
        assert!(s.feed("d", Surface::Session).is_empty());
        assert!(s.feed("i", Surface::Session).is_empty(), "di waits for w");
        assert!(s.feed("q", Surface::Session).is_empty(), "diq is nothing");
        assert_eq!(s.pending(), "");
        assert_eq!(s.mode, Mode::Normal);
    }

    #[test]
    fn change_operators_enter_insert_and_delete_operators_stay_in_normal() {
        let mut s = in_mode(Mode::Normal);
        feed_all(&mut s, "dw", Surface::Session);
        assert_eq!(s.mode, Mode::Normal);
        feed_all(&mut s, "cw", Surface::Session);
        assert_eq!(s.mode, Mode::Insert);
    }

    #[test]
    fn dot_repeats_a_change_with_the_text_typed_in_it() {
        let mut s = in_mode(Mode::Normal);
        assert!(
            s.feed(".", Surface::Session).is_empty(),
            "nothing to repeat yet"
        );
        feed_all(&mut s, "cwab<BS>c<Esc>", Surface::Session);
        assert_eq!(
            s.feed(".", Surface::Session),
            vec![
                (Verb::Edit(Edit::Change(Span::To(Motion::WordNext))), 1),
                (Verb::Push("a".into()), 1),
                (Verb::Push("b".into()), 1),
                (Verb::Edit(Edit::Rub), 1),
                (Verb::Push("c".into()), 1),
                (Verb::Normal, 1),
            ]
        );
        assert_eq!(s.mode, Mode::Normal, "a repeat never leaves normal mode");
        feed_all(&mut s, "2x", Surface::Session);
        assert_eq!(
            feed_all(&mut s, "w.", Surface::Session),
            vec![
                (Verb::Edit(Edit::Move(Motion::WordNext)), 1),
                (Verb::Edit(Edit::Delete(Span::To(Motion::Right))), 2)
            ]
        );
        assert_eq!(
            feed_all(&mut s, "5.", Surface::Session),
            vec![(Verb::Edit(Edit::Delete(Span::To(Motion::Right))), 5)],
            "a count replaces the change's count"
        );
        feed_all(&mut s, "2gd", Surface::Session);
        feed_all(&mut s, "j", Surface::Session);
        assert_eq!(s.feed(".", Surface::Session), vec![(Verb::Delete, 2)]);
    }

    #[test]
    fn slash_and_question_open_a_search_prompt_not_insert() {
        for (k, dir) in [("/", Direction::Forward), ("?", Direction::Backward)] {
            for surface in Surface::ALL {
                let mut s = in_mode(Mode::Normal);
                assert_eq!(s.feed(k, surface), vec![(Verb::SearchOpen(dir), 1)]);
                assert_eq!(s.mode, Mode::Search, "{k} {surface:?}");
                assert_eq!(
                    feed_all(&mut s, "jk", surface),
                    vec![(Verb::SearchEdit, 1), (Verb::SearchEdit, 1)],
                    "letters type into the prompt"
                );
                assert_eq!(s.search.pattern(), Some("jk"));
                assert!(
                    s.feed("<Space>", surface)
                        .iter()
                        .all(|(v, _)| *v == Verb::SearchEdit)
                );
                assert_eq!(s.search.pattern(), Some("jk "));
            }
        }
    }

    #[test]
    fn the_prompt_edits_and_enter_confirms_into_normal() {
        let mut s = in_mode(Mode::Normal);
        feed_all(&mut s, "/alpha beta", Surface::Session);
        s.feed("<C-w>", Surface::Session);
        assert_eq!(s.search.pattern(), Some("alpha "));
        s.feed("<BS>", Surface::Session);
        assert_eq!(s.search.pattern(), Some("alpha"));
        assert_eq!(
            s.feed("<CR>", Surface::Session),
            vec![(Verb::SearchConfirm, 1)]
        );
        assert_eq!(s.mode, Mode::Normal);
        assert_eq!(s.search.last, Some((Direction::Forward, "alpha".into())));
        assert_eq!(s.feed("n", Surface::Session), vec![(Verb::NextMatch, 1)]);
        assert_eq!(
            feed_all(&mut s, "3N", Surface::Session),
            vec![(Verb::PrevMatch, 3)]
        );
        assert_eq!(
            s.feed("*", Surface::Session),
            vec![(Verb::SearchName(Direction::Forward), 1)]
        );
        assert_eq!(
            s.feed("#", Surface::Session),
            vec![(Verb::SearchName(Direction::Backward), 1)]
        );
    }

    #[test]
    fn the_search_prompt_takes_the_readline_keys_at_its_cursor() {
        let mut s = in_mode(Mode::Normal);
        feed_all(&mut s, "/tide", Surface::Session);
        feed_all(&mut s, "<C-a>x<C-e>y", Surface::Session);
        assert_eq!(s.search.pattern(), Some("xtidey"));
        feed_all(&mut s, "<C-b><C-b><C-k>", Surface::Session);
        assert_eq!(s.search.pattern(), Some("xtid"));
        feed_all(&mut s, "<C-a><C-d><M-f><C-y>", Surface::Session);
        assert_eq!(s.search.pattern(), Some("tidey"));
        feed_all(&mut s, "<C-t>", Surface::Session);
        assert_eq!(s.search.pattern(), Some("tidye"), "transpose at the end");
        feed_all(&mut s, "<C-u>", Surface::Session);
        assert_eq!(s.search.pattern(), Some(""));
        assert_eq!(s.search.prompt.as_ref().map(|p| p.line.cursor), Some(0));
    }

    #[test]
    fn esc_cancels_the_prompt_into_normal_and_ctrl_u_clears_it() {
        let mut s = in_mode(Mode::Normal);
        feed_all(&mut s, "/abc", Surface::Dir);
        s.feed("<C-u>", Surface::Dir);
        assert_eq!(s.search.pattern(), Some(""));
        assert_eq!(s.feed("<Esc>", Surface::Dir), vec![(Verb::SearchCancel, 1)]);
        assert_eq!(s.mode, Mode::Normal);
        assert_eq!(s.search.pattern(), None);
        feed_all(&mut s, "/x", Surface::Dir);
        s.feed("<BS>", Surface::Dir);
        assert_eq!(
            s.feed("<BS>", Surface::Dir),
            vec![(Verb::SearchCancel, 1)],
            "backspace on an empty prompt leaves it, as in vim"
        );
        feed_all(&mut s, "/x", Surface::Dir);
        assert_eq!(
            s.feed("<C-s>", Surface::Dir),
            vec![(Verb::SearchCancel, 1), (Verb::Close, 1)]
        );
    }

    #[test]
    fn ctrl_p_and_ctrl_n_walk_the_search_history() {
        let mut s = in_mode(Mode::Normal);
        for w in ["/one<CR>", "/two<CR>"] {
            feed_all(&mut s, w, Surface::Session);
        }
        feed_all(&mut s, "/", Surface::Session);
        s.feed("<C-p>", Surface::Session);
        assert_eq!(s.search.pattern(), Some("two"));
        s.feed("<Up>", Surface::Session);
        assert_eq!(s.search.pattern(), Some("one"));
        s.feed("<C-n>", Surface::Session);
        assert_eq!(s.search.pattern(), Some("two"));
        let mut again = s.reopened();
        assert_eq!(
            again.mode,
            Mode::Insert,
            "a reopened picker starts in insert"
        );
        feed_all(&mut again, "<Esc>/", Surface::Session);
        again.feed("<C-p>", Surface::Session);
        assert_eq!(
            again.search.pattern(),
            Some("two"),
            "history survives a reopen"
        );
    }

    #[test]
    fn insert_mode_readline_keys_and_their_collisions_follow_the_keymap() {
        let mut s = in_mode(Mode::Insert);
        let k = |s: &mut VimState, t: &str| s.feed(t, Surface::Session);
        assert_eq!(
            k(&mut s, "<C-a>"),
            vec![(Verb::Edit(Edit::Move(Motion::Start)), 1)]
        );
        assert_eq!(
            k(&mut s, "<C-e>"),
            vec![(Verb::Edit(Edit::Move(Motion::End)), 1)]
        );
        assert_eq!(
            k(&mut s, "<C-k>"),
            vec![(Verb::Edit(Edit::Kill(Motion::End)), 1)]
        );
        assert_eq!(k(&mut s, "<C-d>"), vec![(Verb::Edit(Edit::Forward), 1)]);
        assert_eq!(
            k(&mut s, "<M-b>"),
            vec![(Verb::Edit(Edit::Move(Motion::BackwardWord)), 1)]
        );
        assert_eq!(k(&mut s, "<C-h>"), vec![(Verb::Edit(Edit::Rub), 1)]);
        assert_eq!(k(&mut s, "<C-t>"), vec![(Verb::Edit(Edit::Transpose), 1)]);
        assert_eq!(k(&mut s, "<C-y>"), vec![(Verb::Edit(Edit::Yank), 1)]);
        assert_eq!(k(&mut s, "<C-j>"), vec![(Verb::Down, 1)]);
        assert_eq!(k(&mut s, "<Tab>"), vec![(Verb::Down, 1)]);
        assert_eq!(k(&mut s, "<S-Tab>"), vec![(Verb::Up, 1)]);
        let mut old = in_keymap(Mode::Insert, list());
        assert_eq!(k(&mut old, "<C-k>"), vec![(Verb::Up, 1)]);
        assert_eq!(k(&mut old, "<C-e>"), vec![(Verb::Rename, 1)]);
        assert_eq!(k(&mut old, "<C-d>"), vec![(Verb::Delete, 1)]);
        assert_eq!(
            k(&mut old, "<C-a>"),
            vec![(Verb::Edit(Edit::Move(Motion::Start)), 1)]
        );
    }

    #[test]
    fn the_list_keymap_keeps_the_previous_normal_keys() {
        let mut s = in_keymap(Mode::Normal, list());
        let k = |s: &mut VimState, t: &str| feed_all(s, t, Surface::Session);
        assert_eq!(k(&mut s, "l"), vec![(Verb::Accept, 1)]);
        assert_eq!(k(&mut s, "2dd"), vec![(Verb::Delete, 2)]);
        assert_eq!(k(&mut s, "cw"), vec![(Verb::Rename, 1)]);
        assert_eq!(k(&mut s, "r"), vec![(Verb::Rename, 1)]);
        assert_eq!(k(&mut s, "<C-r>"), vec![(Verb::Reattach, 1)]);
        assert!(k(&mut s, "x").is_empty());
        assert_eq!(k(&mut s, "."), vec![(Verb::Rename, 1)]);
    }

    #[test]
    fn rename_takes_the_readline_keys_and_leaves_enter_and_esc_to_the_prompt() {
        let km = line();
        assert_eq!(
            rename_verb("<C-w>", km),
            Some(Verb::Edit(Edit::Kill(Motion::BigPrev)))
        );
        assert_eq!(
            rename_verb("<C-u>", km),
            Some(Verb::Edit(Edit::Kill(Motion::Start)))
        );
        assert_eq!(
            rename_verb("<C-a>", km),
            Some(Verb::Edit(Edit::Move(Motion::Start)))
        );
        assert_eq!(
            rename_verb("<C-e>", list()),
            Some(Verb::Edit(Edit::Move(Motion::End)))
        );
        assert_eq!(
            rename_verb("<Left>", km),
            Some(Verb::Edit(Edit::Move(Motion::Left)))
        );
        assert_eq!(rename_verb("<BS>", km), Some(Verb::Edit(Edit::Rub)));
        assert_eq!(rename_verb("<CR>", km), None);
        assert_eq!(rename_verb("<Esc>", km), None);
        assert_eq!(rename_verb("x", km), None);
    }

    fn motion_keys(keymap: Keymap) -> Vec<String> {
        BINDINGS
            .iter()
            .filter(|b| {
                matches!(b.kind, Kind::Edit(Edit::Move(_)))
                    && b.active(Mode::Normal, Surface::Session, keymap)
            })
            .map(|b| b.keys.to_owned())
            .chain(["i".to_owned(), "a".to_owned()])
            .collect()
    }

    fn accepts(arg: &str, tok: &str, motions: &[String]) -> bool {
        match arg {
            LETTER => single(tok).is_some_and(|c| c.is_ascii_lowercase()),
            CHAR => single(tok).is_some() || ARGS.contains(&tok),
            MOTION => motions.iter().any(|m| m == tok) || tok == MOTION,
            _ => false,
        }
    }

    fn covers(short: &[String], long: &[String], motions: &[String]) -> bool {
        short.len() <= long.len()
            && short
                .iter()
                .zip(long)
                .all(|(x, y)| x == y || accepts(x, y, motions) || accepts(y, x, motions))
    }

    fn overlaps(a: &Binding, b: &Binding, mode: Mode, keymap: Keymap) -> bool {
        Surface::ALL
            .iter()
            .any(|s| a.active(mode, *s, keymap) && b.active(mode, *s, keymap))
    }

    fn faults(keymap: Keymap) -> Vec<String> {
        let motions = motion_keys(keymap);
        let mut out = Vec::new();
        for mode in Mode::ALL {
            for (i, a) in BINDINGS.iter().enumerate() {
                for b in &BINDINGS[i + 1..] {
                    if !overlaps(a, b, mode, keymap) {
                        continue;
                    }
                    let (x, y) = (split(a.keys), split(b.keys));
                    if covers(&x, &y, &motions) || covers(&y, &x, &motions) {
                        out.push(format!("{keymap:?} {mode:?}: {} vs {}", a.keys, b.keys));
                    }
                }
            }
        }
        out
    }

    #[test]
    fn no_binding_is_duplicated_or_shadowed_in_any_mode_or_keymap() {
        for keymap in Keymap::all() {
            let f = faults(keymap);
            assert!(f.is_empty(), "duplicate or shadowed: {f:?}");
        }
    }

    #[test]
    fn the_shadow_check_can_say_no() {
        let motions = motion_keys(Keymap::default());
        assert!(covers(&split("g"), &split("gg"), &motions));
        assert!(covers(&split("m{a-z}"), &split("mq"), &motions));
        assert!(covers(&split("d{m}"), &split("dw"), &motions));
        assert!(covers(&split("d{m}"), &split("di"), &motions));
        assert!(covers(&split("r{c}"), &split("r<Space>"), &motions));
        assert!(!covers(&split("d{m}"), &split("dd"), &motions));
        assert!(!covers(&split("dd"), &split("cw"), &motions));
        assert!(!covers(&split("gd"), &split("gg"), &motions));
    }

    #[test]
    fn typing_modes_bind_no_printable_key_and_normal_binds_no_count_digit() {
        for b in BINDINGS {
            let first = split(b.keys).remove(0);
            if b.modes.iter().any(|m| m.types()) {
                assert!(
                    typed(&first).is_none(),
                    "{:?} {} would swallow a typed key",
                    b.modes,
                    b.keys
                );
            }
            if b.modes.contains(&Mode::Normal) {
                assert!(
                    b.keys == "0" || !first.starts_with(|c: char| c.is_ascii_digit()),
                    "{} is shadowed by the count prefix",
                    b.keys
                );
            }
        }
        let mut s = in_mode(Mode::Normal);
        assert_eq!(
            feed_all(&mut s, "10j", Surface::Session),
            vec![(Verb::Down, 10)],
            "0 after a count digit is still a digit"
        );
    }

    #[test]
    fn the_common_loop_needs_no_chord_in_normal_mode_and_insert_moves_chord_free() {
        for keymap in Keymap::all() {
            let best = |mode: Mode, kind: Kind| {
                BINDINGS
                    .iter()
                    .filter(|b| b.kind == kind && b.active(mode, Surface::Session, keymap))
                    .map(|b| reach(b.keys))
                    .min()
                    .unwrap_or_else(|| panic!("{kind:?} is unbound in {mode:?}"))
            };
            for kind in [
                Kind::Down,
                Kind::Up,
                Kind::Accept,
                Kind::Close,
                Kind::Search,
                Kind::Next,
                Kind::HalfDown,
                Kind::HalfUp,
                Kind::PageDown,
            ] {
                let (tokens, _, _) = best(Mode::Normal, kind);
                assert_eq!(tokens, 1, "{kind:?} takes one key");
            }
            for kind in [
                Kind::Down,
                Kind::Up,
                Kind::Accept,
                Kind::Close,
                Kind::Search,
                Kind::Next,
            ] {
                assert!(!best(Mode::Normal, kind).1, "{kind:?} needs a chord");
            }
            for kind in [Kind::Down, Kind::Up, Kind::Accept] {
                assert!(
                    !best(Mode::Insert, kind).1,
                    "{kind:?} needs a chord in insert"
                );
            }
            for kind in [Kind::Delete, Kind::Reattach, Kind::Yank] {
                best(Mode::Normal, kind);
            }
            if keymap.normal != PickerNormalKeys::Vim {
                best(Mode::Normal, Kind::Rename);
            }
        }
        let confirm = BINDINGS
            .iter()
            .find(|b| b.modes.contains(&Mode::Search) && b.kind == Kind::Confirm)
            .map(|b| b.keys);
        assert_eq!(confirm, Some("<CR>"));
    }

    #[test]
    fn a_count_repeats_the_motion() {
        let mut s = in_mode(Mode::Normal);
        assert_eq!(
            feed_all(&mut s, "5j", Surface::Session),
            vec![(Verb::Down, 5)]
        );
        assert_eq!(
            feed_all(&mut s, "12k", Surface::Session),
            vec![(Verb::Up, 12)]
        );
        assert_eq!(
            feed_all(&mut s, "j", Surface::Session),
            vec![(Verb::Down, 1)],
            "a count is used once"
        );
    }

    #[test]
    fn gg_waits_for_its_second_key_and_an_unknown_key_resets() {
        let mut s = in_mode(Mode::Normal);
        assert!(s.feed("g", Surface::Session).is_empty());
        assert_eq!(s.pending(), "g");
        assert!(s.feed("x", Surface::Session).is_empty());
        assert_eq!(s.pending(), "");
        assert_eq!(
            feed_all(&mut s, "gg", Surface::Session),
            vec![(Verb::First, 1)]
        );
    }

    #[test]
    fn marks_and_jumps_take_a_letter() {
        let mut s = in_mode(Mode::Normal);
        assert_eq!(
            split("mq")
                .into_iter()
                .flat_map(|t| s.feed(&t, Surface::Session))
                .collect::<Vec<_>>(),
            vec![(Verb::Mark('q'), 1)]
        );
        assert_eq!(
            split("'q")
                .into_iter()
                .flat_map(|t| s.feed(&t, Surface::Session))
                .collect::<Vec<_>>(),
            vec![(Verb::Jump('q'), 1)]
        );
        assert!(
            split("m1")
                .into_iter()
                .flat_map(|t| s.feed(&t, Surface::Session))
                .next()
                .is_none()
        );
    }

    #[test]
    fn the_short_help_is_the_core_keys_and_shows_your_own() {
        let config: crate::config::PickerConfig =
            serde_yaml_ng::from_str("bindings: { normal: { X: dd, dd: <Nop>, q: <Nop> } }")
                .unwrap();
        let help = |keymap| {
            help_with(
                Mode::Normal,
                Surface::Session,
                crate::config::PickerLabels::Words,
                keymap,
            )
        };
        let core = help(Keymap::default());
        assert!(core.contains("dd delete") && core.contains("o new"));
        assert!(!core.contains("yank") && !core.contains("half page"));
        let own = help(Keymap::of(&config));
        assert!(own.contains("X delete") && !own.contains("dd"), "{own}");
        assert!(own.contains("<Esc> close") && !own.contains("q/"), "{own}");
    }

    #[test]
    fn the_help_line_is_rendered_from_the_table() {
        for keymap in Keymap::all() {
            let keymap = Keymap {
                help: PickerHelp::Full,
                ..keymap
            };
            let normal = help_with(
                Mode::Normal,
                Surface::Session,
                crate::config::PickerLabels::Words,
                keymap,
            );
            for b in BINDINGS
                .iter()
                .filter(|b| !b.help.is_empty() && b.active(Mode::Normal, Surface::Session, keymap))
            {
                assert!(normal.contains(b.keys), "{} missing from {normal}", b.keys);
                assert!(normal.contains(b.help), "{} missing from {normal}", b.help);
            }
        }
        let normal = line_help(Mode::Normal, Surface::Session);
        assert!(
            normal.starts_with("j/k move  <CR> open  i/a/I/A filter  x/c{m}/d{m} edit"),
            "{normal}"
        );
        for want in [
            "q/<Esc> close",
            "R rename",
            "gd delete",
            "gr reattach",
            "u/<C-r> undo",
            "p/P paste",
            "x/c{m}/d{m} edit",
        ] {
            assert!(normal.contains(want), "{want} missing from {normal}");
        }
        assert!(!normal.contains("l/<CR>"), "{normal}");
        let search = line_help(Mode::Search, Surface::Session);
        assert!(search.starts_with("<CR> find"), "{search}");
        assert!(search.contains("<Esc> cancel"), "{search}");
        assert!(search.contains("<C-p>/<C-n> history"), "{search}");
        assert!(search.contains("<C-a>/<C-e> cursor"), "{search}");
        assert!(
            !line_help(Mode::Normal, Surface::Dir).contains("gd"),
            "no delete on dirs"
        );
        let insert = line_help(Mode::Insert, Surface::Session);
        assert!(insert.contains("<Esc> normal"), "{insert}");
        assert!(insert.contains("<C-w>/<C-u>/<C-k> kill"), "{insert}");
        let rename = line_help(Mode::Rename, Surface::Session);
        assert!(rename.starts_with("<CR> rename"), "{rename}");
    }

    #[test]
    fn the_symbol_help_line_pairs_each_key_glyph_with_its_verb_glyph() {
        use crate::config::PickerLabels;
        let normal = help_in(Mode::Normal, Surface::Session, PickerLabels::Symbols);
        for b in BINDINGS.iter().filter(|b| {
            !b.help.is_empty() && b.active(Mode::Normal, Surface::Session, Keymap::default())
        }) {
            let k = crate::picker::card::key(b.keys);
            assert!(normal.contains(&k), "{} missing from {normal}", k);
            assert!(
                normal.contains(b.kind.glyph()),
                "{:?} missing from {normal}",
                b.kind
            );
            assert!(
                !normal.contains(b.help),
                "the word {} leaked into {normal}",
                b.help
            );
        }
        assert!(normal.contains("j/k \u{2195}"), "{normal}");
        assert!(normal.contains("q/\u{238b} \u{2715}"), "{normal}");
        assert!(normal.contains("/ ? \u{f002}"), "{normal}");
        assert!(
            !normal.contains('<'),
            "no <Key> spelling in symbols: {normal}"
        );
        let insert = help_in(Mode::Insert, Surface::Session, PickerLabels::Symbols);
        assert!(insert.contains("\u{238b} \u{27e8}N\u{27e9}"), "{insert}");
        assert!(
            insert.starts_with(
                "\u{2303}n/\u{2303}p \u{2195}  \u{23ce} \u{2192}  \u{238b} \u{27e8}N\u{27e9}"
            ),
            "{insert}"
        );
        assert_eq!(
            help_in(Mode::Normal, Surface::Session, PickerLabels::Words),
            help(Mode::Normal, Surface::Session),
        );
        assert!(
            UnicodeWidthStr::width(normal.as_str())
                < UnicodeWidthStr::width(help(Mode::Normal, Surface::Session).as_str())
        );
    }

    #[test]
    fn tokens_name_keys_the_way_the_table_does() {
        let none = Modifiers::default();
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        let alt = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        assert_eq!(token(KeyCode::Escape, None, none).as_deref(), Some("<Esc>"));
        assert_eq!(
            token(KeyCode::Char('d'), Some("\u{4}"), ctrl).as_deref(),
            Some("<C-d>")
        );
        assert_eq!(
            token(KeyCode::Char('G'), Some("G"), none).as_deref(),
            Some("G")
        );
        assert_eq!(token(KeyCode::Char('j'), None, none).as_deref(), Some("j"));
        assert_eq!(
            token(KeyCode::Char('b'), Some("\u{222b}"), alt).as_deref(),
            Some("<M-b>")
        );
        assert_eq!(token(KeyCode::Left, None, none).as_deref(), Some("<Left>"));
        assert_eq!(token(KeyCode::Tab, None, none).as_deref(), Some("<Tab>"));
        assert_eq!(token(KeyCode::Tab, None, shift).as_deref(), Some("<S-Tab>"));
        let meta = Modifiers {
            meta: true,
            ..Modifiers::default()
        };
        assert_eq!(token(KeyCode::Char('c'), Some("c"), meta), None);
    }

    #[test]
    fn the_default_keymap_is_vim_in_both_modes() {
        assert_eq!(
            Keymap::default(),
            Keymap {
                insert: PickerInsertKeys::Vim,
                normal: PickerNormalKeys::Vim,
                rename_escape: PickerRenameEscape::Save,
                help: PickerHelp::Short,
                maps: &[],
            }
        );
        let k = |keys: &str, surface: Surface| {
            let mut s = vim(Mode::Normal);
            let out = feed_all(&mut s, keys, surface);
            (out, s.mode)
        };
        let cw = Verb::Edit(Edit::Change(Span::To(Motion::WordNext)));
        assert_eq!(
            k("cw", Surface::Session),
            (vec![(cw.clone(), 1)], Mode::Rename),
            "cw on a session types into its name"
        );
        assert_eq!(
            k("cw", Surface::Dir),
            (vec![(cw, 1)], Mode::Insert),
            "a directory has no name to edit, the filter takes it"
        );
        assert_eq!(k("dd", Surface::Session).0, vec![(Verb::Delete, 1)]);
        assert_eq!(
            k("dd", Surface::Dir).0,
            vec![(Verb::Edit(Edit::Delete(Span::Line)), 1)]
        );
        assert_eq!(
            k("gi", Surface::Session),
            (vec![(Verb::Filter, 1)], Mode::Insert)
        );
        let dash = Motion::Find {
            to: '-',
            till: true,
            back: false,
        };
        assert_eq!(
            k("2dt-", Surface::Session).0,
            vec![(Verb::Edit(Edit::Delete(Span::To(dash))), 2)]
        );
        assert_eq!(
            k("t-", Surface::Session).0,
            vec![(Verb::Edit(Edit::Move(dash)), 1)]
        );
        for gone in ["J", "K", "R", "gd"] {
            assert!(k(gone, Surface::Session).0.is_empty(), "{gone}");
        }
    }

    #[test]
    fn the_vim_insert_keys_hold_no_emacs_key() {
        for mode in [Mode::Insert, Mode::Rename, Mode::Search] {
            for key in [
                "<C-a>", "<C-f>", "<C-k>", "<C-y>", "<C-t>", "<C-d>", "<C-j>", "<M-b>", "<M-f>",
            ] {
                let bound = BINDINGS
                    .iter()
                    .any(|b| b.keys == key && b.active(mode, Surface::Session, Keymap::default()));
                assert!(!bound, "{mode:?} {key}");
            }
        }
        let mut s = vim(Mode::Insert);
        assert_eq!(
            s.feed("<C-w>", Surface::Session),
            vec![(Verb::Edit(Edit::Erase(Motion::WordPrev)), 1)]
        );
        assert_eq!(s.feed("<C-c>", Surface::Session), vec![(Verb::Normal, 1)]);
    }
}
