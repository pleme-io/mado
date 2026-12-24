use std::sync::{Mutex, OnceLock, PoisonError};

use crate::config::PickerBindings;
use crate::picker::keys::{ARGS, Keymap, Mode, SPACE, Surface, VimState, split};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Map {
    pub mode: Mode,
    pub keys: String,
    pub from: Vec<String>,
    pub to: Vec<String>,
}

const NAMED: &[(&str, &str)] = &[
    ("esc", "<Esc>"),
    ("cr", "<CR>"),
    ("enter", "<CR>"),
    ("return", "<CR>"),
    ("bs", "<BS>"),
    ("space", SPACE),
    ("tab", "<Tab>"),
    ("s-tab", "<S-Tab>"),
    ("up", "<Up>"),
    ("down", "<Down>"),
    ("left", "<Left>"),
    ("right", "<Right>"),
    ("home", "<Home>"),
    ("end", "<End>"),
    ("pageup", "<PageUp>"),
    ("pagedown", "<PageDown>"),
    ("lt", "<"),
];

fn canon(token: &str) -> Result<String, String> {
    if token == " " {
        return Ok(SPACE.to_owned());
    }
    if ARGS.contains(&token) {
        return Err(format!("{token} is not a key"));
    }
    let Some(inner) = token.strip_prefix('<').and_then(|t| t.strip_suffix('>')) else {
        return Ok(token.to_owned());
    };
    let name = inner.to_lowercase();
    if let Some((_, key)) = NAMED.iter().find(|(n, _)| *n == name) {
        return Ok((*key).to_owned());
    }
    let mut parts = name.splitn(2, '-');
    match (
        parts.next(),
        parts.next().map(|k| (k.chars().count(), k.to_owned())),
    ) {
        (Some("c"), Some((1, k))) => Ok(format!("<C-{k}>")),
        (Some("m" | "a"), Some((1, k))) => Ok(format!("<M-{k}>")),
        _ => Err(format!("{token} is not a key")),
    }
}

fn parse(keys: &str) -> Result<Vec<String>, String> {
    split(keys).iter().map(|t| canon(t)).collect()
}

fn acts(mode: Mode, to: &[String], keymap: Keymap) -> bool {
    let mut state = VimState::with_keymap(Keymap {
        maps: &[],
        ..keymap
    });
    state.mode = mode;
    if mode == Mode::Search {
        state.mode = Mode::Normal;
        state.feed("/", Surface::Session);
    }
    to.iter()
        .any(|t| !state.feed(t, Surface::Session).is_empty() || !state.pending().is_empty())
}

fn entry(mode: Mode, keys: &str, to: &str, keymap: Keymap) -> Result<Map, String> {
    let from = parse(keys)?;
    if from.is_empty() {
        return Err("no key to map".to_owned());
    }
    let to = if to.eq_ignore_ascii_case("<nop>") {
        Vec::new()
    } else {
        let to = parse(to)?;
        if to.is_empty() {
            return Err("maps to nothing; write <Nop> to turn the key off".to_owned());
        }
        if !acts(mode, &to, keymap) {
            return Err(format!("{} does nothing in this mode", to.concat()));
        }
        to
    };
    Ok(Map {
        mode,
        keys: from.concat(),
        from,
        to,
    })
}

#[must_use]
pub fn resolve(bindings: &PickerBindings, keymap: Keymap) -> (&'static [Map], Vec<String>) {
    let mut maps = Vec::new();
    let mut refused = Vec::new();
    for (mode, name, table) in [
        (Mode::Insert, "insert", &bindings.insert),
        (Mode::Normal, "normal", &bindings.normal),
        (Mode::Search, "search", &bindings.search),
        (Mode::Rename, "rename", &bindings.rename),
    ] {
        for (keys, to) in table {
            match entry(mode, keys, to, keymap) {
                Ok(map) => maps.push(map),
                Err(why) => refused.push(format!("picker.bindings.{name} {keys:?}: {why}")),
            }
        }
    }
    (interned(maps), refused)
}

