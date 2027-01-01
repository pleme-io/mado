use std::path::{Path, PathBuf};

fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("src is readable") {
        let path = entry.expect("an entry").path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|e| e == "rs") {
            found.push(path);
        }
    }
}

fn opened_by(text: &str) -> usize {
    text.matches("window.run()").count() + text.matches(".run_in(").count()
}

#[test]
fn every_window_opens_through_inside_run_and_gives_its_vigies_back() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&src, &mut files);
    let inside = src.join("inside.rs");
    for file in files.iter().filter(|f| **f != inside) {
        let text = std::fs::read_to_string(file).expect("a source file");
        assert_eq!(
            opened_by(&text),
            0,
            "{} opens a window without inside::run, so its vigies are not given back",
            file.display()
        );
    }
    let text = std::fs::read_to_string(&inside).expect("src/inside.rs");
    let run = &text[text.find("pub fn run<").expect("inside::run")..];
    let guard = run
        .find("let _gives_back = crate::vigy_host::GivesBack;")
        .expect("inside::run gives the vigies back when the window ends");
    let first = run
        .find("window.run()")
        .expect("inside::run opens the window");
    assert!(guard < first);
    for path in ["main.rs", "gui_tear_attach.rs"] {
        let text = std::fs::read_to_string(src.join(path)).expect("a window path");
        assert!(text.contains("inside::run("), "{path} opens no window");
    }
}
