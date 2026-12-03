import { ext } from "./browser-api.js";
import { changed, keep } from "./session-store.js";

const emptyConfig = () => ({
  fileExts: [], requestFileExts: [], blockedHosts: [], matchingHosts: [], mediaTypes: [],
  pageHosts: [], tabsWatcher: [], urlPatterns: [], providers: [], serverBuild: "",
});

const state = {
  connected: false,
  appEnabled: false,
  userDisabled: false,
  configured: false,
  config: emptyConfig(),
};

const listeners = new Set();
const announce = () => {
  changed("app");
  for (const listener of listeners) listener();
};

export const onStateChange = listener => listeners.add(listener);

export const config = () => state.config;
export const hasConfig = () => state.configured;
export const isConnected = () => state.connected;
export const isAppEnabled = () => state.appEnabled;
export const isUserEnabled = () => !state.userDisabled;

/** Monitoring runs only with a reachable, enabled app and the user's switch on. */
export const isActive = () => state.connected && state.appEnabled && !state.userDisabled;

export function setConnected(value) {
  if (state.connected === value) return;
  state.connected = value;
  announce();
}

export function setAppEnabled(value) {
  if (state.appEnabled === value) return;
  state.appEnabled = value;
  announce();
}

/** Only `/sync` carries the whole configuration; other replies leave parts empty. */
export function applyConfig(reply) {
  const next = emptyConfig();
  for (const key in next) {
    const fits = Array.isArray(next[key]) ? Array.isArray(reply[key]) : typeof reply[key] === typeof next[key];
    if (fits) next[key] = reply[key];
  }
  const differs = !state.configured || JSON.stringify(next) !== JSON.stringify(state.config);
  state.config = next;
  state.configured = true;
  if (differs) announce();
}

export async function setUserEnabled(enabled) {
  const disabled = !enabled;
  if (state.userDisabled !== disabled) {
    state.userDisabled = disabled;
    announce();
  }
  await ext.storage.local.set({ userDisabled: disabled });
}

export async function loadUserSwitch() {
  const stored = await ext.storage.local.get("userDisabled");
  state.userDisabled = stored?.userDisabled === true;
}

keep("app", {
  dump: () => ({ connected: state.connected, appEnabled: state.appEnabled, configured: state.configured, config: state.config }),
  load: saved => Object.assign(state, saved),
});
