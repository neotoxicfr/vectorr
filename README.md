<div align="center">

<img src="docs/assets/logo.svg" width="112" alt="Vectorr logo">

# Vectorr

**Turn bitmaps into clean vector art, with a live preview.**<br>
Logos, illustrations, photos, pixel art and line drawings.

Desktop app for Windows, macOS and Linux · self-hosted web version (Docker, amd64 and arm64)<br>
Free and open source · Rust engine · MIT or Apache-2.0

<img src="docs/assets/screenshot.png" alt="Vectorr comparing an illustration with its vector version" width="900">

</div>

> **Status: early version.** Installers for Windows, macOS and Linux are on the
> [releases page](https://github.com/neotoxicfr/vectorr/releases); they are not code-signed yet
> (the release notes say how to open them).

## Why Vectorr

- **Live preview.** Drop an image and the result is already there. Every setting re-traces in
  place; a divider compares original and vector side by side, and hovering a colour isolates it.
- **Faithful shapes, few nodes.** Neighbouring shapes share the exact same boundary, so there are
  never gaps between them. Edges are placed inside the pixel by reading anti-aliasing, corners stay
  sharp and curves use the fewest Bézier segments the tolerance allows.
- **Real gradients.** Linear and radial gradients are detected and written as gradients, not as a
  staircase of flat bands.
- **True geometry.** Circles, ellipses, rectangles and rounded rectangles are recognised and
  written as such (SVG `<circle>`, DXF `CIRCLE`, G-code arcs), even when partly hidden behind
  another shape. An optional cleanup straightens near-horizontal lines and aligns parallels.
- **One engine per kind of image**, chosen automatically or by hand: flat art, photos, pixel art
  (sprites scaled up smoothly, or kept pixel-exact) and line art (centre lines instead of outlines).
- **Ready for cutting and engraving.** Shapes can be stacked (fewer nodes) or cut out so none
  overlaps (vinyl cutters), with exports for plotters, CNC and lasers.

## Formats

| | |
|---|---|
| **Open** | PNG, JPEG, WebP, GIF, BMP, TIFF, AVIF, HEIC, JPEG XL, PSD (flattened image), PDF (first page); paste from the clipboard |
| **Drawing programs** | SVG, compact SVG (web), PDF, Illustrator (AI), EPS, EMF (Office); Copy SVG puts the result on the clipboard both as text and as an SVG image |
| **Cutting and engraving** | DXF (one layer per colour, or lines only), HPGL / PLT, G-code (laser) |
| **Images** | PNG, JPEG, WebP, TIFF, BMP, at ×1 to ×8 |

Any format can also be split into one file per colour.

## Quality

On the bundled corpus (31 images: synthetic logos, icons, gradients, text, line drawings and
pixel art, their JPEG versions, and 6 public-domain photos), each result rasterised the same way:

| | Fidelity (SSIM, higher is better) | Colour error (ΔE, lower is better) | Path nodes | Total time |
|---|---:|---:|---:|---:|
| **Vectorr** | **0.943** | **0.95** | **401 k** | **4.3 s** |
| vtracer (default settings) | 0.920 | 3.43 | 1 098 k | 11.3 s |

Run it yourself with `cargo run --release --example bench` (see [Measuring](#measuring)).

## Getting started

### Desktop app, from source

Requirements: [Rust](https://rustup.rs) 1.94 or later, [Node.js](https://nodejs.org) 22 or later,
and the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) of your system.

```sh
git clone https://github.com/neotoxicfr/vectorr
cd vectorr/app
npm install
npm run tauri dev      # or: npm run tauri build, for an installer
```

The interface follows the system language (English or French) and theme (light or dark).

### Self-hosted web version (Docker)

The same interface in a browser:

```sh
docker run -d -p 8080:8080 --memory 4g --name vectorr ghcr.io/neotoxicfr/vectorr:0.1.0
```

To build the image yourself: `docker build -t vectorr .` at the root of the repository.

Then open http://localhost:8080. Each browser tab works on its own image; nothing is kept on
disk. There is no login: if the server is reachable from outside, put it behind a reverse
proxy with authentication. Copying images from the clipboard needs HTTPS (or localhost).
Large images take a lot of memory while they are traced: `--memory` keeps the container from
taking the whole machine. The session id is part of the API URLs, so it shows in proxy logs.

| Variable | Default | Meaning |
|---|---|---|
| `VECTORR_ADDR` | `0.0.0.0:8080` | Listening address |
| `VECTORR_MAX_SESSIONS` | `16` | Tabs served at once (the longest idle one makes room) |
| `VECTORR_MAX_UPLOAD_MB` | `64` | Largest file accepted |
| `VECTORR_MAX_MPIX` | `50` | Largest image, in megapixels |
| `VECTORR_MAX_JOBS` | `2` | Images decoded, traced or exported at once (the others wait) |
| `VECTORR_PDF` | `0` | `1` accepts PDF files. Their decoder has no limit on compressed data: enable only if every user is trusted |

Without Docker: `npm run build:web` in `app/`, then
`VECTORR_WEB=app/dist-web cargo run --release -p vectorr-server`.

### Command line, for testing

```sh
cargo run --release --example convert -- input.png output.svg
```

prints the colour and node counts, the time taken and the fidelity of the result (SSIM, PSNR,
ΔE), and writes a side-by-side preview next to the SVG.

## How it works

| Stage | Module | Method |
|---|---|---|
| Image type | `classify` | flat art, photo, pixel art or line art, from colour statistics |
| Colours | `palette` | OKLab, divisive clustering on "pure" pixels, flat-colour peaks, blend colours rejected |
| Labels | `segment` | blended-pixel detection, contrast-aware Potts smoothing, thin-line rescue, small-region merging |
| Gradients | `gradient` | regions merged while a linear or radial ramp explains them, stops fitted along the ramp |
| Boundaries | `topo` | planar graph on the pixel-corner lattice, each curve shared by its two regions |
| Curves | `fit` | sub-pixel samples, corner snapping, Taubin smoothing, cubic fitting, circles and rectangles |
| Hidden shapes | `complete` | shapes continued under the ones on top of them, figures minus figures |
| Refinement | `refine` | control points moved onto the raw edge samples (damped Gauss–Newton) |
| Cleanup | `snap` | optional: straight lines, parallels, concentric circles, equal radii |
| Pixel art | `pixelart` | similarity graph and spline smoothing after Kopf & Lischinski, or pixel-exact outlines |
| Line art | `centerline` | skeleton of the strokes, fitted as constant-width centre lines |
| Output | `export`, `render` | writers for every format, tiny-skia renderer |

The engine (`crates/core`) has no user-interface code and can be used as a library; the desktop
app (`app/`, Tauri and Svelte) and the web server (`crates/server`) share the same interface and
the same service layer (`crates/service`).

## Measuring

```sh
cargo run --release --example bench
```

renders the SVG files of `corpus/gen` as ground truth, adds a JPEG variant of each and the
photos of `corpus/real`, vectorises everything with Vectorr and with the reference tools
available, rasterises every result the same way and prints fidelity, node count, size and time.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Security issues: [SECURITY.md](SECURITY.md).

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
