//! FH-21, nothing in a file runs on open. Deck has no script, macro or plugin engine; what a file can
//! ask for is a hyperlink or a PowerPoint "Run program" action, and those only on a click in the slide
//! show. This counts what the show would hand to the system: a program never, a link only when it is
//! http, https or mailto. Written by brandkit; upstream behaves the same, and this keeps it so.
#![allow(clippy::unwrap_used)]

use deckcraft_anim::{LinkJump, ShowState};
use deckcraft_model::text::Action;

fn opened(actions: &[Action]) -> usize {
    let pres = deckcraft_model::defaults::new_presentation(None);
    let mut show = ShowState::new(&pres);
    actions.iter().filter(|a| matches!(show.follow(&pres, a, None), LinkJump::Open(_))).count()
}

#[test]
fn a_program_or_a_local_file_never_leaves_the_show() {
    let url = |u: &str| Action::Url { url: u.into() };
    let refused = [
        Action::Program { path: r"C:\Windows\System32\calc.exe".into() },
        Action::Program { path: "/usr/bin/xterm".into() },
        url(r"file:///C:/Windows/System32/calc.exe"),
        url(r"C:\Windows\System32\calc.exe"),
        url("javascript:alert(1)"),
        url("ms-msdt:/id PCWDiagnostic"),
        url("smb://host/share/run.exe"),
    ];
    assert_eq!(opened(&refused), 0);
    // The same path does hand over a web or mail link, so the count above means something.
    assert_eq!(opened(&[url("https://example.org/"), url("mailto:someone@example.org")]), 2);
}
