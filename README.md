<div align="center">

# Vectorr

**Turn bitmaps into clean vector art: logos, illustrations, photos, pixel art and line drawings.**

Native desktop app for Windows, macOS and Linux · Rust engine · MIT or Apache-2.0

</div>

> Status: early development. The engine works and is measured; the desktop app is being built.

## What it does

Drop an image, get vectors. Vectorr finds the colours, splits the image into regions and traces
every boundary once, so neighbouring shapes share the exact same curve and never leave gaps.

- **Sub-pixel accuracy**: anti-aliased edges are read as blends of two colours, which places
  each boundary inside the pixel instead of on the pixel grid.
- **Thin lines survive**: strokes thinner than a pixel are recognised and kept at their real width.
- **Sharp where it should be, smooth elsewhere**: corners are detected and snapped, curves are
  fitted with the fewest cubic Béziers within a tolerance.
- **Few nodes**: on the bundled test corpus Vectorr is more faithful than the tools it is
  compared with while using fewer path nodes (see *Measuring* below).

Planned for the first release: gradient detection, refinement by optimisation against the source
image, dedicated pixel-art and centre-line modes, a live-preview desktop app, and more formats
(input: PNG, JPEG, WebP, GIF, BMP, TIFF, AVIF, HEIC, JPEG XL, PSD, PDF; output: SVG, PDF, AI,
EPS, DXF, EMF, HPGL, G-code and bitmaps).

## Getting started

Requirements: Rust 1.94 or later.

```sh
git clone https://github.com/neotoxicfr/vectorr
cd vectorr
cargo run --release --example convert -- input.png output.svg
```

`convert` prints the colour and node counts, the time taken and the fidelity of the result
(SSIM, PSNR, ΔE), and writes a side-by-side preview next to the SVG.

### Self-hosted web version (Docker)

The same interface in a browser, for amd64 and arm64:

```sh
docker build -t vectorr .
docker run -d -p 8080:8080 --memory 4g --name vectorr vectorr
```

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

## How it works

| Stage | Module | Method |
|---|---|---|
| Colours | `palette` | OKLab, divisive clustering on "pure" pixels, blend colours rejected |
| Labels | `segment` | blended-pixel detection, contrast-aware Potts smoothing, thin-line rescue, small-region merging |
| Boundaries | `topo` | planar graph on the pixel-corner lattice, each curve shared by its two regions |
| Curves | `fit` | sub-pixel samples, corner snapping, Taubin smoothing, cubic fitting (kurbo) |
| Refinement | `refine` | control points moved onto the raw edge samples (damped Gauss–Newton) |
| Output | `export`, `render` | SVG writer, tiny-skia renderer |

The engine (`crates/core`) has no user-interface code and can be used as a library.

## Measuring

```sh
cargo run --release --example bench
```

renders the SVG files of `corpus/gen` as ground truth, adds a JPEG variant of each, vectorises
everything with Vectorr and with the reference tools available, rasterises every result the
same way and prints fidelity, node count, size and time.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Security issues: [SECURITY.md](SECURITY.md).

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
