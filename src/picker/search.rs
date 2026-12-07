use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Direction {
    #[default]
    Forward,
    Backward,
}

impl Direction {
    #[must_use]
    pub fn sigil(self) -> char {
        match self {
            Self::Forward => '/',
            Self::Backward => '?',
        }
    }

    #[must_use]
    pub fn reversed(self) -> Self {
        match self {
            Self::Forward => Self::Backward,
            Self::Backward => Self::Forward,
        }
    }
}

#[must_use]
pub fn smartcase(pattern: &str) -> bool {
    pattern.chars().any(char::is_uppercase)
}

fn fold(text: &str, exact: bool) -> Vec<char> {
    if exact {
        text.chars().collect()
    } else {
        text.chars()
            .map(|c| c.to_lowercase().next().unwrap_or(c))
            .collect()
    }
}

#[must_use]
pub fn spans(pattern: &str, text: &str) -> Vec<Range<usize>> {
    if pattern.is_empty() {
        return Vec::new();
    }
    let exact = smartcase(pattern);
    let needle = fold(pattern, exact);
    let hay = fold(text, exact);
    let mut out = Vec::new();
    let mut at = 0;
    while at + needle.len() <= hay.len() {
        if hay[at..at + needle.len()] == needle[..] {
            out.push(at..at + needle.len());
            at += needle.len();
        } else {
            at += 1;
        }
    }
    out
}

#[must_use]
pub fn positions(pattern: &str, text: &str) -> Vec<usize> {
    spans(pattern, text).into_iter().flatten().collect()
}

