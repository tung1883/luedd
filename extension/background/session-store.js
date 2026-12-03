import { ext } from "./browser-api.js";
import { log } from "./log.js";

// State that must outlive a suspended worker, but not the browser session.
const sections = new Map();
const timers = new Map();

export function keep(name, { dump, load }) {
  sections.set(name, { dump, load });
}

export function changed(name) {
  if (timers.has(name) || !ext.storage.session) return;
  timers.set(name, setTimeout(async () => {
    timers.delete(name);
    try {
      await ext.storage.session.set({ [name]: sections.get(name).dump() });
    } catch (error) {
      log.warn("could not save", name, error?.message);
    }
  }, 250));
}

export async function restoreAll() {
  if (!ext.storage.session) return;
  try {
    const saved = await ext.storage.session.get([...sections.keys()]);
    for (const [name, section] of sections) {
      if (saved[name] !== undefined) section.load(saved[name]);
    }
  } catch (error) {
    log.warn("could not restore state", error?.message);
  }
}
