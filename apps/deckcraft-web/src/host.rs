//! The host bridge, for pages that embed Freehold Deck and keep its files: MATA's Home Computer,
//! a Nextcloud app, a personal file server. The messages and the two transports are
//! `craft-web-host`'s (Freehold's branch of craft-libs at 2e2312d), the same contract as the other
//! tools' bridges, with the `deckcraft:` prefix. This module is Deck's part of it.
//!
//! - `?host=parent` (an `<iframe>`) talks to the same-origin parent over `postMessage`;
//!   `data-host="page"` on the canvas (the page's own document, no iframe) uses DOM
//!   `CustomEvent`s on the canvas instead. `?host=parent` wins when both are present. With no
//!   parent, or a parent on another origin, there is no bridge: the normal app with downloads.
//! - `deckcraft:ready` (to the host): the app is running and listening; send a file now. Deck reads
//!   bytes, so it says `file: false` and a host sends `bytes`.
//! - `deckcraft:open` (from the host): `{ name, bytes }`. It opens as File › Open opens a file on
//!   the desktop: a presentation sent with its name (.pptx, .potx, .ppsx, .free-deck) has that name
//!   as its file, so Save goes back to it.
//! - `deckcraft:opened` (to the host): `{ name, repaired? }`, the file is open. `repaired: true`: it
//!   was damaged and opened as an untitled repaired copy.
//! - `deckcraft:open-failed` (to the host): `{ name, error, code }`, the file couldn't be opened.
//!   `code` is `password` (a password-protected PowerPoint file, which Deck can't open yet),
//!   `corrupt` (not a presentation Deck can read), `too-large` (2 GiB or more) or `unsupported`
//!   (sent as a `File`, not bytes). After it, nothing is saved or copied to the host until a file
//!   opens: what the app holds isn't the host's file.
//! - `deckcraft:save` (to the host): `{ name, saveAs, bytes, reason? }` for every file Deck would
//!   otherwise download.
//!   - Save (Ctrl+S, File › Save, the quick access Save, `request-save`): `saveAs: false`, the
//!     opened file under its own name and format (a .pptx stays a .pptx). A presentation the host
//!     never sent (untitled, picked or dropped) is a new file: `saveAs: true`, `<title>.free-deck`.
//!   - **No target:** a file the host sent that Save can't write back in its own format (an
//!     outline, an old `.deckcraft`, a repaired copy, a file sent without a presentation's name):
//!     every Save says `saveAs: true, reason: "no-target"`, named `<title>.free-deck`, for as long
//!     as that presentation is open.
//!   - Save As (as .pptx or .free-deck): `saveAs: true`, no reason. The next Save sends its name.
//!   - Exports (PDF, pictures, outline, GIF, handouts): `saveAs: false`, copies.
//! - `deckcraft:print` (to the host): `{ name, bytes }`, the PDF File › Print made. The host prints
//!   it from its own origin; a sandboxed frame can't show a PDF to print. It isn't a save.
//! - `deckcraft:snapshot` (to the host): `{ name, bytes }`, a recovery copy of a presentation with
//!   unsaved changes while it stays dirty, at Grid's pace (`snapshot_pace`). It marks nothing saved.
//! - `deckcraft:request-save` (from the host): the host's own Save button, as Ctrl+S.
//! - `deckcraft:fonts-missing` (to the host): `{ scripts }`, scripts the font pack (`?fonts=`)
//!   couldn't supply.
//! - `deckcraft:dirty` whenever unsaved changes appear or go away, `deckcraft:failed` when the app
//!   couldn't start.
//!
//! In host mode the app starts with an empty presentation instead of the sample, which gives way to
//! the first file the host sends; the host guards leaving the page, and `?author=` names the user
//! for comments. Presenter View is off: it needs a window of its own, which a framed tool can't
//! open, so a show plays the slides only (as PowerPoint does with one display) and says so.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use craft_web_host::web::{FileData, Host, Message};
use deckcraft_ui_egui::{Services, SlideApp};

use crate::host_open::{self, Outcome};
use crate::snapshot_pace::SnapshotPace;

/// The app id in the host messages (`deckcraft:ready`).
const APP: &str = "deckcraft";

/// The name `craft-web-host` gives an open request that carries none (it cleans a host's name and
/// falls back to this): no name is no file, so the presentation opens untitled.
const NAMELESS: &str = "document";

/// The largest file a host may send. File › Open on the desktop refuses anything over 2 GiB.
/// On wasm32 a `Vec` cannot hold 2 GiB (`isize::MAX` is one byte less), so a file of exactly
/// 2 GiB is refused too, before its bytes are copied.
const MAX_OPEN_BYTES: f64 = 2_147_483_648.0;

/// The longest user name taken from `?author=` (the preferences' own limit).
const MAX_AUTHOR_CHARS: usize = 256;

/// What a show says once in host mode when Presenter View is turned on.
const NO_PRESENTER: &str = "Presenter View can't open here: the show plays the slides only.";

