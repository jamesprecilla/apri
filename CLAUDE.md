# CLAUDE.md

Apri opens files in the terminal (macOS, WezTerm). README.md is for who uses it. What matters most is that it is fast and light: think twice before adding a dependency or reading a whole file before the first frame.

- Before saying that something is done: `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test`. `cargo install --path .` updates the `apri` in use.
- `tests/viewer.rs` runs it in a pretend terminal. It doesn't show if a page is beautiful or a video is smooth: for that, try it in WezTerm.
- `src/damaged.rs` opens the examples with random mistakes in them, one second for each kind. After a change to a reader insist more: `APRI_TORTURE=20 APRI_SEED=7 cargo test damaged -- --nocapture`.
- Measure speed with a release build, and not on its first run: macOS checks every new program, which takes about 0.3 s.
- Commit only when asked.

## Where things are

- `main.rs`: options, what kind of file it is, errors.
- `term.rs`: the terminal (raw mode, keys, mouse, pictures). `ui.rs`: bar, search and panels, and the loop of the screens made of text. `touch.rs`: trackpad, the same file as in Tela.
- Screens made of text implement `ui::Screen`: `table.rs` (rows from `csv.rs` and `xlsx.rs`), `json.rs` and `text.rs`, which shows what implements `text::Lines`: plain text, or a document.
- Documents become the blocks of `prose.rs`, which cuts them in lines: `docx.rs`, `odt.rs`, and `html.rs` for `doc` and `rtf`, which `textutil` of macOS turns into HTML.
- Screens made of pages implement `pages::Source`: `sources.rs` (photos, PDF) and `pptx.rs` (with `shape.rs` and `chart.rs`). `pages.rs` draws them in tiles, in other threads.
- `media.rs`: audio and video.
- `mac.rs`: all the calls to the frameworks of macOS. `file.rs`: mapped files, encodings, zip. `xml.rs`: a small XML reader. `shelf.rs`: pictures on their way to the terminal.

## Rules learned the hard way

- Every frame ends with a question to the terminal, and the next waits for the answer: otherwise WezTerm piles them up.
- WezTerm stops for about 40 ms per megapixel it loads: small pictures, few per frame.
- AppKit, AVFoundation and AudioToolbox are loaded only when needed (`mac::framework`): linking them slows down every start.
- `then_some(Cf(..))` builds the value even when the condition is false, and dropping an empty `Cf` crashes: use `then(|| ..)`.
- Core Graphics writes out of its memory when letters are too large or too far away: `Canvas::text` leaves them out.
- A signal may come just before the wait for input: it also writes to a pipe (`term::SIGNALS`), or the new size of the window would be missed.
- Text from a file goes to the terminal through `term::plain`.
- A new key goes in the `HELP` of its screen and, if it is important, in README.md.
