import { isWebUrl } from "../lib/urls.js";
import { post } from "./app-link.js";
import { ext } from "./browser-api.js";
import { log } from "./log.js";

const LONG = { timeout: 180000 };
const A4_INCHES = { paperWidth: 8.27, paperHeight: 11.69 };

const meta = ({ site, title, url }) => ({ site, title, url });

async function forward(path, body) {
  const { data } = await post(path, body, LONG);
  return data ?? { ok: false };
}

async function toBase64(blob) {
  const bytes = new Uint8Array(await blob.arrayBuffer());
  let binary = "";
  for (let i = 0; i < bytes.length; i += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  }
  return btoa(binary);
}

/** A page image (data URL or address) as base64 JPEG on a white background. */
async function pageAsJpeg({ data, url }) {
  // already a JPEG: nothing transparent to flatten, and no reason to recompress
  if (data?.startsWith("data:image/jpeg;base64,")) return data.slice(data.indexOf(",") + 1);
  const source = data?.startsWith("data:image/") ? data : url;
  if (!source || !(source.startsWith("data:image/") || isWebUrl(source))) throw new Error("no page image");
  const response = await fetch(source, { credentials: "include" });
  if (!response.ok) throw new Error("page image " + response.status);
  const bitmap = await createImageBitmap(await response.blob());
  try {
    const canvas = new OffscreenCanvas(bitmap.width, bitmap.height);
    const paint = canvas.getContext("2d");
    paint.fillStyle = "#fff";
    paint.fillRect(0, 0, bitmap.width, bitmap.height);
    paint.drawImage(bitmap, 0, 0);
    return await toBase64(await canvas.convertToBlob({ type: "image/jpeg", quality: 0.95 }));
  } finally {
    bitmap.close();
  }
}

async function page(message) {
  try {
    const data = await pageAsJpeg(message);
    const reply = await post("/docs/page", { id: message.id, n: message.n, data }, LONG);
    return { ok: reply.data?.ok === true };
  } catch (error) {
    log.warn("page not captured", error?.message);
    return { ok: false };
  }
}

async function printTab(tabId) {
  const target = { tabId };
  await ext.debugger.attach(target, "1.3");
  try {
    await ext.debugger.sendCommand(target, "Emulation.setEmulatedMedia", { media: "screen" });
    const result = await ext.debugger.sendCommand(target, "Page.printToPDF", {
      ...A4_INCHES,
      marginTop: 0, marginBottom: 0, marginLeft: 0, marginRight: 0,
      printBackground: true,
    });
    return result.data;
  } finally {
    await ext.debugger.detach(target).catch(() => {});
  }
}

async function print(message, sender) {
  const failed = { ok: false, fallback: true };
  if (!ext.debugger || !sender.tab) return failed;
  try {
    const data = await printTab(sender.tab.id);
    const reply = await post("/docs/file", { ...meta(message), data }, LONG);
    return reply.data?.ok === true ? { ok: true } : failed;
  } catch (error) {
    log.warn("print to PDF failed", error?.message);
    return failed;
  }
}

export const docsHandlers = {
  "docs-begin": message => forward("/docs/begin", meta(message)),
  "docs-finish": message => forward("/docs/finish", { id: message.id }),
  "docs-abort": message => forward("/docs/abort", { id: message.id }),
  "docs-page": page,
  "docs-print": print,
};
