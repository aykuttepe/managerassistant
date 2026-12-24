import { isTauri } from "@tauri-apps/api/core";
import { currentMonitor, getCurrentWindow, PhysicalPosition, PhysicalSize } from "@tauri-apps/api/window";
import { listen } from "@tauri-apps/api/event";

export const native = isTauri();
export const minimize = () => native && void getCurrentWindow().minimize();
export const closeApp = () => native && void getCurrentWindow().close();
export const onSummon = (fn: (hwnd: number) => void) =>
  listen<number>("command-focus", event => fn(event.payload));
// Otonom görev sürerken çubuk tıklamaları alttaki pencereye geçirir: ajan, çubuğun kapattığı
// hedefe de tıklayabilir. Kullanıcı fareyi oynatınca görev zaten durur.
export const passThrough = async (on: boolean) => {
  if (native) await getCurrentWindow().setIgnoreCursorEvents(on);
};
export const onTaskEvent = <T,>(fn: (event: T) => void) =>
  listen<T>("task-event", event => fn(event.payload));
// Acil durdurma kısayolu duraklatılmış görevi de siler; kimliği bildirilir.
export const onTaskStopped = (fn: (taskId: string) => void) =>
  listen<string>("task-stopped", event => fn(event.payload));

export type Layout = "bar" | "panel" | "developer";
type Anchor = { center: number; bottom: number };
let anchor: Anchor | undefined;
let last: Layout | undefined;
let lastHeight = 0;
let queue = Promise.resolve();

function fit(n: number, lo: number, hi: number) {
  return Math.min(Math.max(n, lo), Math.max(lo, hi));
}

// Keep the command line in place when a panel opens above it, even across mixed-DPI monitors.
async function resize(layout: Layout, heightHint: number) {
  if (!native || (layout === last && lastHeight === heightHint)) return;
  const win = getCurrentWindow();
  const [monitor, pos, size, scale] = await Promise.all([
    currentMonitor(), win.outerPosition(), win.outerSize(), win.scaleFactor(),
  ]);
  const area = monitor?.workArea ?? {
    position: { x: 0, y: 0 },
    size: { width: screen.availWidth * scale, height: screen.availHeight * scale },
  };
  const { x, y } = area.position;
  const { width, height } = area.size;
  if (last === "bar") {
    anchor = { center: pos.x + size.width / 2, bottom: pos.y + size.height };
  }
  const dev = layout === "developer";
  const w = Math.min(width, Math.round((dev ? 1180 : 640) * scale));
  const h = Math.min(height, Math.round(heightHint * scale));
  const cx = (!dev && anchor?.center) || x + width / 2;
  const bottom = dev ? y + (height + h) / 2 : anchor?.bottom ?? y + height - 22 * scale;
  const target = new PhysicalPosition(
    Math.round(fit(cx - w / 2, x, x + width - w)),
    Math.round(fit(bottom - h, y, y + height - h)),
  );
  await win.setAlwaysOnTop(!dev);
  await win.setSize(new PhysicalSize(w, h));
  await win.setPosition(target);
  last = layout;
  lastHeight = heightHint;
}

export function setLayout(next: Layout, sheetHeight = 0) {
  const height = next === "developer" ? 800 : next === "bar" ? 132 : 140 + Math.min(360, Math.ceil(sheetHeight));
  queue = queue.catch(() => {}).then(() => resize(next, height));
  return queue;
}
export const onVoiceEvent = <T,>(fn: (event: T) => void) =>
  listen<T>("voice-event", event => fn(event.payload));
