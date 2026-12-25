# Rusting

Free, open-source 2D animation software for macOS, Windows and Linux. Draw vector frames and animate them frame by frame on a timeline with layers and onion skin, then export MP4, GIF, PNG or sprite sheets. Written in Rust, with a GPU-accelerated canvas (wgpu) and our own animation, timeline, drawing, and document engines.

Website, downloads and docs: [rusting-animation.org](https://rusting-animation.org)

## Install

macOS, with Homebrew:

```bash
brew tap HalfdanIsaksen/rusting https://github.com/HalfdanIsaksen/rusting
brew install HalfdanIsaksen/rusting/rusting
```

Then run `rusting`. `brew upgrade rusting` updates it.

macOS, as an app: download `rusting-<version>-universal-apple-darwin.dmg` from [Releases](https://github.com/HalfdanIsaksen/rusting/releases) (from 0.1.8), open it and drag Rusting to Applications. The app is signed and notarized by Apple.

Windows and Linux: download the zip or tarball from [Releases](https://github.com/HalfdanIsaksen/rusting/releases).

## Build and run

Requires stable Rust ≥ 1.95. `rust-toolchain.toml` selects stable automatically when you use rustup.

```bash
cargo run -p desktop          # launch the editor
cargo test --workspace        # run all tests
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

Set `RUST_LOG=debug` for more log output.

## Layout

| Path | Responsibility |
|---|---|
| `crates/animation_core` | Frames, FPS, time conversion, stable IDs, colors, interpolation |
| `crates/timeline` | Tracks, keyframes, stepped exposure, playback |
| `crates/drawing` | Vector strokes, brushes, drawings, tessellation |
| `crates/scene` | Layers, ordering, visibility, lock, transforms |
| `crates/document` | The project document and per-frame evaluation (`RenderList`) |
| `crates/file_format` | Versioned `.rusting` save/load and validation |
| `crates/editor` | Editor state, commands, undo/redo |
| `crates/export` | Encoding exported frames: PNG/JPEG images, image sequences, H.264 video and animated GIF (no GPU) |
| `crates/renderer` | wgpu device, surface, canvas and stroke rendering, offscreen rendering for export |
| `crates/ui` | The editing session and its egui panels |
| `apps/desktop` | The executable: window, event loop, file dialogs, export wiring |
| `assets` | WGSL shaders, the built-in brushes, the app logo and the macOS app icon |
| `tests` | Cross-crate integration tests (`integration_tests` crate) |
| `Formula`, `scripts` | The Homebrew formula, the script that regenerates it on release, and the macOS DMG script |

## Documentation

| Document | What it covers |
|---|---|
| [docs/architecture.md](docs/architecture.md) | Crate dependency graph, data model, coordinate spaces, frame flow |
| [docs/decisions/](docs/decisions/) | Architecture decision records (ADR-001 to ADR-028) |
| [docs/roadmap.md](docs/roadmap.md) | Development phases and their acceptance criteria |
| [docs/smoke-test.md](docs/smoke-test.md) | Manual end-to-end test checklist |
| [docs/releasing.md](docs/releasing.md) | How to tag a release and update the Homebrew tap |
| [docs/agents.md](docs/agents.md) | Rules for parallel feature sessions |

## Features

One line per feature. The full guide is in the [docs](https://rusting-animation.org/docs).

- **Start menu**: name the document, pick a template or set canvas size, frame rate and length, or open a project. [Docs](https://rusting-animation.org/docs/start-menu)
- **Drawing tools**: selection, lasso, transform, brush, rectangle, ellipse, text, eraser, paint bucket and eyedropper, with draw order, merge same colour and copy and paste. [Docs](https://rusting-animation.org/docs/drawing-tools)
- **Brushes**: textured brushes on a paper grain, a Brush Editor, brushes made from your own artwork, and `.rustbrush` import and export. [Docs](https://rusting-animation.org/docs/drawing-tools)
- **Pen pressure**: thinner, lighter lines where the pen presses lighter (Windows and macOS). [Docs](https://rusting-animation.org/docs/drawing-tools)
- **Canvas**: pan, zoom, fit, and resize the canvas from an anchor. [Docs](https://rusting-animation.org/docs/canvas)
- **Timeline**: frame-by-frame keys with stepped exposure, insert, delete, duplicate, move, copy, paste and reverse frames, set the animation length, onion skin and playback. [Docs](https://rusting-animation.org/docs/timeline-and-layers)
- **Layers**: add drawing, mask and adjustment layers from the **+** menu, show/hide, lock, opacity, reorder, layer groups and masks over the layer below, above or both. [Docs](https://rusting-animation.org/docs/timeline-and-layers)
- **Adjustment layers**: change everything below with effects: Gaussian Blur, Bloom, Brightness / Contrast, Hue / Saturation and Colour Tint, limited by a mask if you like. [Docs](https://rusting-animation.org/docs/timeline-and-layers)
- **Layer styles**: right-click a layer to give it a Drop Shadow, Inner Shadow, Outer Glow, Inner Glow, Colour Overlay or Stroke Outline. [Docs](https://rusting-animation.org/docs/timeline-and-layers)
- **Audio layers**: import MP3 or WAV and play it in sync with the animation. [Docs](https://rusting-animation.org/docs/timeline-and-layers)
- **Frame tags**: name ranges of frames such as "walk" or "jump"; playback loops the tag. [Docs](https://rusting-animation.org/docs/frame-tags)
- **Objects and motion tweens**: turn frames into a reusable object with its own animation, and tween it between keys. [Docs](https://rusting-animation.org/docs/objects)
- **Library**: every imported picture and sound, the project's brushes and objects. [Docs](https://rusting-animation.org/docs/library)
- **Panels and preview**: dockable panels, a View menu to show or hide them, and a floating preview window. [Docs](https://rusting-animation.org/docs/view-menu)
- **Files and export**: versioned `.rusting` files, File → Open Recent, undo/redo, PNG/JPEG import, and export to PNG/JPEG, image sequences, MP4/MOV, GIF and sprite sheets. [Docs](https://rusting-animation.org/docs/files-and-export)
- **Keyboard shortcuts**: listed in the Help menu. [Docs](https://rusting-animation.org/docs/keyboard-shortcuts)
- **Update check**: at most once a day at launch, Rusting asks GitHub for a newer release, sending nothing but the app version. Turn it off in the dialog or with `RUSTING_NO_UPDATE_CHECK=1`.
- **Look**: the website's warm brown and orange colours, following the system's light or dark setting.

## Contributing workflow

Each feature is built on its own branch (`feat/<name>`) and only touches the crates it owns. Before merging, a branch must pass `fmt`, `clippy -D warnings`, and `test`. Integration happens in dependency order. When a branch adds a user-visible feature, it also adds one line to the feature list above. See [docs/roadmap.md](docs/roadmap.md) and [docs/agents.md](docs/agents.md).

## License

MIT. See [LICENSE](LICENSE).
