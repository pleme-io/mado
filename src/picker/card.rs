use std::ops::Range;

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::config::PickerLabels;
use crate::picker::component::{LineRole, OverlayLine};
use crate::picker::keys::{Mode, Surface};
use crate::picker::search::View;
use crate::session_picker::{RowKind, SessionPickerRow};
use crate::terminal::Color;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Term {
    pub symbol: &'static str,
    pub word: &'static str,
}

impl Term {
    #[must_use]
    pub const fn new(symbol: &'static str, word: &'static str) -> Self {
        Self { symbol, word }
    }

    #[must_use]
    pub fn say(self, labels: PickerLabels) -> &'static str {
        match labels {
            PickerLabels::Symbols => self.symbol,
            PickerLabels::Words => self.word,
        }
    }
}

pub const PROMPT: &str = "\u{25b6}";
pub const CURSOR: &str = "\u{2588}";
pub const SESSION: Term = Term::new("\u{25b6}", "session");
pub const DIR: Term = Term::new("\u{2302}", "cd");
pub const INSERT: Term = Term::new("\u{27e8}I\u{27e9}", "INSERT");
pub const NORMAL: Term = Term::new("\u{27e8}N\u{27e9}", "NORMAL");
pub const SEARCH: Term = Term::new("\u{27e8}/\u{27e9}", "SEARCH");
pub const WRAP: Term = Term::new("\u{21a9}", "wrapped");
pub const CREATE: Term = Term::new("\u{2295} ", "\u{ff0b} create ");
pub const MORE: Term = Term::new("\u{2193}", "more");
pub const NOTHING: Term = Term::new("\u{2205}", "no matching directories");
pub const OFF: Term = Term::new(
    "\u{2298}  tear.session_switching = true",
    "session switching disabled \u{2014} set tear.session_switching = true",
);
pub const EMPTY: Term = Term::new(
    "\u{2205}  type a name, \u{23ce} \u{2295}",
    "type a name to create a session",
);
pub const NOTICE: Term = Term::new("\u{26a0}", "\u{26a0}");
pub const ELLIPSIS: &str = "\u{2026}";
pub const SEPARATOR: &str = "/";
pub const HOME: &str = "~";

pub const TERMS: &[Term] = &[
    SESSION, DIR, INSERT, NORMAL, SEARCH, WRAP, CREATE, MORE, NOTHING, OFF, EMPTY, NOTICE,
];

pub const CTRL: &str = "\u{2303}";

pub const KEYS: &[(&str, &str)] = &[
    ("<Esc>", "\u{238b}"),
    ("<CR>", "\u{23ce}"),
    ("<BS>", "\u{232b}"),
    ("<Up>", "\u{2191}"),
    ("<Down>", "\u{2193}"),
    ("<PageUp>", "\u{21de}"),
    ("<PageDown>", "\u{21df}"),
    ("<Home>", "\u{2196}"),
    ("<End>", "\u{2198}"),
    ("<Space>", "\u{2423}"),
];

pub const NAME_COLUMN_MAX: usize = 40;

#[must_use]
pub fn key(token: &str) -> String {
    if let Some((_, glyph)) = KEYS.iter().find(|(t, _)| *t == token) {
        return (*glyph).to_owned();
    }
    if let Some(letter) = token
        .strip_prefix("<C-")
        .and_then(|rest| rest.strip_suffix('>'))
    {
        return format!("{CTRL}{letter}");
    }
    token.to_owned()
}

#[must_use]
pub fn mode_term(mode: Mode) -> Term {
    match mode {
        Mode::Insert => INSERT,
        Mode::Normal => NORMAL,
        Mode::Search => SEARCH,
    }
}

#[must_use]
pub fn width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

fn spaces(n: usize) -> String {
    " ".repeat(n)
}

#[must_use]
pub fn right_aligned(left: &str, right: &str, cols: usize) -> String {
    if right.is_empty() {
        return left.to_owned();
    }
    let gap = cols.saturating_sub(width(left) + width(right)).max(2);
    format!("{left}{}{right}", spaces(gap))
}

#[must_use]
pub fn title(
    labels: PickerLabels,
    surface: Term,
    query: &str,
    mode: Option<Mode>,
    count: Option<(usize, usize)>,
    cols: usize,
) -> String {
    title_in(labels, surface, query, mode, count, cols, None)
}

