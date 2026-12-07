use madori::event::{KeyCode, Modifiers};

pub use crate::picker::search::{Direction, Search};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Insert,
    Normal,
    Search,
}

impl Mode {
    #[must_use]
    pub fn tag(self) -> &'static str {
        match self {
            Self::Insert => "INSERT",
            Self::Normal => "NORMAL",
            Self::Search => "SEARCH",
        }
    }

    #[must_use]
    pub fn types(self) -> bool {
        matches!(self, Self::Insert | Self::Search)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    Session,
    Dir,
    Recovery,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verb {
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
    Insert,
    Normal,
    Delete,
    Rename,
    Reattach,
    Yank,
    Repeat,
    Mark(char),
    Jump(char),
    Backspace,
    DeleteWord,
    ClearQuery,
    Push(String),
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
        matches!(self, Self::Delete | Self::Rename)
    }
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
    Insert,
    Normal,
    Delete,
    Rename,
    Reattach,
    Yank,
    Repeat,
    Mark,
    Jump,
    Backspace,
    DeleteWord,
    ClearQuery,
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

impl Kind {
    #[must_use]
    pub fn rank(self) -> u8 {
        match self {
            Self::Down | Self::Up => 0,
            Self::Accept | Self::Confirm => 1,
            Self::Search | Self::SearchBack => 2,
            Self::Next | Self::Prev => 3,
            Self::Close | Self::Normal | Self::Cancel => 4,
            Self::Insert => 5,
            Self::First | Self::Last | Self::Older | Self::Newer => 6,
            Self::HalfDown | Self::HalfUp => 7,
            Self::PageDown | Self::PageUp => 8,
            Self::Star | Self::Hash => 9,
            Self::Delete => 10,
            Self::Rename => 11,
            Self::Yank => 12,
            Self::Repeat => 13,
            Self::Mark => 14,
            Self::Jump => 15,
            Self::DeleteWord => 16,
            Self::ClearQuery => 17,
            Self::Reattach => 18,
            Self::Backspace => 19,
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
            Self::Insert => crate::picker::card::INSERT.symbol,
            Self::Normal => crate::picker::card::NORMAL.symbol,
            Self::Delete => "\u{2326}",
            Self::Rename => "\u{2254}",
            Self::Reattach => "\u{2299}",
            Self::Yank => "\u{22a1}",
            Self::Repeat => "\u{21aa}",
            Self::Mark => "\u{25c8}",
            Self::Jump => "\u{2197}",
            Self::Backspace | Self::DeleteWord => "\u{232b}",
            Self::ClearQuery => "\u{2205}",
            Self::Search | Self::SearchBack => "\u{f002}",
            Self::Next | Self::Prev => "\u{f0dc}",
            Self::Star | Self::Hash => "\u{f002}",
            Self::Confirm => "\u{2713}",
            Self::Cancel => "\u{2715}",
            Self::Older | Self::Newer => "\u{f1da}",
        }
    }

    fn verb(self, arg: Option<char>) -> Verb {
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
            Self::Insert => Verb::Insert,
            Self::Normal => Verb::Normal,
            Self::Delete => Verb::Delete,
            Self::Rename => Verb::Rename,
            Self::Reattach => Verb::Reattach,
            Self::Yank => Verb::Yank,
            Self::Repeat => Verb::Repeat,
            Self::Mark => Verb::Mark(arg.unwrap_or('a')),
            Self::Jump => Verb::Jump(arg.unwrap_or('a')),
            Self::Backspace => Verb::Backspace,
            Self::DeleteWord => Verb::DeleteWord,
            Self::ClearQuery => Verb::ClearQuery,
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
pub struct Binding {
    pub mode: Mode,
    pub keys: &'static str,
    pub kind: Kind,
    pub help: &'static str,
    pub session_only: bool,
}

const fn bind(mode: Mode, keys: &'static str, kind: Kind, help: &'static str) -> Binding {
    Binding {
        mode,
        keys,
        kind,
        help,
        session_only: false,
    }
}

const fn session(mode: Mode, keys: &'static str, kind: Kind, help: &'static str) -> Binding {
    Binding {
        mode,
        keys,
        kind,
        help,
        session_only: true,
    }
}

const ARG: &str = "{a-z}";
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
use Mode::{Insert as I, Normal as N, Search as S};

pub const BINDINGS: &[Binding] = &[
    bind(I, "<Esc>", K::Normal, "normal"),
    bind(I, "<C-[>", K::Normal, ""),
    bind(I, "<CR>", K::Accept, "open"),
    bind(I, "<C-j>", K::Down, "move"),
    bind(I, "<C-k>", K::Up, "move"),
    bind(I, "<C-n>", K::Down, ""),
    bind(I, "<Down>", K::Down, ""),
    bind(I, "<C-p>", K::Up, ""),
    bind(I, "<Up>", K::Up, ""),
    bind(I, "<BS>", K::Backspace, ""),
    bind(I, "<C-w>", K::DeleteWord, "word"),
    bind(I, "<C-u>", K::ClearQuery, "clear"),
    bind(I, "<C-s>", K::Close, ""),
    bind(I, "<Home>", K::First, ""),
    bind(I, "<End>", K::Last, ""),
    bind(I, "<PageDown>", K::PageDown, ""),
    bind(I, "<PageUp>", K::PageUp, ""),
    session(I, "<C-d>", K::Delete, ""),
    session(I, "<C-e>", K::Rename, ""),
    session(I, "<C-r>", K::Reattach, ""),
    bind(N, "<Esc>", K::Close, "close"),
    bind(N, "q", K::Close, "close"),
    bind(N, "<C-[>", K::Close, ""),
    bind(N, "<C-s>", K::Close, ""),
    bind(N, "j", K::Down, "move"),
    bind(N, "k", K::Up, "move"),
    bind(N, "<Down>", K::Down, ""),
    bind(N, "<Up>", K::Up, ""),
    bind(N, "<C-n>", K::Down, ""),
    bind(N, "<C-p>", K::Up, ""),
    bind(N, "gg", K::First, "first/last"),
    bind(N, "G", K::Last, "first/last"),
    bind(N, "<Home>", K::First, ""),
    bind(N, "<End>", K::Last, ""),
    bind(N, "J", K::HalfDown, "half page"),
    bind(N, "K", K::HalfUp, "half page"),
    bind(N, "<C-d>", K::HalfDown, "half page"),
    bind(N, "<C-u>", K::HalfUp, "half page"),
    bind(N, "<Space>", K::PageDown, "page"),
    bind(N, "<C-f>", K::PageDown, "page"),
    bind(N, "<C-b>", K::PageUp, "page"),
    bind(N, "<PageDown>", K::PageDown, ""),
    bind(N, "<PageUp>", K::PageUp, ""),
    bind(N, "l", K::Accept, "open"),
    bind(N, "<CR>", K::Accept, "open"),
    bind(N, "i", K::Insert, "filter"),
    bind(N, "a", K::Insert, "filter"),
    bind(N, "/", K::Search, "search"),
    bind(N, "?", K::SearchBack, "search"),
    bind(N, "n", K::Next, "match"),
    bind(N, "N", K::Prev, "match"),
    bind(N, "*", K::Star, "name"),
    bind(N, "#", K::Hash, "name"),
    session(N, "dd", K::Delete, "delete"),
    session(N, "cw", K::Rename, "rename"),
    session(N, "r", K::Rename, "rename"),
    session(N, "yy", K::Yank, "yank"),
    session(N, ".", K::Repeat, "repeat"),
    session(N, "m{a-z}", K::Mark, "mark"),
    session(N, "'{a-z}", K::Jump, "jump"),
    session(N, "`{a-z}", K::Jump, "jump"),
    session(N, "<C-r>", K::Reattach, ""),
    bind(S, "<CR>", K::Confirm, "find"),
    bind(S, "<Esc>", K::Cancel, "cancel"),
    bind(S, "<C-[>", K::Cancel, ""),
    bind(S, "<C-c>", K::Cancel, ""),
    bind(S, "<C-p>", K::Older, "history"),
    bind(S, "<C-n>", K::Newer, "history"),
    bind(S, "<Up>", K::Older, ""),
    bind(S, "<Down>", K::Newer, ""),
    bind(S, "<BS>", K::Backspace, ""),
    bind(S, "<C-w>", K::DeleteWord, "word"),
    bind(S, "<C-u>", K::ClearQuery, "clear"),
    bind(S, "<C-s>", K::Close, ""),
];

pub const RENAME_BINDINGS: &[Binding] = &[
    bind(I, "<C-w>", K::DeleteWord, "word"),
    bind(I, "<C-u>", K::ClearQuery, "clear"),
];

#[must_use]
pub fn token(key: KeyCode, text: Option<&str>, mods: Modifiers) -> Option<String> {
    let ctrl = mods.ctrl && !mods.meta && !mods.alt;
    let named = match key {
        KeyCode::Space | KeyCode::Char(' ') if !ctrl && !mods.meta && !mods.alt => Some(SPACE),
        KeyCode::Escape => Some("<Esc>"),
        KeyCode::Enter => Some("<CR>"),
        KeyCode::Backspace => Some("<BS>"),
        KeyCode::Up => Some("<Up>"),
        KeyCode::Down => Some("<Down>"),
        KeyCode::Home => Some("<Home>"),
        KeyCode::End => Some("<End>"),
        KeyCode::PageUp => Some("<PageUp>"),
        KeyCode::PageDown => Some("<PageDown>"),
        _ => None,
    };
    if let Some(n) = named {
        return Some(n.to_owned());
    }
    if let KeyCode::Char(c) = key {
        if ctrl {
            return Some(format!("<C-{}>", c.to_ascii_lowercase()));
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

fn split(keys: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = keys;
    while !rest.is_empty() {
        if rest.starts_with(ARG) {
            out.push(ARG.to_owned());
            rest = &rest[ARG.len()..];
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

enum Match {
    Full(Kind, Option<char>),
    Prefix,
    None,
}

fn lookup(table: &[Binding], mode: Mode, surface: Surface, seq: &[String]) -> Match {
    let mut prefix = false;
    for b in table {
        if b.mode != mode || (b.session_only && surface != Surface::Session) {
            continue;
        }
        let want = split(b.keys);
        let mut arg = None;
        let mut ok = true;
        for (i, tok) in seq.iter().enumerate() {
            match want.get(i) {
                Some(w) if w == ARG => {
                    let mut cs = tok.chars();
                    match (cs.next(), cs.next()) {
                        (Some(c), None) if c.is_ascii_lowercase() => arg = Some(c),
                        _ => ok = false,
                    }
                }
                Some(w) if w == tok => {}
                _ => ok = false,
            }
            if !ok {
                break;
            }
        }
        if !ok {
            continue;
        }
        if seq.len() == want.len() {
            return Match::Full(b.kind, arg);
        }
        if seq.len() < want.len() {
            prefix = true;
        }
    }
    if prefix { Match::Prefix } else { Match::None }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VimState {
    pub mode: Mode,
    pending: Vec<String>,
    count: Option<usize>,
    last_change: Option<(Verb, usize)>,
    pub search: Search,
}

impl VimState {
    #[must_use]
    pub fn opened() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn reopened(&self) -> Self {
        Self {
            search: self.search.reopened(),
            ..Self::default()
        }
    }

    fn prompt(&mut self, kind: Kind, token: &str) -> Vec<(Verb, usize)> {
        let edit = |s: &mut Search, f: &dyn Fn(&mut String)| {
            s.edit(|t| f(t));
            vec![(Verb::SearchEdit, 1)]
        };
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
                let mut out = self.prompt(Kind::Cancel, token);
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
                    .is_some_and(|p| p.text.is_empty())
                {
                    return self.prompt(Kind::Cancel, token);
                }
                edit(&mut self.search, &|t| {
                    t.pop();
                })
            }
            Kind::DeleteWord => edit(&mut self.search, &|t| {
                let keep = t.chars().count() - word_cut(t);
                *t = t.chars().take(keep).collect();
            }),
            Kind::ClearQuery => edit(&mut self.search, &String::clear),
            _ => Vec::new(),
        }
    }

    #[must_use]
    pub fn pending(&self) -> String {
        let count = self.count.map(|c| c.to_string()).unwrap_or_default();
        format!("{count}{}", self.pending.concat())
    }

    pub fn feed(&mut self, token: &str, surface: Surface) -> Vec<(Verb, usize)> {
        let mode = if surface == Surface::Recovery && self.mode == Mode::Insert {
            Mode::Normal
        } else {
            self.mode
        };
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
        match lookup(BINDINGS, mode, surface, &self.pending) {
            Match::Prefix => Vec::new(),
            Match::Full(kind, arg) => {
                let n = self.count.take().unwrap_or(1);
                self.pending.clear();
                if mode == Mode::Search {
                    return self.prompt(kind, token);
                }
                let verb = kind.verb(arg);
                match verb {
                    Verb::SearchOpen(dir) => {
                        self.mode = Mode::Search;
                        self.search.open(dir);
                        vec![(verb, 1)]
                    }
                    Verb::Insert => {
                        self.mode = Mode::Insert;
                        vec![(Verb::Insert, 1)]
                    }
                    Verb::Normal => {
                        self.mode = Mode::Normal;
                        vec![(Verb::Normal, 1)]
                    }
                    Verb::Repeat => self.last_change.clone().into_iter().collect(),
                    v => {
                        if v.is_change() {
                            self.last_change = Some((v.clone(), n));
                        }
                        vec![(v, n)]
                    }
                }
            }
            Match::None => {
                self.pending.clear();
                self.count = None;
                match (mode, typed(token)) {
                    (Mode::Insert, Some(text)) => vec![(Verb::Push(text.to_owned()), 1)],
                    (Mode::Search, Some(text)) => {
                        self.search.edit(|t| t.push_str(text));
                        vec![(Verb::SearchEdit, 1)]
                    }
                    _ => Vec::new(),
                }
            }
        }
    }
}

#[must_use]
pub fn rename_verb(token: &str) -> Option<Verb> {
    let seq = [token.to_owned()];
    match lookup(RENAME_BINDINGS, Mode::Insert, Surface::Session, &seq) {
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
            || matches!((cs.next(), cs.next()), (Some(c), None) if c.is_uppercase() || SHIFTED.contains(c))
    });
    (tokens.len(), chord, keys.len())
}

fn help_groups(mode: Mode, surface: Surface) -> Vec<(&'static str, Kind, Vec<&'static str>)> {
    let mut groups: Vec<(&'static str, Kind, Vec<&'static str>)> = Vec::new();
    for b in BINDINGS {
        if b.mode != mode || b.help.is_empty() || (b.session_only && surface != Surface::Session) {
            continue;
        }
        match groups.iter_mut().find(|(h, _, _)| *h == b.help) {
            Some((_, kind, keys)) => {
                keys.push(b.keys);
                if b.kind.rank() < kind.rank() {
                    *kind = b.kind;
                }
            }
            None => groups.push((b.help, b.kind, vec![b.keys])),
        }
    }
    for (_, _, keys) in &mut groups {
        keys.sort_by_key(|k| reach(k));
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
    help_groups(mode, surface)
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

#[must_use]
pub fn word_cut(text: &str) -> usize {
    let trimmed = text.trim_end();
    let spaces = text.chars().count() - trimmed.chars().count();
    let word = trimmed
        .chars()
        .rev()
        .take_while(|c| !c.is_whitespace())
        .count();
    spaces + word
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    fn feed_all(state: &mut VimState, keys: &str, surface: Surface) -> Vec<(Verb, usize)> {
        split(keys)
            .into_iter()
            .flat_map(|t| {
                let t = if t == ARG { "a".to_owned() } else { t };
                state.feed(&t, surface)
            })
            .collect()
    }

    fn in_mode(mode: Mode) -> VimState {
        VimState {
            mode,
            ..VimState::default()
        }
    }

    #[test]
    fn every_binding_in_the_table_produces_its_verb() {
        for b in BINDINGS.iter().filter(|b| b.mode != Mode::Search) {
            let surface = Surface::Session;
            let mut s = in_mode(b.mode);
            let got = feed_all(&mut s, b.keys, surface);
            let want = match b.kind {
                Kind::Repeat => Vec::new(),
                k => vec![(k.verb(Some('a')), 1)],
            };
            assert_eq!(got, want, "{:?} {:?}", b.mode, b.keys);
        }
    }

    #[test]
    fn the_session_only_verbs_do_nothing_on_the_dir_picker() {
        for b in BINDINGS
            .iter()
            .filter(|b| b.session_only && b.mode == Mode::Normal)
        {
            let mut s = in_mode(Mode::Normal);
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
    fn i_and_a_return_to_insert() {
        for k in ["i", "a"] {
            let mut s = in_mode(Mode::Normal);
            assert_eq!(s.feed(k, Surface::Session), vec![(Verb::Insert, 1)]);
            assert_eq!(s.mode, Mode::Insert, "{k}");
        }
    }

    #[test]
    fn slash_and_question_open_a_search_prompt_not_insert() {
        for (k, dir) in [("/", Direction::Forward), ("?", Direction::Backward)] {
            for surface in [Surface::Session, Surface::Dir, Surface::Recovery] {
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

    fn overlaps(a: &Binding, b: &Binding) -> bool {
        a.mode == b.mode
    }

    fn covers(short: &[String], long: &[String]) -> bool {
        short.len() <= long.len()
            && short.iter().zip(long).all(|(x, y)| {
                x == y
                    || (x == ARG
                        && y.chars().count() == 1
                        && y.chars().all(|c| c.is_ascii_lowercase()))
                    || (y == ARG
                        && x.chars().count() == 1
                        && x.chars().all(|c| c.is_ascii_lowercase()))
            })
    }

    #[test]
    fn no_binding_is_duplicated_or_shadowed_in_any_mode() {
        let mut faults = Vec::new();
        for (i, a) in BINDINGS.iter().enumerate() {
            for b in &BINDINGS[i + 1..] {
                if !overlaps(a, b) {
                    continue;
                }
                let (x, y) = (split(a.keys), split(b.keys));
                if covers(&x, &y) || covers(&y, &x) {
                    faults.push(format!("{:?}: {} vs {}", a.mode, a.keys, b.keys));
                }
            }
        }
        assert!(faults.is_empty(), "duplicate or shadowed: {faults:?}");
    }

    #[test]
    fn the_shadow_check_can_say_no() {
        let x = split("g");
        let y = split("gg");
        assert!(covers(&x, &y));
        assert!(covers(&split("m{a-z}"), &split("mq")));
        assert!(!covers(&split("dd"), &split("cw")));
    }

    #[test]
    fn typing_modes_bind_no_printable_key_and_normal_binds_no_count_digit() {
        for b in BINDINGS {
            let first = split(b.keys).remove(0);
            if b.mode.types() {
                assert!(
                    typed(&first).is_none(),
                    "{:?} {} would swallow a typed key",
                    b.mode,
                    b.keys
                );
            } else {
                assert!(
                    !first.starts_with(|c: char| c.is_ascii_digit()),
                    "{} is shadowed by the count prefix",
                    b.keys
                );
            }
        }
    }

    #[test]
    fn the_common_loop_needs_no_chord_in_normal_mode() {
        let best = |kind: Kind| {
            BINDINGS
                .iter()
                .filter(|b| b.mode == Mode::Normal && b.kind == kind)
                .map(|b| reach(b.keys))
                .min()
                .unwrap_or_else(|| panic!("{kind:?} is unbound"))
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
            let (tokens, _, _) = best(kind);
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
            assert!(!best(kind).1, "{kind:?} needs a chord");
        }
        let confirm = BINDINGS
            .iter()
            .find(|b| b.mode == Mode::Search && b.kind == Kind::Confirm)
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
    fn dot_repeats_the_last_change_with_its_count() {
        let mut s = in_mode(Mode::Normal);
        assert!(
            s.feed(".", Surface::Session).is_empty(),
            "nothing to repeat yet"
        );
        feed_all(&mut s, "2dd", Surface::Session);
        feed_all(&mut s, "j", Surface::Session);
        assert_eq!(s.feed(".", Surface::Session), vec![(Verb::Delete, 2)]);
    }

    #[test]
    fn marks_and_jumps_take_a_letter() {
        let mut s = in_mode(Mode::Normal);
        assert_eq!(
            feed_all(&mut s, "mq", Surface::Session),
            vec![(Verb::Mark('q'), 1)]
        );
        assert_eq!(
            feed_all(&mut s, "'q", Surface::Session),
            vec![(Verb::Jump('q'), 1)]
        );
        assert_eq!(
            feed_all(&mut s, "`z", Surface::Session),
            vec![(Verb::Jump('z'), 1)]
        );
        assert!(feed_all(&mut s, "m1", Surface::Session).is_empty());
    }

    #[test]
    fn the_recovery_menu_is_always_in_normal_mode() {
        let mut s = VimState::opened();
        assert_eq!(s.feed("j", Surface::Recovery), vec![(Verb::Down, 1)]);
        assert_eq!(s.feed("q", Surface::Recovery), vec![(Verb::Close, 1)]);
    }

    #[test]
    fn the_help_line_is_rendered_from_the_table() {
        let normal = help(Mode::Normal, Surface::Session);
        for b in BINDINGS
            .iter()
            .filter(|b| b.mode == Mode::Normal && !b.help.is_empty())
        {
            assert!(normal.contains(b.keys), "{} missing from {normal}", b.keys);
            assert!(normal.contains(b.help), "{} missing from {normal}", b.help);
        }
        assert!(normal.contains("j/k move"), "{normal}");
        assert!(normal.contains("/ ? search"), "{normal}");
        assert!(normal.contains("n/N match"), "{normal}");
        assert!(normal.contains("q/<Esc> close"), "{normal}");
        assert!(normal.contains("l/<CR> open"), "{normal}");
        assert!(normal.contains("i/a filter"), "{normal}");
        assert!(!normal.contains("/ filter"), "{normal}");
        assert!(
            normal.starts_with("j/k move  l/<CR> open  / ? search  n/N match"),
            "{normal}"
        );
        let search = help(Mode::Search, Surface::Session);
        assert!(search.starts_with("<CR> find"), "{search}");
        assert!(search.contains("<Esc> cancel"), "{search}");
        assert!(search.contains("<C-p>/<C-n> history"), "{search}");
        assert!(
            !help(Mode::Normal, Surface::Dir).contains("dd"),
            "no delete on dirs"
        );
        assert!(help(Mode::Insert, Surface::Session).contains("<Esc> normal"));
    }

    #[test]
    fn the_symbol_help_line_pairs_each_key_glyph_with_its_verb_glyph() {
        use crate::config::PickerLabels;
        let normal = help_in(Mode::Normal, Surface::Session, PickerLabels::Symbols);
        for b in BINDINGS
            .iter()
            .filter(|b| b.mode == Mode::Normal && !b.help.is_empty())
        {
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
                "\u{2303}j/\u{2303}k \u{2195}  \u{23ce} \u{2192}  \u{238b} \u{27e8}N\u{27e9}"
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
        let meta = Modifiers {
            meta: true,
            ..Modifiers::default()
        };
        assert_eq!(token(KeyCode::Char('c'), Some("c"), meta), None);
    }

    #[test]
    fn ctrl_w_cuts_one_word_and_its_trailing_space() {
        assert_eq!(word_cut("alpha beta"), 4);
        assert_eq!(word_cut("alpha beta  "), 6);
        assert_eq!(word_cut(""), 0);
        assert_eq!(rename_verb("<C-w>"), Some(Verb::DeleteWord));
        assert_eq!(rename_verb("<C-u>"), Some(Verb::ClearQuery));
        assert_eq!(rename_verb("x"), None);
    }
}