#[derive(Clone)]
pub struct Bridge {
    host: Rc<Host>,
    /// Files the host sent (the name, if it sent one), waiting for the next frame.
    opened: Rc<RefCell<Vec<(Option<String>, Vec<u8>)>>>,
    /// The host asked for a save; the next frame does it.
    save_requested: Rc<Cell<bool>>,
    pace: Rc<RefCell<SnapshotPace>>,
    /// The last file the host sent didn't open. What the app holds now isn't that file, so nothing
    /// goes back: a save or a recovery copy could replace the real one.
    open_failed: Rc<Cell<bool>>,
    /// The show that was told Presenter View is off.
    told_presenter: Rc<Cell<bool>>,
}

impl Bridge {
    /// The bridge for this page, or `None` when Deck isn't hosted: no `?host=parent` and no
    /// `data-host="page"` on the canvas, an unframed `?host=parent` page (it stays the normal app
    /// with downloads), or a parent on another origin.
    pub fn detect(canvas: &web_sys::HtmlCanvasElement) -> Option<Self> {
        let host = Host::connect(APP, canvas)?;
        // An opaque origin (a file:// page in some browsers) can't be a postMessage target.
        if host.mode() == craft_web_host::Mode::Parent && web_sys::window()?.location().origin().ok()? == "null" {
            return None;
        }
        Some(Self {
            host: Rc::new(host),
            opened: Rc::default(),
            save_requested: Rc::default(),
            pace: Rc::default(),
            open_failed: Rc::default(),
            told_presenter: Rc::default(),
        })
    }

    /// Hand saved, exported and printed files to the host instead of downloading them, and hear
    /// what it sends.
    pub fn connect(&self, services: &mut Services, ctx: egui::Context) {
        self.listen(ctx);
        let bridge = self.clone();
        services.host_save = Some(Box::new(move |name: &str, bytes: &[u8], save_as: bool| bridge.post_save(name, bytes, save_as, None)));
        let bridge = self.clone();
        services.host_save_no_target = Some(Box::new(move |name: &str, bytes: &[u8], _: bool| {
            bridge.post_save(name, bytes, true, Some(craft_web_host::REASON_NO_TARGET))
        }));
        // Exports are copies.
        let bridge = self.clone();
        services.download = Some(Box::new(move |name: &str, bytes: &[u8]| {
            if let Err(e) = bridge.post_save(name, bytes, false, None) {
                log::error!("couldn't hand {name} to the page: {e}");
            }
        }));
        let bridge = self.clone();
        services.print = Some(Box::new(move |name: &str, bytes: &[u8]| {
            let name = file_name(name);
            if let Err(e) = bridge.host.post_print(&name, bytes) {
                log::error!("couldn't hand the print job {name} to the page: {e}");
            }
        }));
        // Presenter View would open a second browser window, which a framed, sandboxed tool can't:
        // with one display, a show plays the slides only.
        services.presenter = None;
        services.displays = Some(Box::new(|| Some(1)));
    }

    /// `?author=`: the host's name for the user signs new comments.
    pub fn set_author(app: &mut SlideApp, author: &str) {
        let author: String = author.trim().chars().take(MAX_AUTHOR_CHARS).collect();
        if !author.is_empty() {
            app.session.prefs.author = author;
        }
    }

    pub fn post_ready(&self) {
        let _ = self.host.post_ready(env!("CARGO_PKG_VERSION"), false);
    }

    /// The app couldn't start (no WebGPU or WebGL2, for example): let the host say so.
    pub fn post_failed(&self, error: &str) {
        let _ = self.host.post_failed(error, None);
    }

    /// Scripts the font pack couldn't supply, so the host can say so. Text in them still opens.
    pub fn post_fonts_missing(&self, scripts: &[String]) {
        let _ = self.host.post_fonts_missing(scripts);
    }

    /// Before each frame: open the files the host sent, and tell it how each went.
    pub fn open_files(&self, app: &mut SlideApp) {
        let opened = std::mem::take(&mut *self.opened.borrow_mut());
        for (name, bytes) in opened {
            self.open_one(app, name.as_deref(), &bytes);
        }
    }

    fn open_one(&self, app: &mut SlideApp, name: Option<&str>, bytes: &[u8]) {
        let before: HashSet<u64> = app.session.documents().iter().map(|d| d.uid).collect();
        app.open_from_host(name, bytes);
        let new = app.session.documents().iter().find(|d| !before.contains(&d.uid)).map(|d| (d.uid, d.path.clone()));
        let shown = name.unwrap_or(NAMELESS);
        let password = deckcraft_engine::cmd::file::is_password_protected(bytes);
        match host_open::outcome(name, new.is_some(), new.as_ref().and_then(|(_, p)| p.as_deref()), password) {
            Outcome::Opened { repaired, no_target } => {
                if let (true, Some((uid, _))) = (no_target, &new)
                    && !app.host_no_target.contains(uid)
                {
                    app.host_no_target.push(*uid);
                }
                self.open_failed.set(false);
                let _ = self.host.post_opened(shown, repaired);
            }
            Outcome::Failed { code } => {
                let error = match deckcraft_engine::cmd::file::loaded_file(shown, bytes) {
                    Err(e) => e.to_string(),
                    Ok(_) => format!("{shown} couldn't be opened"),
                };
                self.refuse(shown, &error, code);
            }
        }
    }