#[must_use]
pub fn title_in(
    labels: PickerLabels,
    surface: Term,
    query: &str,
    mode: Option<Mode>,
    count: Option<(usize, usize)>,
    cols: usize,
    search: Option<&View>,
) -> String {
    let shown = search
        .filter(|_| matches!(mode, Some(Mode::Normal | Mode::Search)))
        .and_then(View::shown);
    let wrapped = search.is_some_and(|v| v.wrapped) && mode == Some(Mode::Normal);
    let prompt_cursor = if mode == Some(Mode::Search) {
        CURSOR
    } else {
        ""
    };
    match labels {
        PickerLabels::Words => {
            let label = surface.word;
            let tail = shown
                .map(|s| {
                    let gap = if query.is_empty() { "" } else { "  " };
                    format!("{gap}{s}{prompt_cursor}")
                })
                .unwrap_or_default();
            let wrap = if wrapped {
                format!("  {}", WRAP.word)
            } else {
                String::new()
            };
            match mode {
                None => format!("{PROMPT} {label}  {query}{CURSOR}"),
                Some(Mode::Insert) => format!("{PROMPT} {label}  {query}{CURSOR}   INSERT"),
                Some(m) => format!("{PROMPT} {label}  {query}{tail}   {}{wrap}", m.tag()),
            }
        }
        PickerLabels::Symbols => {
            let cursor = if matches!(mode, Some(Mode::Normal | Mode::Search)) {
                ""
            } else {
                CURSOR
            };
            let mut left = format!("{} {query}{cursor}", surface.symbol);
            if let Some(s) = shown {
                if !query.is_empty() {
                    left.push_str("  ");
                }
                left.push_str(&s);
                left.push_str(prompt_cursor);
            }
            let mut right: Vec<String> = Vec::new();
            if let Some((at, total)) = count.filter(|(_, total)| *total > 0) {
                right.push(format!("{}{SEPARATOR}{total}", (at + 1).min(total)));
            }
            if wrapped {
                right.push(WRAP.symbol.to_owned());
            }
            if let Some(m) = mode {
                right.push(mode_term(m).symbol.to_owned());
            }
            right_aligned(&left, &right.join("  "), cols)
        }
    }
}

#[must_use]
pub fn session_haystacks(labels: PickerLabels, results: &[SessionPickerRow]) -> Vec<String> {
    let name_col = name_column(results);
    results
        .iter()
        .map(|r| session_row(labels, r, name_col).0)
        .collect()
}

#[must_use]
pub fn dir_haystacks(
    labels: PickerLabels,
    results: &[(std::path::PathBuf, f64)],
    home: Option<&std::path::Path>,
) -> Vec<String> {
    results
        .iter()
        .map(|(p, _)| dir_row(labels, p, home).0)
        .collect()
}

#[must_use]
pub fn session_name(label: &str) -> String {
    let name = split_name(label).map_or(label, |(name, _)| name);
    let words: Vec<&str> = name.split_whitespace().collect();
    let first = words
        .iter()
        .position(|w| w.chars().any(char::is_alphanumeric))
        .unwrap_or(words.len());
    words[first..].join(" ")
}

#[must_use]
pub fn found(search: Option<&View>, text: &str, offset: usize) -> Vec<usize> {
    search
        .and_then(|v| v.pattern.as_deref())
        .map(|p| {
            crate::picker::search::positions(p, text)
                .into_iter()
                .map(|i| i + offset)
                .collect()
        })
        .unwrap_or_default()
}

#[must_use]
pub fn more(labels: PickerLabels, below: usize, cols: usize) -> String {
    match labels {
        PickerLabels::Words => format!("  {ELLIPSIS} +{below} more"),
        PickerLabels::Symbols => right_aligned("", &format!("+{below} {}", MORE.symbol), cols),
    }
}

#[must_use]
pub fn hint(labels: PickerLabels, term: Term) -> String {
    match labels {
        PickerLabels::Words => format!("  ({})", term.word),
        PickerLabels::Symbols => format!("  {}", term.symbol),
    }
}

#[must_use]
pub fn no_match(labels: PickerLabels, query: &str) -> String {
    match labels {
        PickerLabels::Symbols if !query.trim().is_empty() => {
            format!("  {}  \u{201c}{}\u{201d}", NOTHING.symbol, query.trim())
        }
        _ => hint(labels, NOTHING),
    }
}

fn split_name(label: &str) -> Option<(&str, &str)> {
    label.rsplit_once("  ")
}

fn names_a_session(kind: &RowKind) -> bool {
    matches!(kind, RowKind::Switch(_) | RowKind::Instantiate(_))
}

