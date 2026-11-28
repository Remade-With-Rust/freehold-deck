[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![release](https://img.shields.io/github/v/tag/Remade-With-Rust/freehold-deck)](https://github.com/Remade-With-Rust/freehold-deck/tags)
[![pure Rust](https://img.shields.io/badge/pure-Rust-b7410e.svg)](#release-status)
[![remade with rust](https://img.shields.io/badge/remade--with--rust-portfolio-orange.svg)](https://github.com/remade-with-rust)

### In The Wild
> [MATA Network](https://mata.network) ships Freehold Deck as part of its default creative toolkit, providing sovereign resources in a distributed cloud.

Freehold tools run locally and keep files on the user's machine: no account and no upload. Freehold Deck runs as a desktop app, and an agent can drive it over its CLI and its MCP server.

MATA builds Freehold into its tooling. **Download:** Windows and Apple silicon Mac builds, with SHA-256 checksums, are on [mata.network/freehold/#deck](https://mata.network/freehold/#deck) and on this repo's [Releases](https://github.com/Remade-With-Rust/freehold-deck/releases) page.

# Freehold Deck

## Pitch decks.

Freehold Deck builds slide decks with pictures, audio and video. It is written in pure Rust. It saves `.free-deck`, imports PPTX and Keynote, and exports PDF and HTML.

## On Remade With Rust crates

Round -5 moved Deck's JPEG decoder and its audio crates. **The trade-offs are in the table too.**

| component | replaced | gated on | result | trade-off |
|---|---|---|---|---|
| `rusty_jpeg` 0.4.14 | rusty_jpeg 0.4.7 | 2,523 JPEGs, including 33 from partner decks and 96 DCT streams from 6 real PDFs; encoder on 525 pictures | 0 lost on every call, no panic; real files pixel-identical; 40 gained (arithmetic-coded and damaged files both old decoders refused); export encode (q92) PSNR mean +0.005 dB | cut-short files are filled grey past the cut; other damaged files still go to zune-jpeg, kept on purpose; 12-bit stays with zune-jpeg. Compress Pictures (q85): worst -2.7 dB on an 8 × 8 picture |
| `rusty_aac` 2.3.0 | rusty_aac 2.0.1 | 462 audio files, samples compared bit for bit | 0 lost, 0 gained. On a corrupt-PCE file, 2.0.1 decoded two bad frames into a burst at 39,868× full scale; 2.3.0 gives one ordinary frame | on 9 of Film's AAC exports a few zero samples change sign (harmless) |
| `rff` 0.9.1, `rusty_vorbis` 0.1.5 | rff 0.6.3, rusty_vorbis 0.1.3 | the same 462 files | 0 probe differences; legacy Matroska AAC ids moved off craft-media to rff (synthetic test only); an audio track after a DTS or TrueHD track still plays | on one damaged MP2, a frame with a damaged header is dropped (about 26 ms less audio at the damage) |

## Release status

- **Alpha:** expect rough edges and keep copies of important files. Release builds are not code-signed yet, so Windows SmartScreen and macOS Gatekeeper warn on first launch.
- **Permissive licence:** MIT OR Apache-2.0.
- **Pure Rust:** the app, its CLI and every house crate in the table are written in Rust.
- **Signed releases:** every release is a signed `freehold-deck-*` tag. This one is `freehold-deck-v0.16.0-5`.
- **Built and tested:** `build-freehold -Test` on the tag's commit: 2,468 passed, 0 failed, 6 ignored.
- **Binary scan:** `scan-binary` found no third-party brand names or links in either program.
- **Supply chain:** `cargo audit` on this release: 0 vulnerabilities, 7 allowed warnings. `cargo deny` advisories, licences, sources and bans: ok.
- **Gated before it moved:** before each crate move, the old build and the new one ran side by side on the same files. Anything the new crate lost is in the table above, with the fallback that was kept or the reason none was.

## Drive it from an agent

Every Freehold CLI has the same shape:

```sh
freehold-deck-cli commands [FILTER]            # every command, its id and its parameters
freehold-deck-cli describe <command-id>        # one command's full parameter schema
freehold-deck-cli run --in pitch.free-deck --cmd '<command-id>={...}'
freehold-deck-cli script steps.jsonl --in pitch.free-deck --save pitch.free-deck
freehold-deck-cli mcp                          # MCP server on stdio, headless
```

Commands are the API: the menu items are thin wrappers over the same command ids. Read `commands` first rather than guessing ids. A headless session's work is lost when the process exits unless you save.

**MCP.** `freehold-deck-cli mcp` serves Deck's commands on stdio, headless by default. With `--connect` it is a client of the running app's control port. The server is named `freehold-deck`, with resources `freehold-deck://document` and `freehold-deck://commands`. Check `freehold-deck-cli mcp --help` for file-access roots.

## Build from a tag

Build from the latest `freehold-*` tag. Its `Cargo.toml` takes the craft-libs crates from folders beside it (the `[patch."https://github.com/storytold/craft-libs"]` section, and `[patch.crates-io]` for vendored crates): `../craft-libs` (tag `freehold-craft-libs-c5a1cbf-3`) and `../craft-libs-2e2312d` (tag `freehold-craft-libs-2e2312d-1`). Each is a tag of [freehold-craft-libs](https://github.com/Remade-With-Rust/freehold-craft-libs); check them out beside the tool before you build.

```sh
git clone https://github.com/Remade-With-Rust/freehold-deck
git -C freehold-deck checkout freehold-deck-v0.16.0-5
git clone https://github.com/Remade-With-Rust/freehold-craft-libs craft-libs
git -C craft-libs checkout freehold-craft-libs-c5a1cbf-3
git clone https://github.com/Remade-With-Rust/freehold-craft-libs craft-libs-2e2312d
git -C craft-libs-2e2312d checkout freehold-craft-libs-2e2312d-1
cd freehold-deck
cargo build --release --locked
```

Official releases also set the optional `CRAFT_FONTS_DIR` build input to a craft-fonts checkout; NOTICE lists the fonts that embeds. LICENSE-MIT, LICENSE-APACHE and NOTICE are on the tag.

## The Remade With Rust ecosystem

<!-- ORG BOILERPLATE — keep identical across repos -->

**Remade With Rust** is an initiative by **[Mata Network](https://www.mata.network/)**
to rebuild essential C and C++ tools in Rust — for the memory safety, the
predictable performance, and the freedom of a permissive license. Each project
keeps the wire protocols and file formats people already use, in Rust code
you can depend on.

We build the core in the open, test it against real files, and open-source it
so the community can extend it. No copyleft. No surprises. Just the tools we rely on, made faster and
safer.

| Project | What it is |
|---|---|
| 🎬 **[remade_ffmpeg_rs](https://github.com/Remade-With-Rust/remade_ffmpeg_rs)** | **Our FFmpeg alternative.** Drop-in `ffmpeg` and `ffprobe` binaries — demux → decode → filter → encode → mux, rebuilt as composable Rust crates with **zero GPL/LGPL**. Apache-2.0. `rusty_h264` is its H.264 codec. |
| 🧠 **[FFAI](https://github.com/Remade-With-Rust/FFAI)** | **Our sister project: media *for* AI.** "The AI media toolkit, remade with rust." Embedded ASR + TTS (**Mercury**), OCR (**Carmenta**) and vision-language captioning (**Argus**) behind an ffmpeg-style, swap-by-name architecture — no Python, no CUDA. MIT OR Apache-2.0. |
| 🌐 **[Mata Network](https://www.mata.network/)** | **The home page.** *"Stop sacrificing your privacy for convenience."* Sovereign, self-hostable privacy infrastructure — wallet & identity, password manager, contact manager, and a browser extension that stops information leaking as you browse. Remade With Rust is its open-source arm. |

→ All projects: **[github.com/Remade-With-Rust](https://github.com/Remade-With-Rust)**

<!-- /ORG BOILERPLATE -->

## License

MIT OR Apache-2.0, at your option ([LICENSE-MIT](https://github.com/Remade-With-Rust/freehold-deck/blob/freehold-deck-v0.16.0-5/LICENSE-MIT), [LICENSE-APACHE](https://github.com/Remade-With-Rust/freehold-deck/blob/freehold-deck-v0.16.0-5/LICENSE-APACHE)).

Copyright notices for all code in this app, including code it builds on, are kept unchanged in the licence files and [NOTICE](https://github.com/Remade-With-Rust/freehold-deck/blob/freehold-deck-v0.16.0-5/NOTICE) on every release tag. Other projects' names and logos were removed from this build.

Third-party material bundled with the program is listed in [NOTICE](NOTICE), with the per-item list in ATTRIBUTION.md. The licence files are on the tag.

## About Mata Network

Freehold Deck is part of the [remade-with-rust](https://github.com/remade-with-rust)
portfolio from [Mata Network](https://www.mata.network/): the default creative
toolkit for MATA's sovereign, distributed cloud.
