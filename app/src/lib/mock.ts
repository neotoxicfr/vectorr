// Development stand-in for the engine, used when the page runs in a plain browser (vite dev):
// a synthetic logo and a hand-written vector result, so the interface can be inspected and
// tested without the desktop shell.
import type { Backend, Events, ImageInfo, Result } from "./backend";

const W = 500;
const H = 400;
const SHAPES: [string, string][] = [
  ["#fdfaf5", `M0 0H${W}V${H}H0Z`],
  ["#da2c38", "M245 160a95 95 0 1 1-190 0a95 95 0 1 1 190 0Z"],
  ["#1f4ea8", "M230 90H420a20 20 0 0 1 20 20V220a20 20 0 0 1-20 20H230a20 20 0 0 1-20-20V110a20 20 0 0 1 20-20Z"],
  ["#2e9b57", "M140 255L220 360H60Z"],
  ["#151515", "M300 190L318 243L374 243L329 276L346 330L300 297L254 330L271 276L226 243L282 243Z"],
  ["#f2b704", "M400 330a68 42 -20 1 1-.1 0Z"],
];
const COVER = [0.62, 0.14, 0.13, 0.04, 0.02, 0.05];
const svg = (o = 1) =>
  `<svg xmlns="http://www.w3.org/2000/svg" width="${W}" height="${H}" viewBox="0 0 ${W} ${H}">` +
  SHAPES.map(([c, d]) => `<path fill="${c}" data-c="${c}" d="${d}"/>`).join("") +
  "</svg>".repeat(o);

let ev: Events | null = null;
let job = 0;
const info: ImageInfo = { name: "logo-demo", w: W, h: H, hasAlpha: false };

export const mockBackend: Backend = {
  pickAndOpen: async () => info,
  recent: async () => ["C:\\Images\\logo-demo.png", "D:\\Clients\\2026\\Boulangerie Martin\\plage-coucher-de-soleil.jpg"],
  openRecent: async () => info,
  paste: async () => info,
  async sourceUrl() {
    const img = new Image();
    img.src = `data:image/svg+xml,${encodeURIComponent(svg())}`;
    await img.decode();
    const c = new OffscreenCanvas(W, H);
    const g = c.getContext("2d")!;
    g.imageSmoothingEnabled = false;
    g.drawImage(img, 0, 0);
    // A little noise so "original" and "vector" differ visibly.
    const d = g.getImageData(0, 0, W, H);
    for (let i = 0; i < d.data.length; i += 4) {
      const n = (Math.random() - 0.5) * 18;
      d.data[i] += n;
      d.data[i + 1] += n;
      d.data[i + 2] += n;
    }
    g.putImageData(d, 0, 0);
    return URL.createObjectURL(await c.convertToBlob());
  },
  async vectorize() {
    const j = ++job;
    const stages = ["prepare", "palette", "segment", "trace", "fit"];
    stages.forEach((s, i) => setTimeout(() => ev?.progress(j, s, false), i * 60));
    setTimeout(() => {
      const r: Result = {
        job: j,
        preview: false,
        svg: svg(),
        shapes: SHAPES.length,
        nodes: 58,
        colors: SHAPES.length,
        millis: 38,
        bytes: svg().length,
        palette: SHAPES.map(([c]) => c),
        layers: SHAPES.map(([color], i) => ({ color, shapes: 1, coverage: COVER[i], background: i === 0 })),
      };
      ev?.result(r);
      ev?.fidelity({ job: j, ssim: 0.991, deltaE: 0.42 });
    }, stages.length * 60);
    return j;
  },
  cancel: async () => {},
  exportResult: async () => ["C:\\demo\\logo-demo.svg"],
  copySvg: async () => {},
  async listen(e) {
    ev = e;
    return () => (ev = null);
  },
  onDrop: async () => () => {},
  // `?update` in the address shows the update notice while working on the interface.
  update: async () =>
    location.search.includes("update")
      ? { version: "9.9.9", install: () => new Promise((r) => setTimeout(r, 1500)) }
      : null,
};
