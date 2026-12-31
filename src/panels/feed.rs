use std::fmt;

use super::document::{Document, Unreadable};

const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Arrival {
    Bytes { bytes: Vec<u8>, written_ms: u64 },
    Missing,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    Late,
    Missing,
    Failed(String),
    Unreadable(Unreadable),
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Late => f.write_str("no update"),
            Self::Missing => f.write_str("file missing"),
            Self::Failed(why) => f.write_str(why),
            Self::Unreadable(why) => why.fmt(f),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Health {
    Silent,
    Fresh { until: Option<u64> },
    Stale { since: u64, why: Why },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Feed {
    held: Option<Held>,
    fault: Option<(Why, u64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Held {
    document: Document,
    said_at: u64,
    raw: Vec<u8>,
    written_ms: u64,
}

impl Feed {
    #[must_use]
    pub fn document(&self) -> Option<&Document> {
        self.held.as_ref().map(|h| &h.document)
    }

    #[must_use]
    pub fn said_at(&self) -> Option<u64> {
        self.held.as_ref().map(|h| h.said_at)
    }

    pub fn accept(&mut self, arrival: Arrival, now: u64) -> bool {
        let before = self.clone();
        match arrival {
            Arrival::Bytes { bytes, written_ms } => {
                let same = |h: &Held| h.raw == bytes && h.written_ms == written_ms;
                if self.held.as_ref().is_some_and(same) {
                    self.fault = None;
                } else {
                    match Document::parse(&bytes) {
                        Ok(document) => {
                            self.fault = None;
                            self.held = Some(Held {
                                said_at: document.at_ms.unwrap_or(written_ms).min(now),
                                document,
                                raw: bytes,
                                written_ms,
                            });
                        }
                        Err(why) => self.fail(Why::Unreadable(why), now),
                    }
                }
            }
            Arrival::Missing => {
                if self.held.is_some() || self.fault.is_some() {
                    self.fail(Why::Missing, now);
                }
            }
            Arrival::Failed(why) => self.fail(Why::Failed(why), now),
        }
        *self != before
    }

    fn fail(&mut self, why: Why, now: u64) {
        let since = self.fault.as_ref().map_or(now, |(_, since)| *since);
        self.fault = Some((why, since));
    }

    fn deadline(&self) -> Option<u64> {
        let held = self.held.as_ref()?;
        Some(held.said_at.saturating_add(held.document.stale_after_ms?))
    }

    #[must_use]
    pub fn health(&self, now: u64) -> Health {
        let late = self.deadline().filter(|at| now >= *at);
        match (&self.fault, late) {
            (Some((why, since)), late) => Health::Stale {
                since: late.map_or(*since, |at| at.min(*since)),
                why: why.clone(),
            },
            (None, Some(since)) => Health::Stale {
                since,
                why: Why::Late,
            },
            (None, None) if self.held.is_none() => Health::Silent,
            (None, None) => Health::Fresh {
                until: self.deadline(),
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Age(pub u64);

impl Age {
    #[must_use]
    pub const fn changes_in(self) -> u64 {
        let unit = if self.0 < HOUR {
            MINUTE
        } else if self.0 < DAY {
            HOUR
        } else {
            DAY
        };
        unit - self.0 % unit
    }
}

impl fmt::Display for Age {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            ms if ms < MINUTE => f.write_str("<1m"),
            ms if ms < HOUR => write!(f, "{}m", ms / MINUTE),
            ms if ms < DAY => write!(f, "{}h", ms / HOUR),
            ms => write!(f, "{}d", ms / DAY),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: u64 = 1_798_711_200_000;

    fn bytes(json: &str, written_ms: u64) -> Arrival {
        Arrival::Bytes {
            bytes: json.as_bytes().to_vec(),
            written_ms,
        }
    }

    const TIMED: &str =
        r#"{"at":"2026-12-31T10:00:00Z","stale_after_s":120,"lines":[{"text":"a"}]}"#;

    #[test]
    fn a_document_turns_stale_exactly_when_its_promise_runs_out() {
        let mut feed = Feed::default();
        assert!(feed.accept(bytes(TIMED, T0 + 5), T0 + 10));
        let until = T0 + 120_000;
        assert_eq!(feed.health(until - 1), Health::Fresh { until: Some(until) });
        for now in [until, until + 1, until + DAY] {
            assert_eq!(
                feed.health(now),
                Health::Stale {
                    since: until,
                    why: Why::Late
                }
            );
        }
        assert_eq!(feed.document().unwrap().lines.len(), 1);
    }

    #[test]
    fn a_new_document_ends_the_staleness() {
        let mut feed = Feed::default();
        feed.accept(bytes(TIMED, T0), T0);
        let later = T0 + HOUR;
        assert!(matches!(feed.health(later), Health::Stale { .. }));
        feed.accept(bytes(r#"{"stale_after_s":60}"#, later), later);
        assert_eq!(
            feed.health(later),
            Health::Fresh {
                until: Some(later + MINUTE)
            }
        );
    }

    #[test]
    fn a_document_without_at_ages_from_when_it_was_written() {
        let mut feed = Feed::default();
        feed.accept(bytes(r#"{"stale_after_s":60}"#, T0), T0 + HOUR);
        assert_eq!(
            feed.health(T0 + HOUR),
            Health::Stale {
                since: T0 + MINUTE,
                why: Why::Late
            }
        );
    }

    #[test]
    fn a_document_from_the_future_ages_from_its_arrival() {
        let mut feed = Feed::default();
        let far = r#"{"at":"2036-01-01T00:00:00Z","stale_after_s":60}"#;
        feed.accept(bytes(far, T0), T0);
        assert_eq!(
            feed.health(T0),
            Health::Fresh {
                until: Some(T0 + MINUTE)
            }
        );
        assert!(matches!(feed.health(T0 + MINUTE), Health::Stale { .. }));
    }

    #[test]
    fn with_no_promise_a_document_never_turns_stale_by_age() {
        let mut feed = Feed::default();
        feed.accept(bytes("{}", T0), T0);
        assert_eq!(feed.health(T0 + 900 * DAY), Health::Fresh { until: None });
    }

    #[test]
    fn missing_is_silence_before_the_first_read_and_staleness_after() {
        let mut feed = Feed::default();
        assert!(!feed.accept(Arrival::Missing, T0));
        assert_eq!(feed.health(T0), Health::Silent);
        feed.accept(bytes("{}", T0), T0);
        assert!(feed.accept(Arrival::Missing, T0 + 7));
        let gone = Health::Stale {
            since: T0 + 7,
            why: Why::Missing,
        };
        assert_eq!(feed.health(T0 + 7), gone);
        assert!(!feed.accept(Arrival::Missing, T0 + 99), "still the same");
        assert_eq!(feed.health(T0 + 99), gone);
        feed.accept(bytes("{}", T0), T0 + 100);
        assert_eq!(feed.health(T0 + 100), Health::Fresh { until: None });
    }

    #[test]
    fn what_does_not_parse_keeps_the_last_lines_and_says_why() {
        let mut feed = Feed::default();
        feed.accept(bytes(TIMED, T0), T0);
        assert!(feed.accept(bytes("{\"lines\":[", T0 + 9), T0 + 9));
        assert_eq!(
            feed.health(T0 + 9),
            Health::Stale {
                since: T0 + 9,
                why: Why::Unreadable(Unreadable::NotJson)
            }
        );
        assert_eq!(feed.document().unwrap().lines[0].text, "a");
    }

    #[test]
    fn a_first_document_that_does_not_parse_is_not_silence() {
        for arrival in [bytes("nope", T0), Arrival::Failed("not a file".into())] {
            let mut feed = Feed::default();
            assert!(feed.accept(arrival, T0));
            assert!(matches!(feed.health(T0), Health::Stale { since: T0, .. }));
        }
    }

    #[test]
    fn a_fault_after_the_promise_ran_out_counts_from_the_earlier_moment() {
        let mut feed = Feed::default();
        feed.accept(bytes(TIMED, T0), T0);
        feed.accept(Arrival::Missing, T0 + HOUR);
        assert_eq!(
            feed.health(T0 + HOUR),
            Health::Stale {
                since: T0 + 120_000,
                why: Why::Missing
            }
        );
    }

    #[test]
    fn the_same_write_seen_twice_changes_nothing() {
        let mut feed = Feed::default();
        assert!(feed.accept(bytes(TIMED, T0), T0));
        assert!(!feed.accept(bytes(TIMED, T0), T0 + 50));
    }

    #[test]
    fn an_age_reads_in_one_unit_and_names_its_next_change() {
        for (ms, text, next) in [
            (0, "<1m", MINUTE),
            (59_999, "<1m", 1),
            (MINUTE, "1m", MINUTE),
            (HOUR - 1, "59m", 1),
            (HOUR, "1h", HOUR),
            (DAY - 1, "23h", 1),
            (DAY + 5, "1d", DAY - 5),
        ] {
            assert_eq!(Age(ms).to_string(), text);
            assert_eq!(Age(ms).changes_in(), next);
            assert_ne!(Age(ms + next).to_string(), text);
            assert_eq!(Age(ms + next - 1).to_string(), text);
        }
    }
}