fn interned(maps: Vec<Map>) -> &'static [Map] {
    static SEEN: OnceLock<Mutex<Vec<&'static [Map]>>> = OnceLock::new();
    if maps.is_empty() {
        return &[];
    }
    let mut seen = SEEN
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = seen.iter().find(|k| **k == maps.as_slice()) {
        return known;
    }
    let kept: &'static [Map] = Box::leak(maps.into_boxed_slice());
    seen.push(kept);
    kept
}

#[must_use]
pub fn expand(maps: &[Map], mode: Mode, held: &mut Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    let here = || maps.iter().filter(|m| m.mode == mode);
    while !held.is_empty() {
        if here().any(|m| m.from.len() > held.len() && m.from.starts_with(held)) {
            break;
        }
        let hit = here()
            .filter(|m| held.starts_with(&m.from))
            .max_by_key(|m| m.from.len());
        match hit {
            Some(m) => {
                held.drain(..m.from.len());
                out.extend(m.to.iter().cloned());
            }
            None => out.push(held.remove(0)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bindings(yaml: &str) -> PickerBindings {
        serde_yaml_ng::from_str(yaml).unwrap()
    }

    fn state(yaml: &str, mode: Mode) -> VimState {
        let (maps, refused) = resolve(&bindings(yaml), Keymap::default());
        assert!(refused.is_empty(), "{refused:?}");
        let mut state = VimState::with_keymap(Keymap {
            maps,
            ..Keymap::default()
        });
        state.mode = mode;
        state
    }

    fn out(state: &mut VimState, keys: &str) -> String {
        split(keys)
            .iter()
            .flat_map(|t| state.expand(t, Surface::Session))
            .collect()
    }

    #[test]
    fn a_bad_entry_is_refused_by_name_and_its_siblings_stand() {
        let (maps, refused) = resolve(
            &bindings(
                "normal: { X: dd, Z: '<C-z>', '<Hyper-q>': j, Q: '', '{c}': j }\ninsert: { jk: '<esc>' }\n",
            ),
            Keymap::default(),
        );
        assert_eq!(
            maps.iter().map(|m| m.keys.as_str()).collect::<Vec<_>>(),
            ["jk", "X"]
        );
        assert_eq!(refused.len(), 4, "{refused:?}");
        for name in ["\"Z\"", "<Hyper-q>", "\"Q\"", "{c}"] {
            assert!(refused.iter().any(|r| r.contains(name)), "{name}");
        }
    }

    #[test]
    fn a_map_waits_for_its_whole_sequence_and_gives_back_what_did_not_match() {
        let mut s = state("insert: { jk: '<Esc>' }", Mode::Insert);
        assert_eq!(out(&mut s, "j"), "");
        assert_eq!(s.pending(), "j");
        assert_eq!(out(&mut s, "k"), "<Esc>");
        assert_eq!(out(&mut s, "jo"), "jo");
        assert_eq!(out(&mut s, "jjk"), "j<Esc>");
        assert_eq!(out(&mut s, "j<CR>"), "j<CR>");
    }

    #[test]
    fn a_map_is_not_recursive_and_an_operator_argument_is_never_mapped() {
        let mut s = state("normal: { j: k, k: j, dd: '<Nop>', x: gg }", Mode::Normal);
        assert_eq!(out(&mut s, "jk"), "kj");
        assert_eq!(out(&mut s, "dd"), "", "Nop turns the key off");
        for t in s.expand("f", Surface::Session) {
            s.feed(&t, Surface::Session);
        }
        assert_eq!(out(&mut s, "x"), "x", "fx finds an x");
    }

    #[test]
    fn the_same_maps_are_kept_once() {
        let b = bindings("normal: { X: dd }");
        let (a, _) = resolve(&b, Keymap::default());
        let (c, _) = resolve(&b, Keymap::default());
        assert!(std::ptr::eq(a, c));
    }
}
