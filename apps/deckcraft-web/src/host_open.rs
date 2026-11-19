//! What a file the host sent turned into, in the terms of MATA's bridge (Freehold): `opened` or
//! `open-failed` with a code, and whether Save can write it back. Plain functions, so they're tested
//! natively; `host.rs` (wasm32 only) calls them.
#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]

/// `open-failed` codes. MATA shows its own words for each.
pub const CODE_PASSWORD: &str = "password";
pub const CODE_CORRUPT: &str = "corrupt";
pub const CODE_TOO_LARGE: &str = "too-large";
pub const CODE_UNSUPPORTED: &str = "unsupported";

/// The names Save writes back as the same file (the desktop's File › Open list).
pub fn is_presentation_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".free-deck", ".deckcraft", ".slidecraft", ".pptx", ".potx", ".ppsx"].iter().any(|ext| lower.ends_with(ext))
}

/// How an open of the file `sent` (the name the host gave, if any) went.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// It's open. `repaired`: damaged, opened as an untitled repaired copy. `no_target`: Save can't
    /// write it back under the name the host sent, in its own format, so Save says `no-target`.
    Opened { repaired: bool, no_target: bool },
    /// It isn't; `code` is one of the `CODE_*`.
    Failed { code: &'static str },
}

/// `path` is the opened presentation's own file (`None`: untitled), or `None` with `opened` false
/// when nothing opened. `password` says the bytes are a password-protected PowerPoint package.
pub fn outcome(sent: Option<&str>, opened: bool, path: Option<&str>, password: bool) -> Outcome {
    if !opened {
        return Outcome::Failed { code: if password { CODE_PASSWORD } else { CODE_CORRUPT } };
    }
    let own = path.map(|p| p.rsplit(['/', '\\']).next().unwrap_or(p));
    // A presentation sent under its own name opens as that file unless it was damaged.
    let repaired = sent.is_some_and(is_presentation_name) && path.is_none();
    // An outline, a nameless file, a repaired copy, or an old `.deckcraft` (which saves as
    // `.free-deck` beside it): the host's file isn't the one Save would write.
    Outcome::Opened { repaired, no_target: sent.is_none() || own != sent }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_presentation_sent_under_its_own_name_is_its_own_target() {
        for name in ["Talk.pptx", "Talk.PPTX", "Talk.free-deck", "Talk.potx", "Talk.ppsx"] {
            assert_eq!(outcome(Some(name), true, Some(name), false), Outcome::Opened { repaired: false, no_target: false }, "{name}");
        }
    }

    #[test]
    fn imports_old_names_and_repaired_copies_have_no_target() {
        // An outline opens untitled.
        assert_eq!(outcome(Some("notes.md"), true, None, false), Outcome::Opened { repaired: false, no_target: true });
        assert_eq!(outcome(Some("notes.txt"), true, None, false), Outcome::Opened { repaired: false, no_target: true });
        // DeckCraft's own file saves as `.free-deck` beside it.
        assert_eq!(outcome(Some("old.deckcraft"), true, Some("old.free-deck"), false), Outcome::Opened { repaired: false, no_target: true });
        // A damaged presentation opens as an untitled repaired copy.
        assert_eq!(outcome(Some("talk.pptx"), true, None, false), Outcome::Opened { repaired: true, no_target: true });
        // No name, or a name without a presentation's extension.
        assert_eq!(outcome(None, true, None, false), Outcome::Opened { repaired: false, no_target: true });
        assert_eq!(outcome(Some("Talk"), true, None, false), Outcome::Opened { repaired: false, no_target: true });
    }

    #[test]
    fn a_file_that_did_not_open_says_why() {
        assert_eq!(outcome(Some("locked.pptx"), false, None, true), Outcome::Failed { code: CODE_PASSWORD });
        assert_eq!(outcome(Some("junk.pptx"), false, None, false), Outcome::Failed { code: CODE_CORRUPT });
    }

    #[test]
    fn presentation_names() {
        assert!(is_presentation_name("a.SlideCraft"));
        assert!(!is_presentation_name("a.pptx.txt"));
        assert!(!is_presentation_name("pptx"));
    }
}
