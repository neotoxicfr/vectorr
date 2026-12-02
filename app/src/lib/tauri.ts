import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open, save } from "@tauri-apps/plugin-dialog";
import { readImage } from "@tauri-apps/plugin-clipboard-manager";
import { check } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";
import type { Backend, ImageInfo, Result, Fidelity } from "./backend";
import { EXT, INPUT_EXT } from "./backend";

let srcUrl = "";

const openPath = (path: string) => invoke<ImageInfo>("open_path", { path });

export const tauriBackend: Backend = {
  async pickAndOpen() {
    const path = await open({ multiple: false, directory: false, filters: [{ name: "Images", extensions: INPUT_EXT }] });
    return path ? openPath(path) : null;
  },

  recent: () => invoke<string[]>("recent_files"),
  openRecent: openPath,

  async paste() {
    let img;
    try {
      img = await readImage();
    } catch {
      return null; // no image on the clipboard
    }
    const { width, height } = await img.size();
    const rgba = await img.rgba();
    return invoke<ImageInfo>("open_bytes", rgba, { headers: { "x-width": String(width), "x-height": String(height) } });
  },

  async sourceUrl() {
    const buf = await invoke<ArrayBuffer>("source_png");
    if (srcUrl) URL.revokeObjectURL(srcUrl);
    srcUrl = URL.createObjectURL(new Blob([buf], { type: "image/png" }));
    return srcUrl;
  },

  vectorize: (settings) => invoke<number>("vectorize", { settings }),
  cancel: () => invoke("cancel"),

  async exportResult(o, baseName) {
    const ext = EXT[o.format];
    const path = await save({ defaultPath: `${baseName}.${ext}`, filters: [{ name: ext.toUpperCase(), extensions: [ext] }] });
    if (!path) return null;
    return invoke<string[]>("save", { path, opts: o });
  },

  // Text and, on Windows, image/svg+xml (pasted as vector objects by Inkscape).
  copySvg: () => invoke("copy_svg"),

  async listen(e) {
    const un = await Promise.all([
      listen<{ job: number; stage: string; preview: boolean }>("progress", (m) => e.progress(m.payload.job, m.payload.stage, m.payload.preview)),
      listen<Result>("result", (m) => e.result(m.payload)),
      listen<Fidelity>("fidelity", (m) => e.fidelity(m.payload)),
      listen<{ job: number; message: string }>("failed", (m) => e.failed(m.payload.job, m.payload.message)),
    ]);
    return () => un.forEach((u) => u());
  },

  async onDrop(hover, opened) {
    return getCurrentWebview().onDragDropEvent((ev) => {
      const p = ev.payload;
      if (p.type === "enter" || p.type === "over") hover(true);
      else if (p.type === "leave") hover(false);
      else if (p.type === "drop") {
        hover(false);
        const path = p.paths.find((x) => INPUT_EXT.includes(x.split(".").pop()?.toLowerCase() ?? "")) ?? p.paths[0];
        if (path) opened(openPath(path));
      }
    });
  },

  async update() {
    if (!(await invoke<boolean>("can_update"))) return null;
    const u = await check();
    if (!u) return null;
    return {
      version: u.version,
      async install() {
        await u.downloadAndInstall();
        await relaunch(); // Windows installers close the app themselves before this
      },
    };
  },
};
