//! Fonts from the pack on this page's own origin, with `?fonts=/fonts/` (Freehold, as Grid). Without
//! it, nothing changes. The faces Deck embeds for the web stay, so the interface appears at once.
//! The first character no loaded face has (on a slide, in a thumbnail, in the interface) asks the pack
//! for its script's faces; until they come, and if they never do, Deck draws as it would without a
//! pack. A face arriving changes how text looks and nothing in a presentation: it goes into Deck's
//! font database, the slide pictures are drawn again, and the interface borrows it as it borrows any
//! other face.
use craft_font_pack::web;
use deckcraft_ui_egui::SlideApp;

/// Families Deck never takes, from a pack either: the same ones its build refuses to embed
/// (`crates/fonts/build.rs`).
fn barred(family: &str) -> bool {
    matches!(family, "Source Sans 3" | "Source Serif 4" | "Source Han Sans" | "Source Han Serif")
        || family.starts_with("Source Han Sans")
        || family.starts_with("Source Han Serif")
        || family.starts_with("Noto Sans CJK")
        || family.starts_with("Noto Serif CJK")
        || family.starts_with("Noto Sans Mono CJK")
}

/// Start reading the pack, if the page was given one.
pub fn start(ctx: &egui::Context, given: Option<String>) {
    let Some(path) = given.as_deref().and_then(web::checked_path) else { return };
    let wake = ctx.clone();
    web::start(path, barred, move || wake.request_repaint());
    deckcraft_fonts::set_missing_hook(web::want);
}

/// Once a frame: adds what arrived to Deck's fonts, and returns the scripts that turned out to be
/// unavailable.
pub fn poll(app: &mut SlideApp, ctx: &egui::Context) -> Vec<String> {
    let arrived = web::take_arrived();
    if !arrived.is_empty() {
        let db = deckcraft_fonts::FontDb::global();
        let added: usize = arrived.iter().map(|face| db.add_font(face.bytes.to_vec())).sum();
        log::info!("font pack: {} faces arrived, {added} added", arrived.len());
        // Slides and thumbnails drawn before the face came are drawn again, and the interface looks
        // at its text again with the new face available.
        app.textures.invalidate();
        app.ui_fonts = Default::default();
        ctx.request_repaint();
    }
    web::take_missing()
}