#[must_use]
pub fn name_column(results: &[SessionPickerRow]) -> usize {
    results
        .iter()
        .filter(|r| names_a_session(&r.kind))
        .filter_map(|r| split_name(&r.label).map(|(name, _)| width(name)))
        .max()
        .unwrap_or(0)
        .min(NAME_COLUMN_MAX)
}

#[must_use]
pub fn session_row(
    labels: PickerLabels,
    row: &SessionPickerRow,
    name_col: usize,
) -> (String, Option<Range<usize>>) {
    if let (
        PickerLabels::Symbols,
        RowKind::Create(crate::session_picker::CreateSpec::Named { .. }),
    ) = (labels, &row.kind)
    {
        if let Some(name) = row.label.strip_prefix(CREATE.word) {
            return (format!("{}{name}", CREATE.symbol), None);
        }
    }
    if !names_a_session(&row.kind) {
        return (row.label.clone(), None);
    }
    let Some((name, base)) = split_name(&row.label) else {
        return (row.label.clone(), None);
    };
    let gap = match labels {
        PickerLabels::Words => 2,
        PickerLabels::Symbols => (name_col + 2).saturating_sub(width(name)).max(2),
    };
    let text = format!("{name}{}{base}", spaces(gap));
    let start = name.chars().count() + gap;
    let end = text.chars().count();
    (text, Some(start..end))
}

#[must_use]
pub fn dir_row(
    labels: PickerLabels,
    path: &std::path::Path,
    home: Option<&std::path::Path>,
) -> (String, Option<Range<usize>>) {
    let shown = match (labels, home) {
        (PickerLabels::Symbols, Some(home)) if home.as_os_str().len() > 1 => {
            match path.strip_prefix(home) {
                Ok(rest) if rest.as_os_str().is_empty() => HOME.to_owned(),
                Ok(rest) => format!("{HOME}/{}", rest.display()),
                Err(_) => path.display().to_string(),
            }
        }
        _ => path.display().to_string(),
    };
    let parent = shown
        .rfind('/')
        .map_or(0, |at| shown[..=at].chars().count());
    let dim = (parent > 0).then_some(0..parent);
    (shown, dim)
}

fn shift(range: Option<Range<usize>>, by: usize) -> Option<Range<usize>> {
    range.map(|r| r.start + by..r.end + by)
}

pub struct SessionCard<'a> {
    pub labels: PickerLabels,
    pub mode: Option<Mode>,
    pub query: &'a str,
    pub results: &'a [SessionPickerRow],
    pub selected: usize,
    pub shown: Range<usize>,
    pub below: usize,
    pub disabled: bool,
    pub notice: Option<&'a str>,
    pub footer: Option<&'a str>,
    pub max_cols: usize,
    pub search: Option<&'a View>,
}

fn card_cols(lines: &[OverlayLine], max_cols: usize) -> usize {
    lines
        .iter()
        .map(|l| width(&l.text))
        .max()
        .unwrap_or(0)
        .min(max_cols)
}

fn highlights(query: &str, text: &str) -> Vec<usize> {
    if query.trim().is_empty() {
        Vec::new()
    } else {
        praca::index::fuzzy_indices(query, text)
            .map(|(_, p)| p)
            .unwrap_or_default()
    }
}

fn help_line(labels: PickerLabels, mode: Option<Mode>, surface: Surface) -> Option<OverlayLine> {
    mode.map(|m| {
        OverlayLine::new(
            format!("  {}", crate::picker::keys::help_in(m, surface, labels)),
            LineRole::Hint,
        )
    })
}

