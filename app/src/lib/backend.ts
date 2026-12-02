// Everything the interface asks of the engine goes through `Backend`, so the same front end can
// run in the desktop app (Tauri) or against the self-hosted web server (`crates/server`).

export type Mode = "auto" | "illustration" | "photo" | "pixelart" | "lineart";
export type ColorsSetting = { kind: "auto" } | { kind: "max"; n: number } | { kind: "fixed"; list: string[] };

export interface Settings {
  mode: Mode;
  detail: number;
  colors: ColorsSetting;
  smoothness: number;
  corners: number;
  geometric: boolean;
  sharpPixels: boolean;
  gradients: boolean;
  refine: "off" | "fast" | "best";
  removeBackground: boolean;
  stacked: boolean;
}

export interface ImageInfo {
  name: string;
  w: number;
  h: number;
  hasAlpha: boolean;
}

export interface Layer {
  color: string;
  shapes: number;
  /** Share of the image the colour paints, 0–1. */
  coverage: number;
  background: boolean;
}

export interface Result {
  job: number;
  preview: boolean;
  svg: string;
  shapes: number;
  nodes: number;
  colors: number;
  millis: number;
  bytes: number;
  palette: string[];
  layers: Layer[];
}

export interface Fidelity {
  job: number;
  ssim: number;
  deltaE: number;
}

export type Format =
  | "svg" | "svg-compact" | "pdf" | "ai" | "eps" | "emf"
  | "dxf" | "dxf-lines" | "hpgl" | "gcode"
  | "png" | "jpg" | "webp" | "tiff" | "bmp";

export interface ExportOptions {
  format: Format;
  scale: number;
  background: string | null;
  jpegQuality: number;
  split: boolean;
  gcodeFeed: number;
  gcodePower: number;
  mmPerPx: number;
}

export interface Events {
  progress(job: number, stage: string, preview: boolean): void;
  result(r: Result): void;
  fidelity(f: Fidelity): void;
  failed(job: number, message: string): void;
}

export interface Backend {
  /** Lets the user pick an image; null when cancelled. */
  pickAndOpen(): Promise<ImageInfo | null>;
  /** Recently opened files, most recent first (desktop only; empty elsewhere). */
  recent(): Promise<string[]>;
  openRecent(path: string): Promise<ImageInfo>;
  /** Opens an image the clipboard holds; null when it holds none. */
  paste(): Promise<ImageInfo | null>;
  /** URL of the loaded image, displayable by the webview. */
  sourceUrl(): Promise<string>;
  vectorize(s: Settings): Promise<number>;
  cancel(): Promise<void>;
  /** Asks where to save, then writes; returns the paths written, or null when cancelled. */
  exportResult(o: ExportOptions, baseName: string): Promise<string[] | null>;
  copySvg(): Promise<void>;
  listen(e: Events): Promise<() => void>;
  /** Files dropped on the window: hover state, then the opened image. */
  onDrop(hover: (over: boolean) => void, opened: (p: Promise<ImageInfo>) => void): Promise<() => void>;
  /** A newer version this copy can install by itself (desktop installs only), or null. */
  update(): Promise<Update | null>;
}

export interface Update {
  version: string;
  /** Downloads, installs and restarts the app. */
  install(): Promise<void>;
}

export const EXT: Record<Format, string> = {
  svg: "svg", "svg-compact": "svg", pdf: "pdf", ai: "ai", eps: "eps", emf: "emf",
  dxf: "dxf", "dxf-lines": "dxf", hpgl: "plt", gcode: "gcode",
  png: "png", jpg: "jpg", webp: "webp", tiff: "tif", bmp: "bmp",
};

export const INPUT_EXT = [
  "png", "jpg", "jpeg", "webp", "gif", "bmp", "tif", "tiff", "tga", "pnm", "pbm", "pgm", "ppm",
  "ico", "qoi", "avif", "heic", "heif", "jxl", "psd", "pdf",
];

import { tauriBackend } from "./tauri";
import { mockBackend } from "./mock";
import { webBackend } from "./web";
// Desktop shell when present; otherwise the web server, except in plain `vite` development
// (no server), where a stand-in engine lets the interface run alone. `--mode web` uses the server.
export const backend: Backend =
  "__TAURI_INTERNALS__" in window
    ? tauriBackend
    : import.meta.env.DEV && import.meta.env.MODE !== "web"
      ? mockBackend
      : webBackend;
