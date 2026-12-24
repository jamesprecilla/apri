# Apri

Opens files in the terminal: documents, spreadsheets, data, pictures, audio and video. One small program instead of one for each kind of file, with the same keys everywhere.

*Apri* is Italian for "open".

![A Word document, a PDF, a spreadsheet, a slide, JSON and a song, opened with Apri](docs/apri.png)

- **Fast.** On an M1 most files are on the screen in 10–60 ms. So is a CSV of 700 MB: the rest is read while you look at it.
- **Light.** One program of about 1 MB. The decoders of pictures, PDF, audio and video are those of macOS.
- **Safe.** It only reads: it never changes a file, and it has no network code.
- **Terminal first.** Keyboard, mouse and trackpad, light or dark like your terminal.

| | |
|---|---|
| documents | pdf, docx, odt, pptx, rtf, doc |
| spreadsheets | xlsx, csv, tsv |
| data and text | json, jsonl, geojson, markdown and any other text file |
| pictures | png, jpg, heic, avif, webp, gif, tiff, bmp, svg, psd, raw photos |
| video | mp4, mov, m4v |
| audio | mp3, wav, m4a, flac, aac, aiff |

## Install

You need macOS and [Rust](https://rustup.rs) 1.89 or later:

```bash
cargo install --locked --git https://github.com/jamesprecilla/apri
```

Spreadsheets, data, text, documents and audio work in any terminal. PDF, slides, pictures and video are made for [WezTerm](https://wezterm.org), with this in `~/.wezterm.lua`:

```lua
config.enable_kitty_graphics = true
config.max_fps = 255 -- not needed, but with the default the movements are less smooth
```

It is developed and used on macOS 26, on Apple Silicon.

## Use

```bash
apri report.pdf
apri *.jpg               # pictures open together, one page each
apri sales.xlsx a.docx   # other files one after the other
apri --mute film.mp4
```

To try it: `apri examples/*`.

| Keys | What they do |
|---|---|
| `j` `k` `l` `;`, arrows | left, down, up, right |
| `space` / `b` | next and previous page |
| `g` / `G`, `20g` | start, end, page or row 20 |
| `/`, then `n` / `N` | search, next and previous result (spreadsheets, data, text, documents) |
| `r` / `f`, `0` | zoom in and out, whole page (PDF, slides, pictures) |
| `enter`, `y` | whole text of a cell, copy it (spreadsheets, data) |
| `tab` | next sheet |
| `space`, `j` / `;`, `k` / `l` | pause, 5 seconds back and forward, volume (audio, video) |
| `?` / `q` | all the commands / close |

## Known limits

- Word and LibreOffice documents are shown as text that fits the window, with titles, lists, tables, notes and pictures, not as printed pages. Of `doc` and `rtf` you don't see the pictures.
- Slides have no animations and effects, and the text may break in other places if its font isn't installed.
- A formula shows the result saved in the file. If there is none, you see the formula.
- The text of a PDF can't be searched or selected, and of a GIF you see the first frame.
- Video is what macOS can play: no mkv, webm or avi.
- Pictures don't go through tmux or ssh, because they are handed over to the terminal as files.

## When something is wrong

- **"This terminal can't show pictures":** `enable_kitty_graphics` is missing in `~/.wezterm.lua`.
- **Pinch and two fingers don't work well on a PDF or a picture:** allow WezTerm in System Settings > Privacy & Security > Accessibility. WezTerm doesn't pass the gestures on, so Apri asks macOS for them: only scroll and pinch, never the keys, and only while its tab is in view.

## Development

```bash
cargo test
cargo clippy --all-targets -- -D warnings
```

The tests run Apri in a pretend terminal, and open the examples with thousands of random mistakes in them. [CLAUDE.md](CLAUDE.md) says where things are and why.

## License

[MIT](LICENSE). The colors are [Catppuccin](https://catppuccin.com).
