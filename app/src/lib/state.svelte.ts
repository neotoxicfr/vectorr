import { backend, type ExportOptions, type ImageInfo, type Result, type Settings } from "./backend";
import { t } from "./i18n";

export type View = "original" | "vector" | "outlines" | "compare";

export const DEFAULTS: Settings = {
  mode: "auto",
  detail: 0.5,
  colors: { kind: "auto" },
  smoothness: 0.5,
  corners: 0.5,
  geometric: false,
  sharpPixels: false,
  gradients: true,
  refine: "fast",
  removeBackground: false,
  stacked: true,
};

const EXPORT_DEFAULTS: ExportOptions = {
  format: "svg",
  scale: 1,
  background: null,
  jpegQuality: 90,
  split: false,
  gcodeFeed: 1000,
  gcodePower: 1000,
  mmPerPx: 0.2645833,
};

function stored<T>(key: string, fallback: T): T {
  try {
    const v = localStorage.getItem(key);
    return v ? { ...fallback, ...JSON.parse(v) } : fallback;
  } catch {
    return fallback;
  }
}

class App {
  info = $state<ImageInfo | null>(null);
  srcUrl = $state("");
  result = $state<Result | null>(null);
  fidelity = $state<{ ssim: number; deltaE: number } | null>(null);
  busy = $state(false);
  stage = $state("");
  preview = $state(false);
  settings = $state<Settings>(stored("vectorr.settings", DEFAULTS));
  exportOpts = $state<ExportOptions>(stored("vectorr.export", EXPORT_DEFAULTS));
  view = $state<View>("compare");
  split = $state(0.5);
  hover = $state<string | null>(null);
  hidden = $state<string[]>([]);
  dragging = $state(false);
  exportOpen = $state(false);
  message = $state<{ text: string; error: boolean } | null>(null);
  recent = $state<string[]>([]);

  #job = 0;
  #timer: ReturnType<typeof setTimeout> | undefined;
  #msgTimer: ReturnType<typeof setTimeout> | undefined;

  constructor() {
    void this.loadRecent();
    backend.listen({
      progress: (job, stage, preview) => {
        if (job !== this.#job) return;
        this.stage = stage;
        this.preview = preview;
      },
      result: (r) => {
        if (r.job !== this.#job) return;
        this.result = r;
        this.preview = r.preview;
        if (!r.preview) {
          this.busy = false;
          this.stage = "";
        }
      },
      fidelity: (f) => {
        if (f.job === this.#job) this.fidelity = { ssim: f.ssim, deltaE: f.deltaE };
      },
      failed: (job, m) => {
        if (job !== this.#job) return;
        this.busy = false;
        this.stage = "";
        this.say(t.errRun(m), true);
      },
    });
  }

  say(text: string, error = false) {
    this.message = { text, error };
    clearTimeout(this.#msgTimer);
    this.#msgTimer = setTimeout(() => (this.message = null), error ? 9000 : 4500);
  }

  async opened(p: Promise<ImageInfo | null>) {
    try {
      const info = await p;
      if (!info) return;
      void this.loadRecent();
      this.info = info;
      this.result = null;
      this.fidelity = null;
      this.hidden = [];
      this.srcUrl = await backend.sourceUrl();
      this.run(0);
    } catch (e) {
      this.say(t.errOpen(String(e)), true);
    }
  }

  open = () => this.opened(backend.pickAndOpen());

  openRecent = (path: string) => this.opened(backend.openRecent(path));

  async loadRecent() {
    this.recent = await backend.recent().catch(() => []);
  }

  paste = async () => {
    const info = await backend.paste().catch(() => null);
    if (info) this.opened(Promise.resolve(info));
    else this.say(t.errPasteEmpty, true);
  };

  /** Starts vectorising after `delay` ms; any newer call replaces it. */
  run(delay = 140) {
    localStorage.setItem("vectorr.settings", JSON.stringify(this.settings));
    if (!this.info) return;
    clearTimeout(this.#timer);
    this.busy = true;
    this.#timer = setTimeout(async () => {
      try {
        this.fidelity = null;
        this.#job = await backend.vectorize($state.snapshot(this.settings));
      } catch (e) {
        this.busy = false;
        this.say(t.errRun(String(e)), true);
      }
    }, delay);
  }

  set<K extends keyof Settings>(k: K, v: Settings[K]) {
    this.settings[k] = v;
    this.run();
  }

  reset = () => {
    this.settings = structuredClone(DEFAULTS);
    this.run();
  };

  toggleHidden(c: string) {
    this.hidden = this.hidden.includes(c) ? this.hidden.filter((x) => x !== c) : [...this.hidden, c];
  }

  /** Edits one colour of the current result: the palette becomes fixed. */
  editColor(from: string, to: string) {
    const list = this.settings.colors.kind === "fixed" ? [...this.settings.colors.list] : [...(this.result?.palette ?? [])];
    const i = list.indexOf(from);
    if (i >= 0) list[i] = to;
    else list.push(to);
    this.hidden = this.hidden.filter((x) => x !== from);
    this.set("colors", { kind: "fixed", list });
  }

  removeColor(c: string) {
    if (this.settings.colors.kind !== "fixed") return;
    const list = this.settings.colors.list.filter((x) => x !== c);
    if (list.length) this.set("colors", { kind: "fixed", list });
  }

  copy = async () => {
    if (!this.result) return;
    try {
      await backend.copySvg();
      this.say(t.copied);
    } catch (e) {
      this.say(String(e), true);
    }
  };

  async save() {
    if (!this.info || this.busy) return;
    localStorage.setItem("vectorr.export", JSON.stringify(this.exportOpts));
    try {
      const written = await backend.exportResult($state.snapshot(this.exportOpts), this.info.name);
      if (!written?.length) return;
      this.exportOpen = false;
      const where = written.length > 1 ? written[0].replace(/[\\/][^\\/]*$/, "") : written[0];
      this.say(t.saved(written.length, where));
    } catch (e) {
      this.say(t.errSave(String(e)), true);
    }
  }
}

export const app = new App();