    /// A file the host sent that didn't open: say so, and send nothing back until one opens.
    fn refuse(&self, name: &str, error: &str, code: &str) {
        self.open_failed.set(true);
        let _ = self.host.post_open_failed(name, error, Some(code));
    }

    /// After each frame: tell the host when unsaved changes appear or go away (the crate does not
    /// repeat a state it already reported).
    pub fn report_dirty(&self, app: &SlideApp) {
        self.host.post_dirty(app.session.documents().iter().any(|d| d.is_dirty()));
    }

    /// Each frame: a save the host asked for, Presenter View's notice, and a recovery copy when one
    /// is due.
    pub fn tick(&self, app: &mut SlideApp, ctx: &egui::Context) {
        if self.save_requested.take() {
            app.save();
        }
        let showing = app.show.is_some();
        match (showing, self.told_presenter.get()) {
            (true, false) if app.ui.presenter_view => {
                app.set_status(NO_PRESENTER);
                self.told_presenter.set(true);
            }
            (false, true) => self.told_presenter.set(false),
            _ => {}
        }
        // The presentation a copy is of: the active one if it has changes, else the first that has.
        let docs = app.session.documents();
        let active = app.session.active().map(|d| d.uid);
        let dirty = docs.iter().find(|d| Some(d.uid) == active && d.is_dirty()).or_else(|| docs.iter().find(|d| d.is_dirty()));
        let Some((edits, is_dirty)) = dirty.map(|d| (d.revision, true)).or_else(|| app.session.active().map(|d| (d.revision, false))) else {
            return;
        };
        let now = js_sys::Date::now();
        let due = self.pace.borrow_mut().due(now, edits, is_dirty);
        if self.pace.borrow().waiting() {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
        if !due || self.open_failed.get() {
            return;
        }
        let Some(doc) = dirty else { return };
        use deckcraft_engine::cmd::file::{format_for_path, save_bytes};
        // The name Save would send: the presentation's own file, or a new `.free-deck`.
        let own = doc.path.as_deref().map(file_name).filter(|_| !app.host_no_target.contains(&doc.uid));
        let fresh = format!("{}.free-deck", doc.title());
        let name = own.unwrap_or_else(|| fresh.clone());
        // A format that can't take everything falls back to Deck's own, which keeps it all.
        let copy = save_bytes(&doc.doc, format_for_path(&name)).map(|b| (name.clone(), b)).or_else(|_| save_bytes(&doc.doc, "free-deck").map(|b| (fresh, b)));
        let finished = js_sys::Date::now();
        self.pace.borrow_mut().taken(finished, finished - now);
        match copy {
            Ok((name, bytes)) => {
                if let Err(e) = self.host.post_snapshot(&name, &bytes) {
                    log::error!("couldn't hand a recovery copy of {name} to the page: {e}");
                }
            }
            Err(e) => log::error!("no recovery copy of {name}: {e}"),
        }
    }

    fn post_save(&self, path: &str, bytes: &[u8], save_as: bool, reason: Option<&str>) -> Result<(), String> {
        if self.open_failed.get() {
            return Err("the file didn't open, so nothing is saved".to_string());
        }
        self.host.post_save_with_reason(&file_name(path), bytes, None, save_as, reason)
    }

    /// Hear `deckcraft:open` and `deckcraft:request-save`, for the next frame.
    fn listen(&self, ctx: egui::Context) {
        let bridge = self.clone();
        self.host.listen(move |message| match message {
            Message::RequestSave => {
                bridge.save_requested.set(true);
                ctx.request_repaint();
            }
            Message::Open { name, data } => {
                if data.size() >= MAX_OPEN_BYTES {
                    log::warn!("host file {name} is 2 GiB or larger; not opened");
                    bridge.refuse(&name, &format!("{name} is 2 GiB or larger, which Freehold Deck's web build cannot open"), host_open::CODE_TOO_LARGE);
                    return;
                }
                let FileData::Bytes(array) = data else {
                    log::warn!("host file {name} came as a File; Freehold Deck reads bytes only; not opened");
                    bridge.refuse(&name, &format!("{name} came as a File; Freehold Deck reads bytes only"), host_open::CODE_UNSUPPORTED);
                    return;
                };
                // No name is no file: the presentation opens untitled, never under an invented name.
                let name = (name != NAMELESS).then_some(name);
                bridge.opened.borrow_mut().push((name, array.to_vec()));
                ctx.request_repaint();
            }
            _ => {}
        });
    }
}

/// The last part of a path, which is all a host is told.
fn file_name(path: &str) -> String {
    std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string())
}