impl SessionCard<'_> {
    pub fn lines(
        &self,
        shade: &mut dyn FnMut(&SessionPickerRow) -> (u8, Option<Color>),
    ) -> Vec<OverlayLine> {
        let labels = self.labels;
        let mut body: Vec<OverlayLine> = Vec::new();
        if let Some(msg) = self.notice {
            body.push(OverlayLine::new(
                format!("  {} {msg}", NOTICE.say(labels)),
                LineRole::Hint,
            ));
        }
        let mut more_at = None;
        if self.disabled {
            body.push(OverlayLine::new(hint(labels, OFF), LineRole::Hint));
        } else if self.results.is_empty() {
            body.push(OverlayLine::new(hint(labels, EMPTY), LineRole::Hint));
        } else {
            let name_col = name_column(self.results);
            let start = self.shown.start;
            for (i, row) in self.results[self.shown.clone()].iter().enumerate() {
                let abs = start + i;
                let (marker, role) = if abs == self.selected {
                    (crate::picker::component::MARKER, LineRole::Selected)
                } else {
                    (crate::picker::component::UNMARKED, LineRole::Row)
                };
                let (alpha, color) = shade(row);
                let (rest, dim) = session_row(labels, row, name_col);
                let text = format!("{marker}{rest}");
                let lit = highlights(self.query, &text);
                let hl = found(self.search, &rest, marker.chars().count());
                body.push(
                    OverlayLine::new(text, role)
                        .with_alpha(alpha)
                        .with_color(color)
                        .with_highlights(lit)
                        .with_found(hl)
                        .with_dim(shift(dim, marker.chars().count()))
                        .with_row(abs),
                );
            }
            if self.below > 0 {
                more_at = Some(body.len());
                body.push(OverlayLine::new(String::new(), LineRole::Hint));
            }
        }
        if let Some(f) = self.footer {
            body.push(OverlayLine::new(format!("  {f}"), LineRole::Hint));
        }
        let help = help_line(labels, self.mode, Surface::Session);
        let mut measured: Vec<OverlayLine> = body.clone();
        measured.extend(help.clone());
        let cols = card_cols(&measured, self.max_cols);
        if let Some(at) = more_at {
            body[at].text = more(labels, self.below, cols);
        }
        let count = (!self.disabled).then_some((self.selected, self.results.len()));
        let mut lines = Vec::with_capacity(body.len() + 2);
        lines.push(OverlayLine::new(
            title_in(
                labels,
                SESSION,
                self.query,
                self.mode,
                count,
                cols,
                self.search,
            ),
            LineRole::Title,
        ));
        lines.extend(body);
        lines.extend(help);
        lines
    }
}

pub struct DirCard<'a> {
    pub labels: PickerLabels,
    pub mode: Option<Mode>,
    pub query: &'a str,
    pub results: &'a [(std::path::PathBuf, f64)],
    pub selected: usize,
    pub home: Option<&'a std::path::Path>,
    pub max_cols: usize,
    pub search: Option<&'a View>,
}

impl DirCard<'_> {
    #[must_use]
    pub fn lines(&self) -> Vec<OverlayLine> {
        let labels = self.labels;
        let mut body: Vec<OverlayLine> = Vec::new();
        if self.results.is_empty() {
            body.push(OverlayLine::new(
                no_match(labels, self.query),
                LineRole::Hint,
            ));
        } else {
            for (i, (path, _)) in self.results.iter().enumerate() {
                let (marker, role) = if i == self.selected {
                    (crate::picker::component::MARKER, LineRole::Selected)
                } else {
                    (crate::picker::component::UNMARKED, LineRole::Row)
                };
                let (rest, dim) = dir_row(labels, path, self.home);
                let hl = found(self.search, &rest, marker.chars().count());
                body.push(
                    OverlayLine::new(format!("{marker}{rest}"), role)
                        .with_found(hl)
                        .with_dim(shift(dim, marker.chars().count()))
                        .with_row(i),
                );
            }
        }
        let help = help_line(labels, self.mode, Surface::Dir);
        let mut measured = body.clone();
        measured.extend(help.clone());
        let cols = card_cols(&measured, self.max_cols);
        let count = Some((self.selected, self.results.len()));
        let mut lines = Vec::with_capacity(body.len() + 2);
        lines.push(OverlayLine::new(
            title_in(labels, DIR, self.query, self.mode, count, cols, self.search),
            LineRole::Title,
        ));
        lines.extend(body);
        lines.extend(help);
        lines
    }
}

#[must_use]
pub fn glyphs() -> Vec<char> {
    let mut out: Vec<char> = Vec::new();
    let mut take = |s: &str| {
        for c in s.chars() {
            if !c.is_ascii() && !out.contains(&c) {
                out.push(c);
            }
        }
    };
    take(PROMPT);
    take(CURSOR);
    take(ELLIPSIS);
    take(CTRL);
    for t in TERMS {
        take(t.symbol);
    }
    for (_, g) in KEYS {
        take(g);
    }
    for b in crate::picker::keys::BINDINGS
        .iter()
        .chain(crate::picker::keys::RENAME_BINDINGS)
    {
        take(b.kind.glyph());
    }
    take(crate::picker::component::MARKER);
    take("\u{201c}\u{201d}");
    take(tear_picker::badge::LIVE_GLYPH);
    take(tear_picker::badge::LATENT_GLYPH);
    for g in crate::board_row::CHROME {
        take(g);
    }
    out
}

