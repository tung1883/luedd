import { filterList, TYPE_CHOICES } from "../lib/list-filter.js";
import { listType } from "../lib/media-kind.js";
import { isWebUrl, shortenMiddle } from "../lib/urls.js";
import { dropdown } from "./dropdown.js";
import { overlayScrollbar } from "./overlay-scrollbar.js";

const ext = globalThis.browser?.runtime ? globalThis.browser : globalThis.chrome;
const $ = id => document.getElementById(id);
const POLL_MS = 3000;
const ADDRESS_CHARS = 52;
const UPDATE_COMMAND = 'python -m pip install --user -U "yt-dlp[default]"';
const BAR_MODES = [["video", "On video"], ["all", "Everywhere"], ["off", "Off"]];

const state = { list: [], connected: true, appEnabled: true, enabled: true, loaded: false };
const rows = new Map(); // address -> row
const filters = { query: "", type: "all", hide: "" };
let showType, showBarMode;

async function ask(message) {
  try {
    return (await ext.runtime.sendMessage(message)) ?? null;
  } catch {
    return null;
  }
}

// page-controlled text only ever goes in through textContent
function element(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function button(className, text, onClick) {
  const node = element("button", className, text);
  node.type = "button";
  node.addEventListener("click", onClick);
  return node;
}

const setText = (node, text) => { if (node.textContent !== text) node.textContent = text; };

// ---- adding ----

async function addEntry(row, control, label, quality) {
  control.disabled = true;
  control.textContent = "Adding\u2026";
  const reply = await ask({ type: "vid", vid: row.item.id, url: row.item.url, quality });
  const [text, tone] = reply?.success ? ["Added", "good"]
    : !reply || reply.connected === false ? ["App not running", "bad"]
    : ["Failed", "bad"];
  control.textContent = text;
  control.classList.add(tone);
  setTimeout(() => {
    control.textContent = label;
    control.classList.remove(tone);
    control.disabled = false;
  }, 1800);
}

function addButton(row, className, label, quality) {
  const control = button(className, label, () => addEntry(row, control, label, quality));
  return control;
}

// ---- previews ----

async function loadPreview(row) {
  const reply = await ask({ type: "preview", vid: row.item.id, url: row.item.url });
  const data = reply?.previewDataUrl;
  if (typeof data !== "string" || !data.startsWith("data:image/")) return;
  const image = element("img", reply.previewKind === "square" ? "square" : "");
  image.alt = "";
  image.src = data;
  row.thumb.replaceChildren(image);
}

const visibility = new IntersectionObserver(entries => {
  for (const entry of entries) {
    const row = rows.get(entry.target.dataset.url);
    if (!entry.isIntersecting || !row || !state.connected) continue;
    visibility.unobserve(entry.target);
    loadPreview(row);
  }
}, { rootMargin: "60px" });

// ---- rows ----

function copyable(label, value) {
  const line = element("div", "address");
  const short = shortenMiddle(value, ADDRESS_CHARS);
  const text = element("span", "value", short);
  text.title = "Double-click to copy";
  text.addEventListener("dblclick", async () => {
    try {
      await navigator.clipboard.writeText(value);
      text.textContent = "Copied";
    } catch {
      text.textContent = "Copy failed";
    }
    setTimeout(() => { text.textContent = short; }, 1200);
  });
  line.append(element("span", "tag", label), text);
  return line;
}

function failureNotice(error, retry) {
  const notice = element("div", "notice");
  const actions = element("div", "actions");
  actions.append(button("main-action", "Try again", retry));
  if (error.action === "open") {
    actions.append(button("ghost", "Open L\u00fcdd", () => ask({ type: "focus-app" })));
  } else if (error.action === "update") {
    const copy = button("ghost", "Copy update command", async () => {
      try {
        await navigator.clipboard.writeText(UPDATE_COMMAND);
        copy.textContent = "Copied";
      } catch {
        copy.textContent = "Copy failed";
      }
    });
    actions.append(copy);
  }
  notice.append(element("strong", "", error.title), element("p", "", error.message), actions);
  if (error.detail) {
    const details = element("details");
    details.append(element("summary", "", "Details"), element("code", "", error.detail));
    notice.append(details);
  }
  return notice;
}

async function loadQualities(row) {
  row.qualitiesAsked = true;
  row.qualities.replaceChildren(element("span", "muted", "Checking qualities\u2026"));
  const reply = await ask({ type: "probe-quality", vid: row.item.id, url: row.item.url });
  if (!reply) {
    row.qualitiesAsked = false;
    row.qualities.replaceChildren();
    return;
  }
  if (reply.error) {
    row.qualitiesAsked = false; // opening the row again retries
    row.qualities.replaceChildren(failureNotice(reply.error, () => loadQualities(row)));
    return;
  }
  const variants = reply.variants || [];
  if (!variants.length) {
    row.qualities.replaceChildren(element("span", "muted", "No other qualities."));
    return;
  }
  row.qualities.replaceChildren(...variants.map(v => addButton(row, "chip", String(v.label), v.variant_key)));
}

function fillAddresses(row) {
  const { item } = row;
  const lines = [];
  if (item.pageUrl && item.pageUrl !== item.url) lines.push(copyable("Page", item.pageUrl));
  lines.push(copyable("Address", item.url));
  row.addresses.replaceChildren(...lines);
}

function toggle(row) {
  row.open = !row.open;
  row.node.classList.toggle("open", row.open);
  row.summary.setAttribute("aria-expanded", String(row.open));
  row.details.hidden = !row.open;
  if (!row.open) return;
  fillAddresses(row);
  const probable = ["video", "hls", "dash", "other"].includes(listType(row.item)) && isWebUrl(row.item.url);
  if (probable && !row.qualitiesAsked && state.connected) loadQualities(row);
}

function createRow(item) {
  const row = { item, open: false, qualitiesAsked: false };
  row.node = element("li", "entry");
  row.node.dataset.url = item.url;

  row.thumb = button("thumb", "", () => {
    if (isWebUrl(row.item.url)) ext.tabs.create({ url: row.item.url });
  });
  row.thumb.title = "Open address";
  row.thumb.append(element("span", "glyph"));

  row.summary = button("summary", "", () => toggle(row));
  row.summary.setAttribute("aria-expanded", "false");
  row.name = element("span", "name");
  row.info = element("span", "info");
  row.summary.append(row.name, row.info);

  const head = element("div", "head");
  head.append(row.thumb, row.summary, addButton(row, "add", "Add"));

  row.details = element("div", "details");
  row.details.hidden = true;
  row.addresses = element("div", "");
  row.qualities = element("div", "qualities");
  row.details.append(row.addresses, row.qualities);

  row.node.append(head, row.details);
  return row;
}

function updateRow(row, item) {
  const moved = row.item.pageUrl !== item.pageUrl;
  row.item = item;
  setText(row.name, item.text || item.url);
  const details = [item.info, item.provider].filter(part => part && part !== item.text).join(" \u00b7 ");
  setText(row.info, details || listType(item));
  const glyph = row.thumb.querySelector(".glyph");
  if (glyph) setText(glyph, listType(item).slice(0, 3).toUpperCase());
  if (row.open && moved) fillAddresses(row);
}

// ---- rendering ----

function render() {
  $("banner-offline").hidden = state.connected;
  $("banner-paused").hidden = !state.connected || state.appEnabled;
  const monitor = $("monitor");
  monitor.checked = state.enabled;
  monitor.disabled = !state.connected || !state.appEnabled;

  const present = new Set(state.list.map(item => item.url));
  for (const [url, row] of rows) {
    if (present.has(url)) continue;
    visibility.unobserve(row.node);
    row.node.remove();
    rows.delete(url);
  }

  // newest first
  const { shown, hidden } = filterList([...state.list].reverse(), filters);
  const visible = new Set(shown.map(item => item.url));
  for (const [url, row] of rows) if (!visible.has(url)) row.node.remove();

  const list = $("list");
  shown.forEach((item, position) => {
    let row = rows.get(item.url);
    const fresh = !row;
    if (fresh) {
      row = createRow(item);
      rows.set(item.url, row);
    }
    updateRow(row, item);
    // move only what is out of place, so focus and scrolling survive a refresh
    if (list.children[position] !== row.node) list.insertBefore(row.node, list.children[position] || null);
    if (fresh) visibility.observe(row.node);
  });

  setText($("tally"), `${shown.length} shown \u00b7 ${hidden} hidden`);
  const empty = $("empty");
  empty.hidden = !state.loaded || shown.length > 0;
  setText(empty, state.list.length ? "Nothing matches the filters." : "Nothing detected yet. Play a video or open a file.");
}

let refreshing = false;
async function refresh() {
  if (refreshing) return;
  refreshing = true;
  const reply = await ask({ type: "stat" });
  refreshing = false;
  if (!reply || !Array.isArray(reply.list)) return;
  const { list, connected, appEnabled, enabled } = reply;
  Object.assign(state, { list, connected, appEnabled, enabled, loaded: true });
  if (!connected && !list.length) {
    location.replace("offline.html");
    return;
  }
  render();
}

// ---- controls ----

function saveFilters() {
  ext.storage.local.set({ popupFilters: { type: filters.type, hide: filters.hide } });
}

function bindControls() {
  showType = dropdown($("type"), {
    label: "Type",
    choices: TYPE_CHOICES,
    value: filters.type,
    onPick: type => { filters.type = type; saveFilters(); render(); },
  });
  showBarMode = dropdown($("bar-mode"), {
    label: "Page button",
    choices: BAR_MODES,
    value: "video",
    onPick: barMode => ext.storage.local.set({ barMode }),
  });
  overlayScrollbar(document.querySelector("main"), $("rail"));
  $("search").addEventListener("input", e => { filters.query = e.target.value; render(); });
  $("hide").addEventListener("input", e => { filters.hide = e.target.value; saveFilters(); render(); });
  $("reset").addEventListener("click", () => {
    Object.assign(filters, { query: "", type: "all", hide: "" });
    $("search").value = "";
    $("hide").value = "";
    showType("all");
    saveFilters();
    render();
  });
  $("refresh").addEventListener("click", refresh);
  $("clear").addEventListener("click", async () => { await ask({ type: "clear" }); refresh(); });
  $("monitor").addEventListener("change", async e => {
    state.enabled = e.target.checked;
    await ask({ type: "cmd", enabled: state.enabled });
    refresh();
  });
}

async function start() {
  bindControls();
  const stored = (await ext.storage.local.get(["barMode", "popupFilters"])) || {};
  showBarMode(stored.barMode || "video");
  Object.assign(filters, stored.popupFilters || {});
  showType(filters.type);
  $("hide").value = filters.hide;
  await refresh();
  setInterval(refresh, POLL_MS);
}

start();
