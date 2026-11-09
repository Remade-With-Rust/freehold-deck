//! Freehold's names in Deck's own format (Tim, 2026-11-07 and 2026-11-08): a save carries only the
//! Freehold names (`.free-deck`, mimetype `application/vnd.mata.freehold-deck+zip`, format id
//! `freehold-deck`), and a file DeckCraft wrote (`.deckcraft`, or `.slidecraft` from before its own
//! rename) still opens. A file takes the new name only when a person saves it. Written by brandkit.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{Cursor, Read, Write};
use std::path::PathBuf;

use deckcraft_engine::Session;
use serde_json::{Value, json};

/// What DeckCraft wrote, spelled out here so a rename can't change both sides of the test.
const OLD_MIMETYPE: &str = concat!("application/vnd.", "story", "teller.deck", "craft+zip");
const SLIDECRAFT_MIMETYPE: &str = concat!("application/vnd.", "story", "teller.slide", "craft+zip");

fn temp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("freehold-deck-names-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Every member of a zip, in order.
fn members(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut z = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    (0..z.len())
        .map(|i| {
            let mut f = z.by_index(i).unwrap();
            let mut data = Vec::new();
            f.read_to_end(&mut data).unwrap();
            (f.name().to_string(), data)
        })
        .collect()
}

fn member(bytes: &[u8], name: &str) -> Vec<u8> {
    members(bytes).into_iter().find(|(n, _)| n == name).map(|(_, d)| d).unwrap_or_else(|| panic!("no {name}"))
}

/// A fresh save rewritten into what DeckCraft wrote: its mimetype, format id and generator.
fn as_deckcraft_wrote(bytes: &[u8], mimetype: &str) -> Vec<u8> {
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, data) in members(bytes) {
        let data = match name.as_str() {
            "mimetype" => mimetype.as_bytes().to_vec(),
            "presentation.json" => {
                let mut m: Value = serde_json::from_slice(&data).unwrap();
                m["format"] = json!(concat!("deck", "craft"));
                m["generator"] = json!(concat!("Deck", "Craft 0.16.0"));
                serde_json::to_vec(&m).unwrap()
            }
            _ => data,
        };
        out.start_file(name, stored).unwrap();
        out.write_all(&data).unwrap();
    }
    out.finish().unwrap().into_inner()
}

/// The names a file carries where a reader looks for them, and no old one anywhere in its text.
fn assert_only_freehold_names(bytes: &[u8]) {
    assert_eq!(member(bytes, "mimetype"), b"application/vnd.mata.freehold-deck+zip");
    assert_eq!(deckcraft_format::MIMETYPE, "application/vnd.mata.freehold-deck+zip");
    let manifest: Value = serde_json::from_slice(&member(bytes, "presentation.json")).unwrap();
    assert_eq!(manifest["format"], "freehold-deck");
    assert!(manifest["generator"].as_str().unwrap().starts_with("Freehold Deck "), "{}", manifest["generator"]);
    for (name, data) in members(bytes) {
        if name == "mimetype" || name == "presentation.json" {
            let text = String::from_utf8_lossy(&data).to_lowercase();
            for old in [concat!("deck", "craft"), concat!("slide", "craft"), concat!("story", "teller")] {
                assert!(!text.contains(old), "{name} still says {old}");
            }
        }
    }
}

fn sample() -> deckcraft_model::Presentation {
    let mut s = Session::with_new();
    s.execute("insert.textbox", &json!({"text": "Freehold"})).ok();
    (*s.doc().unwrap().doc).clone()
}

#[test]
fn a_fresh_save_carries_only_freehold_names() {
    let bytes = deckcraft_format::save(&sample()).unwrap();
    assert_only_freehold_names(&bytes);
    assert_eq!(deckcraft_format::EXTENSION, "free-deck");
}

#[test]
fn a_file_deckcraft_wrote_opens_as_the_same_presentation_and_saves_with_the_new_names() {
    let p = sample();
    for mimetype in [OLD_MIMETYPE, SLIDECRAFT_MIMETYPE] {
        let old = as_deckcraft_wrote(&deckcraft_format::save(&p).unwrap(), mimetype);
        assert!(String::from_utf8_lossy(&old).contains(mimetype), "the fixture really is old");
        assert!(deckcraft_format::sniff(&old), "{mimetype} is still recognised");
        let opened = deckcraft_format::load(&old).unwrap();
        assert_eq!(opened, p, "{mimetype}: opens as the same presentation");
        assert_only_freehold_names(&deckcraft_format::save(&opened).unwrap());
    }
}

#[test]
fn save_beside_an_old_file_takes_the_new_extension_and_leaves_the_old_file_alone() {
    let dir = temp("save");
    let old_path = dir.join(concat!("talk.deck", "craft"));
    let old = as_deckcraft_wrote(&deckcraft_format::save(&sample()).unwrap(), OLD_MIMETYPE);
    std::fs::write(&old_path, &old).unwrap();

    let mut s = Session::new();
    s.execute("file.open", &json!({"path": old_path.to_string_lossy()})).unwrap();
    let new_path = dir.join("talk.free-deck");
    assert_eq!(s.doc().unwrap().path.as_deref(), Some(&*new_path.to_string_lossy()), "Save goes to the new name");
    s.execute("file.save", &json!({})).unwrap();
    assert_only_freehold_names(&std::fs::read(&new_path).unwrap());
    assert_eq!(std::fs::read(&old_path).unwrap(), old, "the old file is untouched");

    // With the new name taken, Save keeps to the file that was opened rather than replace another.
    let mut s = Session::new();
    s.execute("file.open", &json!({"path": old_path.to_string_lossy()})).unwrap();
    assert_eq!(s.doc().unwrap().path.as_deref(), Some(&*old_path.to_string_lossy()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn only_the_old_extensions_move() {
    let p = |s: &str| deckcraft_format::save_path_for(s);
    let dir = temp("paths");
    let at = |name: &str| dir.join(name).to_string_lossy().into_owned();
    assert_eq!(p(&at(concat!("a.deck", "craft"))), at("a.free-deck"));
    assert_eq!(p(&at(concat!("b.DECK", "CRAFT"))), at("b.free-deck"));
    assert_eq!(p(&at(concat!("c.slide", "craft"))), at("c.free-deck"));
    for kept in ["d.free-deck", "e.pptx", "f.potx", "g", "h.txt"] {
        assert_eq!(p(&at(kept)), at(kept), "{kept}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn every_writer_of_the_own_format_names_the_new_extension() {
    use deckcraft_engine::cmd::file::{WRITABLE_EXTENSIONS, format_for_path, writable_format_for_path};
    assert_eq!(format_for_path("x.free-deck"), "free-deck");
    assert_eq!(writable_format_for_path("x.free-deck"), Some("free-deck"));
    // A name a person types is honoured as typed, and written in Freehold's format.
    assert!(writable_format_for_path(concat!("x.deck", "craft")).is_some());
    assert!(WRITABLE_EXTENSIONS.first() == Some(&"free-deck"), "{WRITABLE_EXTENSIONS:?}");
}