#[must_use]
pub fn char_width(c: char) -> usize {
    UnicodeWidthChar::width(c).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board_row::{BoardRow, State, Tier};
    use crate::session_picker::CreateSpec;
    use tear_types::{DefinitionId, SessionId};

    fn switch(label: &str) -> SessionPickerRow {
        SessionPickerRow {
            label: label.to_owned(),
            kind: RowKind::Switch(SessionId::from_seed(label)),
            urgency: None,
        }
    }

    fn board() -> Vec<SessionPickerRow> {
        let mut rows = vec![
            switch("\u{25cf} \u{1f30a} tide  mado"),
            switch("\u{25cf} \u{1f98a} fox  tear"),
            switch("\u{25cf} \u{1f419} octo-billing  billing-service"),
            SessionPickerRow {
                label: "\u{25cb} \u{1f332} pine  nix".to_owned(),
                kind: RowKind::Instantiate(DefinitionId::from_project(std::path::Path::new(
                    "/code/nix",
                ))),
                urgency: None,
            },
        ];
        let band = crate::board_row::render_aligned(&[
            BoardRow {
                state: State::Latent,
                body: "\u{1f415} api p99 over budget".to_owned(),
                origin: Some("datadog:acme".to_owned()),
                tier: Tier::Critical,
                detail: None,
                repeats: 3,
                age: Some("2h".to_owned()),
            },
            BoardRow {
                state: State::Working,
                body: "\u{1f3ab} PLEME-12 parser panics".to_owned(),
                origin: None,
                tier: Tier::Calm,
                detail: Some("blue".to_owned()),
                repeats: 0,
                age: Some("3w".to_owned()),
            },
        ]);
        rows.extend(band.into_iter().map(|label| SessionPickerRow {
            kind: RowKind::Suggestion(crate::suggest::SuggestionId::derive(
                crate::suggest::SourceKind::TendRepos,
                &label,
            )),
            label,
            urgency: None,
        }));
        rows
    }

    fn create(name: &str) -> SessionPickerRow {
        SessionPickerRow {
            label: format!("\u{ff0b} create {name}"),
            kind: RowKind::Create(CreateSpec::Named {
                name: name.to_owned(),
            }),
            urgency: None,
        }
    }

    fn card<'a>(
        labels: PickerLabels,
        mode: Option<Mode>,
        query: &'a str,
        results: &'a [SessionPickerRow],
        shown: Range<usize>,
        below: usize,
    ) -> Vec<OverlayLine> {
        SessionCard {
            labels,
            mode,
            query,
            results,
            selected: 1,
            shown,
            below,
            disabled: false,
            notice: None,
            footer: Some("\u{26a0} grafana-alerts\u{2717} 2\u{25cc}"),
            max_cols: 96,
            search: None,
        }
        .lines(&mut |_| (255, None))
    }

    fn searched<'a>(
        labels: PickerLabels,
        mode: Mode,
        results: &'a [SessionPickerRow],
        selected: usize,
        search: &'a View,
    ) -> Vec<OverlayLine> {
        SessionCard {
            labels,
            mode: Some(mode),
            query: "",
            results,
            selected,
            shown: 0..results.len(),
            below: 0,
            disabled: false,
            notice: None,
            footer: None,
            max_cols: 96,
            search: Some(search),
        }
        .lines(&mut |_| (255, None))
    }

    fn render(lines: &[OverlayLine]) -> String {
        lines
            .iter()
            .map(|l| {
                let mark = match l.role {
                    LineRole::Title => "T",
                    LineRole::Selected => "*",
                    LineRole::Row => " ",
                    LineRole::Hint => "-",
                };
                let mut out = format!("{mark}|{}", l.text.trim_end());
                if !l.found.is_empty() {
                    let under: String = l
                        .text
                        .chars()
                        .enumerate()
                        .map(|(i, c)| {
                            if l.found.contains(&i) {
                                "^".repeat(char_width(c).max(1))
                            } else {
                                " ".repeat(char_width(c))
                            }
                        })
                        .collect();
                    out.push_str(&format!("\n/|{}", under.trim_end()));
                }
                out
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn snapshot(labels: PickerLabels) -> String {
        let rows = board();
        let created = [create("billing")];
        let paths: Vec<(std::path::PathBuf, f64)> = [
            "/home/op/code/github/pleme-io/mado",
            "/home/op/code/github/pleme-io/tear",
            "/home/op",
            "/etc/nix",
        ]
        .iter()
        .map(|p| (std::path::PathBuf::from(p), 1.0))
        .collect();
        let dir = |mode, query, results: &[(std::path::PathBuf, f64)]| {
            render(
                &DirCard {
                    labels,
                    mode,
                    query,
                    results,
                    selected: 0,
                    home: Some(std::path::Path::new("/home/op")),
                    max_cols: 96,
                    search: None,
                }
                .lines(),
            )
        };
        let disabled = SessionCard {
            labels,
            mode: None,
            query: "",
            results: &[],
            selected: 0,
            shown: 0..0,
            below: 0,
            disabled: true,
            notice: Some("tear refused the switch"),
            footer: None,
            max_cols: 96,
            search: None,
        }
        .lines(&mut |_| (255, None));
        let prompt = View {
            prompt: Some("/ti".to_owned()),
            pattern: Some("ti".to_owned()),
            wrapped: false,
        };
        let confirmed = View {
            prompt: None,
            pattern: Some("Mado".to_owned()),
            wrapped: true,
        };
        let lower = View {
            prompt: None,
            pattern: Some("mado".to_owned()),
            wrapped: false,
        };
        let dir_search = render(
            &DirCard {
                labels,
                mode: Some(Mode::Normal),
                query: "",
                results: &paths,
                selected: 0,
                home: Some(std::path::Path::new("/home/op")),
                max_cols: 96,
                search: Some(&lower),
            }
            .lines(),
        );
        [
            (
                "board, insert",
                render(&card(
                    labels,
                    Some(Mode::Insert),
                    "",
                    &rows,
                    0..rows.len(),
                    0,
                )),
            ),
            (
                "board scrolled, normal",
                render(&card(labels, Some(Mode::Normal), "", &rows, 0..4, 2)),
            ),
            (
                "board filtered, plain keys",
                render(&card(labels, None, "ti", &rows[..1], 0..1, 0)),
            ),
            (
                "no match creates",
                render(&card(
                    labels,
                    Some(Mode::Insert),
                    "billing",
                    &created,
                    0..1,
                    0,
                )),
            ),
            (
                "empty",
                render(&card(labels, Some(Mode::Insert), "", &[], 0..0, 0)),
            ),
            ("disabled with notice", render(&disabled)),
            ("dirs, insert", dir(Some(Mode::Insert), "", &paths)),
            ("dirs, no match", dir(Some(Mode::Insert), "zzz", &[])),
            (
                "search prompt, every row kept",
                render(&searched(labels, Mode::Search, &rows[..4], 0, &prompt)),
            ),
            (
                "search confirmed, smartcase finds nothing, wrapped",
                render(&searched(labels, Mode::Normal, &rows[..4], 0, &confirmed)),
            ),
            (
                "search confirmed, hlsearch",
                render(&searched(labels, Mode::Normal, &rows[..4], 0, &lower)),
            ),
            ("dirs searched, normal", dir_search),
        ]
        .iter()
        .map(|(name, body)| format!("## {name}\n{body}\n"))
        .collect::<Vec<_>>()
        .join("\n")
    }

    fn golden(labels: PickerLabels) {
        let name = match labels {
            PickerLabels::Symbols => "card-symbols.txt",
            PickerLabels::Words => "card-words.txt",
        };
        let path = format!(
            "{}/tests/fixtures/picker/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        let got = snapshot(labels);
        let want = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            got == want,
            "{path} differs; the card renders as:\n<<<\n{got}>>>"
        );
    }

    #[test]
    fn the_symbol_card_renders_as_its_golden() {
        golden(PickerLabels::Symbols);
    }

    #[test]
    fn the_word_card_renders_as_its_golden() {
        golden(PickerLabels::Words);
    }

    #[test]
    fn words_keep_the_previous_card_text() {
        assert_eq!(
            title(
                PickerLabels::Words,
                SESSION,
                "ti",
                Some(Mode::Insert),
                Some((0, 3)),
                80
            ),
            "\u{25b6} session  ti\u{2588}   INSERT"
        );
        assert_eq!(
            title(PickerLabels::Words, DIR, "", Some(Mode::Normal), None, 80),
            "\u{25b6} cd     NORMAL"
        );
        assert_eq!(
            title(PickerLabels::Words, SESSION, "", None, None, 80),
            "\u{25b6} session  \u{2588}"
        );
        assert_eq!(more(PickerLabels::Words, 4, 80), "  \u{2026} +4 more");
        assert_eq!(
            hint(PickerLabels::Words, EMPTY),
            "  (type a name to create a session)"
        );
        assert_eq!(
            hint(PickerLabels::Words, OFF),
            "  (session switching disabled \u{2014} set tear.session_switching = true)"
        );
        assert_eq!(
            no_match(PickerLabels::Words, "x"),
            "  (no matching directories)"
        );
        let rows = board();
        let name_col = name_column(&rows);
        for row in &rows {
            assert_eq!(session_row(PickerLabels::Words, row, name_col).0, row.label);
        }
        assert_eq!(
            session_row(PickerLabels::Words, &create("billing"), 0).0,
            "\u{ff0b} create billing"
        );
    }

    #[test]
    fn the_symbol_title_puts_count_and_mode_in_a_right_column() {
        let t = title(
            PickerLabels::Symbols,
            SESSION,
            "ti",
            Some(Mode::Insert),
            Some((1, 12)),
            40,
        );
        assert_eq!(width(&t), 40, "{t}");
        assert!(t.starts_with("\u{25b6} ti\u{2588}"), "{t}");
        assert!(t.ends_with("2/12  \u{27e8}I\u{27e9}"), "{t}");
        let n = title(
            PickerLabels::Symbols,
            SESSION,
            "ti",
            Some(Mode::Normal),
            Some((1, 12)),
            40,
        );
        assert!(
            !n.contains(CURSOR),
            "normal mode does not edit the filter: {n}"
        );
        assert!(n.ends_with("\u{27e8}N\u{27e9}"), "{n}");
        let prompt = View {
            prompt: Some("/fl".into()),
            pattern: Some("fl".into()),
            wrapped: false,
        };
        let p = title_in(
            PickerLabels::Symbols,
            SESSION,
            "",
            Some(Mode::Search),
            Some((1, 12)),
            40,
            Some(&prompt),
        );
        assert!(p.starts_with("\u{25b6} /fl\u{2588}"), "{p}");
        assert!(p.ends_with("\u{27e8}/\u{27e9}"), "{p}");
        let wrapped = View {
            prompt: None,
            pattern: Some("fl".into()),
            wrapped: true,
        };
        let w = title_in(
            PickerLabels::Symbols,
            SESSION,
            "",
            Some(Mode::Normal),
            Some((1, 12)),
            40,
            Some(&wrapped),
        );
        assert!(w.starts_with("\u{25b6} /fl "), "{w}");
        assert!(!w.contains(CURSOR), "{w}");
        assert!(w.ends_with("2/12  \u{21a9}  \u{27e8}N\u{27e9}"), "{w}");
        assert_eq!(
            title_in(
                PickerLabels::Symbols,
                SESSION,
                "ti",
                Some(Mode::Insert),
                Some((1, 12)),
                40,
                Some(&wrapped),
            ),
            title(
                PickerLabels::Symbols,
                SESSION,
                "ti",
                Some(Mode::Insert),
                Some((1, 12)),
                40
            ),
            "insert mode shows the filter, not the search"
        );
        let tight = title(
            PickerLabels::Symbols,
            SESSION,
            "a long filter",
            Some(Mode::Insert),
            None,
            4,
        );
        assert!(
            tight.contains("\u{2588}  \u{27e8}I\u{27e9}"),
            "a gap survives a narrow card: {tight}"
        );
        let a = title(
            PickerLabels::Symbols,
            SESSION,
            "",
            Some(Mode::Insert),
            Some((0, 3)),
            40,
        );
        let b = title(
            PickerLabels::Symbols,
            SESSION,
            "tide",
            Some(Mode::Insert),
            Some((0, 3)),
            40,
        );
        assert_eq!(width(&a), width(&b), "typing does not resize the card");
    }

    #[test]
    fn session_names_and_their_folders_form_two_columns() {
        let rows = board();
        let name_col = name_column(&rows);
        let starts: Vec<usize> = rows
            .iter()
            .filter(|r| names_a_session(&r.kind))
            .map(|r| {
                let (text, dim) = session_row(PickerLabels::Symbols, r, name_col);
                let dim = dim.expect("the folder is secondary text");
                let head: String = text.chars().take(dim.start).collect();
                assert_eq!(text.chars().count(), dim.end, "{text}");
                width(&head)
            })
            .collect();
        assert!(starts.windows(2).all(|w| w[0] == w[1]), "{starts:?}");
        assert_eq!(
            session_row(PickerLabels::Symbols, &create("billing"), name_col).0,
            "\u{2295} billing"
        );
    }

    #[test]
    fn star_takes_the_session_name_without_its_status_glyphs() {
        assert_eq!(session_name("\u{25cf} \u{1f30a} tide  mado"), "tide");
        assert_eq!(session_name("tide  mado"), "tide");
        assert_eq!(session_name("plain"), "plain");
        assert_eq!(session_name("\u{25cf}  x"), "");
    }

    #[test]
    fn the_search_haystack_is_the_text_the_row_shows() {
        let rows = board();
        let hay = session_haystacks(PickerLabels::Symbols, &rows);
        let lines = card(
            PickerLabels::Symbols,
            Some(Mode::Normal),
            "",
            &rows,
            0..rows.len(),
            0,
        );
        for (h, line) in hay.iter().zip(lines.iter().skip(1)) {
            assert!(line.text.ends_with(h.as_str()), "{h:?} vs {:?}", line.text);
        }
    }

    #[test]
    fn a_dir_row_abbreviates_home_and_dims_the_parent() {
        let home = std::path::Path::new("/home/op");
        let (text, dim) = dir_row(
            PickerLabels::Symbols,
            std::path::Path::new("/home/op/code/mado"),
            Some(home),
        );
        assert_eq!(text, "~/code/mado");
        assert_eq!(dim, Some(0..7));
        assert_eq!(dir_row(PickerLabels::Symbols, home, Some(home)).0, "~");
        let (words, dim) = dir_row(
            PickerLabels::Words,
            std::path::Path::new("/home/op/code/mado"),
            Some(home),
        );
        assert_eq!(words, "/home/op/code/mado");
        assert_eq!(dim, Some(0..14));
        assert_eq!(
            dir_row(
                PickerLabels::Symbols,
                std::path::Path::new("/etc/nix"),
                Some(home)
            )
            .0,
            "/etc/nix"
        );
    }

    #[test]
    fn key_tokens_become_key_glyphs() {
        assert_eq!(key("<Esc>"), "\u{238b}");
        assert_eq!(key("<CR>"), "\u{23ce}");
        assert_eq!(key("<C-d>"), "\u{2303}d");
        assert_eq!(key("gg"), "gg");
        assert_eq!(key("m{a-z}"), "m{a-z}");
    }

    #[test]
    fn every_card_glyph_is_in_the_shipped_font() {
        use glyphon::fontdb::{Family, Query, Stretch, Style, Weight};
        let mut fonts = garasu::build_font_system();
        if let Some(dirs) = std::env::var_os("MADO_FONT_DIRS") {
            for dir in std::env::split_paths(&dirs) {
                fonts.db_mut().load_fonts_dir(dir);
            }
        }
        let family = crate::config::MadoConfig::default().font_family;
        let id = fonts
            .db()
            .query(&Query {
                families: &[Family::Name(&family)],
                weight: Weight::NORMAL,
                stretch: Stretch::Normal,
                style: Style::Normal,
            })
            .unwrap_or_else(|| {
                panic!("{family} is not installed here; set MADO_FONT_DIRS to its fonts directory")
            });
        let font = fonts.get_font(id).expect("the shipped face loads");
        let covered = |c: char| font.as_swash().charmap().map(c) != 0;
        assert!(
            !covered('\u{25d0}'),
            "the probe can say no: \u{25d0} is not in {family}"
        );
        let missing: Vec<String> = glyphs()
            .into_iter()
            .filter(|c| !covered(*c))
            .map(|c| format!("U+{:04X} {c}", u32::from(c)))
            .collect();
        assert!(missing.is_empty(), "tofu in {family}: {missing:?}");
        let emoji: Vec<_> = fonts
            .db()
            .faces()
            .filter(|f| {
                f.families
                    .iter()
                    .any(|(n, _)| n.to_lowercase().contains("emoji"))
            })
            .map(|f| f.id)
            .collect();
        assert!(!emoji.is_empty(), "no colour-emoji face");
        for status in crate::board_row::EMOJI {
            for c in crate::board_row::Ailment(*status).glyph().chars() {
                let found = covered(c)
                    || emoji.iter().any(|id| {
                        fonts
                            .get_font(*id)
                            .is_some_and(|f| f.as_swash().charmap().map(c) != 0)
                    });
                assert!(
                    found,
                    "neither {family} nor an emoji face draws U+{:04X} {c}",
                    u32::from(c)
                );
            }
        }
    }
}
