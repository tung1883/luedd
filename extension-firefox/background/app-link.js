import { APP_ORIGIN } from "../lib/defaults.js";
import { setConnected } from "./app-state.js";
import { log } from "./log.js";

/**
 * One request to the desktop app. Never throws.
 * Returns { ok, data }; `data` is null when the answer was not JSON.
 */
async function call(path, { method = "POST", body, timeout = 30000, slowIsDown = false } = {}) {
  const abort = new AbortController();
  const timer = setTimeout(() => abort.abort(), timeout);
  try {
    const response = await fetch(APP_ORIGIN + path, {
      method,
      signal: abort.signal,
      cache: "no-store",
      headers: body === undefined ? undefined : { "Content-Type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const text = await response.text();
    setConnected(response.ok);
    let data = null;
    try {
      data = text ? JSON.parse(text) : null;
    } catch {
      log.debug("reply was not JSON", path);
    }
    return { ok: response.ok, data };
  } catch (error) {
    // a slow job running out of time says nothing about whether the app is there
    if (!abort.signal.aborted || slowIsDown) setConnected(false);
    log.debug("request failed", path, error?.message);
    return { ok: false, data: null };
  } finally {
    clearTimeout(timer);
  }
}

export const readSync = () => call("/sync", { method: "GET", timeout: 4000, slowIsDown: true });

export const post = (path, body, options) => call(path, { ...options, body });

/** `/clear` takes an empty body. */
export const postEmpty = path => call(path);
