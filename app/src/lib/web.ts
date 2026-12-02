// Backend for the self-hosted web server (`crates/server`): the same calls over HTTP, results
// as server-sent events. Each tab is its own session, named by a random id sent with every
// call. URLs are relative so the interface also works under a reverse-proxy sub-path.
import type { Backend, ImageInfo } from "./backend";
import { EXT, INPUT_EXT } from "./backend";

const sid = Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) => b.toString(16).padStart(2, "0")).join("");
const api = (path: string) => `api/${path}?s=${sid}`;

async function check(r: Response): Promise<Response> {
  if (!r.ok) throw new Error((await r.text()) || `${r.status} ${r.statusText}`);
  return r;
}

const post = (path: string, body?: BodyInit, headers?: HeadersInit) =>
  fetch(api(path), { method: "POST", body, headers }).then(check);

const postJson = (path: string, value: unknown) =>
  post(path, JSON.stringify(value), { "content-type": "application/json" });

const upload = async (file: Blob, name: string): Promise<ImageInfo> =>
  (await post("open", file, { "x-name": encodeURIComponent(name) })).json();

const isImage = (f: File) => f.type.startsWith("image/") || INPUT_EXT.includes(f.name.split(".").pop()?.toLowerCase() ?? "");

/** Asks for one file; null when the dialog is dismissed. */
function pickFile(): Promise<File | null> {
  return new Promise((resolve) => {
    const input = document.createElement("input");
    input.type = "file";
    input.accept = INPUT_EXT.map((e) => `.${e}`).join(",");
    input.addEventListener("change", () => resolve(input.files?.[0] ?? null), { once: true });
    input.addEventListener("cancel", () => resolve(null), { once: true });
    input.click();
  });
}

/** Name of a download, from `Content-Disposition` (RFC 5987 form first). */
function fileName(r: Response, fallback: string): string {
  const cd = r.headers.get("content-disposition") ?? "";
  const utf8 = /filename\*=UTF-8''([^;]+)/i.exec(cd);
  if (utf8) return decodeURIComponent(utf8[1]);
  return /filename="([^"]+)"/i.exec(cd)?.[1] ?? fallback;
}

function download(blob: Blob, name: string) {
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
}

/** Clipboard text; the Clipboard API needs HTTPS (or localhost), the old way does not. */
async function writeText(text: string) {
  if (window.isSecureContext && navigator.clipboard) {
    try {
      return await navigator.clipboard.writeText(text);
    } catch {
      // refused (no recent click, permission): the old way below
    }
  }
  const ta = document.createElement("textarea");
  ta.value = text;
  ta.style.position = "fixed";
  ta.style.opacity = "0";
  document.body.append(ta);
  ta.select();
  const ok = document.execCommand("copy");
  ta.remove();
  if (!ok) throw new Error("clipboard unavailable");
}

let srcVersion = 0;

export const webBackend: Backend = {
  async pickAndOpen() {
    const f = await pickFile();
    return f ? upload(f, f.name) : null;
  },

  recent: async () => [],
  openRecent: () => Promise.reject(new Error("no recent files on the web version")),

  async paste() {
    // Reading images from the clipboard needs a secure context (HTTPS or localhost).
    if (!window.isSecureContext || !navigator.clipboard?.read) return null;
    for (const item of await navigator.clipboard.read()) {
      const type = item.types.find((t) => t.startsWith("image/"));
      if (type) return upload(await item.getType(type), `collage.${type.split("/")[1]}`);
    }
    return null;
  },

  // A new address each time, so the browser never shows the previous image from its cache.
  sourceUrl: async () => `${api("source")}&v=${++srcVersion}`,

  vectorize: async (settings) => (await postJson("vectorize", settings)).json(),
  cancel: async () => void (await post("cancel")),

  async exportResult(o, baseName) {
    const r = await postJson("export", { opts: o, name: baseName });
    const name = fileName(r, `${baseName}.${o.split ? "zip" : EXT[o.format]}`);
    download(await r.blob(), name);
    return [name];
  },

  async copySvg() {
    const text = fetch(api("svg"))
      .then(check)
      .then((r) => r.text());
    // Browsers only let a click write to the clipboard right away: hand over the pending text
    // now (ClipboardItem accepts a promise) rather than after the server has answered.
    if (window.isSecureContext && navigator.clipboard?.write && typeof ClipboardItem !== "undefined") {
      try {
        const blob = text.then((t) => new Blob([t], { type: "text/plain" }));
        await navigator.clipboard.write([new ClipboardItem({ "text/plain": blob })]);
        return;
      } catch {
        // fall back below
      }
    }
    await writeText(await text);
  },

  async listen(e) {
    const es = new EventSource(api("events"));
    const on = <T>(name: string, f: (v: T) => void) =>
      es.addEventListener(name, (m) => f(JSON.parse((m as MessageEvent).data)));
    on<{ job: number; stage: string; preview: boolean }>("progress", (m) => e.progress(m.job, m.stage, m.preview));
    on("result", e.result);
    on("fidelity", e.fidelity);
    on<{ job: number; message: string }>("failed", (m) => e.failed(m.job, m.message));
    // Wait for the stream so that the first job's events are not sent before it exists.
    await new Promise<void>((resolve) => {
      es.addEventListener("open", () => resolve(), { once: true });
      es.addEventListener("error", () => resolve(), { once: true });
    });
    return () => es.close();
  },

  async onDrop(hover, opened) {
    // dragenter/dragleave fire for every child element: count them.
    let depth = 0;
    const hasFiles = (e: DragEvent) => e.dataTransfer?.types.includes("Files") ?? false;
    const enter = (e: DragEvent) => {
      if (!hasFiles(e)) return;
      e.preventDefault();
      if (depth++ === 0) hover(true);
    };
    const over = (e: DragEvent) => {
      if (hasFiles(e)) e.preventDefault();
    };
    const leave = (e: DragEvent) => {
      if (!hasFiles(e)) return;
      if (--depth <= 0) {
        depth = 0;
        hover(false);
      }
    };
    const drop = (e: DragEvent) => {
      if (!hasFiles(e)) return;
      e.preventDefault();
      depth = 0;
      hover(false);
      const files = Array.from(e.dataTransfer?.files ?? []);
      const f = files.find(isImage) ?? files[0];
      if (f) opened(upload(f, f.name));
    };
    window.addEventListener("dragenter", enter);
    window.addEventListener("dragover", over);
    window.addEventListener("dragleave", leave);
    window.addEventListener("drop", drop);
    return () => {
      window.removeEventListener("dragenter", enter);
      window.removeEventListener("dragover", over);
      window.removeEventListener("dragleave", leave);
      window.removeEventListener("drop", drop);
    };
  },

  // The server is updated by its administrator (a new image).
  update: async () => null,
};