#[must_use]
pub fn hit(pattern: &str, text: &str) -> bool {
    !spans(pattern, text).is_empty()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found {
    pub row: usize,
    pub wrapped: bool,
}

#[must_use]
pub fn find(
    rows: &[String],
    pattern: &str,
    from: usize,
    dir: Direction,
    inclusive: bool,
) -> Option<Found> {
    let len = rows.len();
    if len == 0 || pattern.is_empty() {
        return None;
    }
    let from = from.min(len - 1);
    let start = usize::from(!inclusive);
    (start..start + len).find_map(|step| {
        let step = step % len;
        let (row, wrapped) = match dir {
            Direction::Forward => {
                let raw = from + step;
                (raw % len, raw >= len)
            }
            Direction::Backward => ((from + len - step) % len, step > from),
        };
        hit(pattern, &rows[row]).then_some(Found { row, wrapped })
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    pub dir: Direction,
    pub line: crate::picker::line::Line,
    recall: Option<usize>,
    draft: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Search {
    pub prompt: Option<Prompt>,
    pub last: Option<(Direction, String)>,
    history: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct View {
    pub prompt: Option<String>,
    pub cursor: Option<usize>,
    pub pattern: Option<String>,
    pub wrapped: bool,
}

impl View {
    #[must_use]
    pub fn shown(&self) -> Option<String> {
        self.prompt.clone().or_else(|| {
            self.pattern
                .as_ref()
                .filter(|p| !p.is_empty())
                .map(|p| format!("/{p}"))
        })
    }
}

impl Search {
    #[must_use]
    pub fn reopened(&self) -> Self {
        Self {
            prompt: None,
            last: None,
            history: self.history.clone(),
        }
    }

    pub fn open(&mut self, dir: Direction) {
        self.prompt = Some(Prompt {
            dir,
            line: crate::picker::line::Line::default(),
            recall: None,
            draft: String::new(),
        });
    }

    #[must_use]
    pub fn pattern(&self) -> Option<&str> {
        match &self.prompt {
            Some(p) => Some(p.line.text.as_str()),
            None => self.last.as_ref().map(|(_, p)| p.as_str()),
        }
    }

    #[must_use]
    pub fn dir(&self) -> Direction {
        self.prompt
            .as_ref()
            .map(|p| p.dir)
            .or_else(|| self.last.as_ref().map(|(d, _)| *d))
            .unwrap_or_default()
    }

    pub fn edit(&mut self, f: impl FnOnce(&mut crate::picker::line::Line)) {
        if let Some(p) = self.prompt.as_mut() {
            f(&mut p.line);
            p.recall = None;
        }
    }

    pub fn recall(&mut self, older: bool) {
        let Some(p) = self.prompt.as_mut() else {
            return;
        };
        let len = self.history.len();
        if len == 0 {
            return;
        }
        let next = match (p.recall, older) {
            (None, true) => {
                p.draft = p.line.text.clone();
                Some(len - 1)
            }
            (None, false) => None,
            (Some(i), true) => Some(i.saturating_sub(1)),
            (Some(i), false) => (i + 1 < len).then_some(i + 1),
        };
        p.line = crate::picker::line::Line::at_end(
            &next.map_or_else(|| p.draft.clone(), |i| self.history[i].clone()),
        );
        p.recall = next;
    }

    pub fn confirm(&mut self) -> Option<(Direction, String)> {
        let p = self.prompt.take()?;
        let text = if p.line.is_empty() {
            self.last
                .as_ref()
                .map(|(_, t)| t.clone())
                .unwrap_or_default()
        } else {
            p.line.text
        };
        if text.is_empty() {
            return None;
        }
        self.remember(&text);
        self.last = Some((p.dir, text.clone()));
        Some((p.dir, text))
    }

    pub fn cancel(&mut self) {
        self.prompt = None;
    }

    pub fn set(&mut self, dir: Direction, text: &str) {
        self.remember(text);
        self.last = Some((dir, text.to_owned()));
    }

    fn remember(&mut self, text: &str) {
        self.history.retain(|h| h != text);
        self.history.push(text.to_owned());
    }

    #[must_use]
    pub fn view(&self, wrapped: bool) -> View {
        View {
            prompt: self
                .prompt
                .as_ref()
                .map(|p| format!("{}{}", p.dir.sigil(), p.line.text)),
            cursor: self.prompt.as_ref().map(|p| p.line.cursor + 1),
            pattern: self.pattern().map(str::to_owned),
            wrapped,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn lowercase_patterns_ignore_case_and_an_uppercase_letter_makes_them_exact() {
        assert!(hit("tide", "Tide  mado"));
        assert!(hit("TIDE", "TIDE"));
        assert!(!hit("Tide", "tide  mado"));
        assert!(hit("Tide", "Tide"));
        assert_eq!(positions("ad", "mado  Adam"), vec![1, 2, 6, 7]);
        assert_eq!(positions("Ad", "mado  Adam"), vec![6, 7]);
        assert!(positions("", "x").is_empty());
    }

    #[test]
    fn find_searches_at_or_after_the_cursor_and_wraps() {
        let r = rows(&["alpha", "beta", "gamma", "alpine"]);
        assert_eq!(
            find(&r, "al", 1, Direction::Forward, true),
            Some(Found {
                row: 3,
                wrapped: false
            })
        );
        assert_eq!(
            find(&r, "al", 3, Direction::Forward, false),
            Some(Found {
                row: 0,
                wrapped: true
            })
        );
        assert_eq!(
            find(&r, "al", 3, Direction::Backward, false),
            Some(Found {
                row: 0,
                wrapped: false
            })
        );
        assert_eq!(
            find(&r, "al", 0, Direction::Backward, false),
            Some(Found {
                row: 3,
                wrapped: true
            })
        );
        assert_eq!(
            find(&r, "gamma", 2, Direction::Forward, true),
            Some(Found {
                row: 2,
                wrapped: false
            })
        );
        assert_eq!(find(&r, "zzz", 0, Direction::Forward, true), None);
        assert_eq!(find(&[], "a", 0, Direction::Forward, true), None);
    }

    #[test]
    fn history_recalls_older_then_newer_then_the_draft() {
        let mut s = Search::default();
        for word in ["one", "two"] {
            s.open(Direction::Forward);
            s.edit(|t| t.type_text(word));
            s.confirm();
        }
        s.open(Direction::Forward);
        s.edit(|t| t.type_text("x"));
        s.recall(true);
        assert_eq!(s.pattern(), Some("two"));
        s.recall(true);
        assert_eq!(s.pattern(), Some("one"));
        s.recall(true);
        assert_eq!(s.pattern(), Some("one"));
        s.recall(false);
        assert_eq!(s.pattern(), Some("two"));
        s.recall(false);
        assert_eq!(s.pattern(), Some("x"));
    }

    #[test]
    fn an_empty_confirm_reuses_the_last_pattern_and_cancel_keeps_it() {
        let mut s = Search::default();
        s.open(Direction::Forward);
        s.edit(|t| t.type_text("ti"));
        assert_eq!(s.confirm(), Some((Direction::Forward, "ti".into())));
        s.open(Direction::Backward);
        assert_eq!(s.confirm(), Some((Direction::Backward, "ti".into())));
        s.open(Direction::Forward);
        s.edit(|t| t.type_text("z"));
        s.cancel();
        assert_eq!(s.pattern(), Some("ti"));
        assert_eq!(s.reopened().pattern(), None);
    }
}
