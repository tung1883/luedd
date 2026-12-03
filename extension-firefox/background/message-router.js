import { barHandlers } from "./bar-requests.js";
import { ext, isOwnPage } from "./browser-api.js";
import { docsHandlers } from "./docs-requests.js";
import { instagramHandlers } from "./ig-requests.js";
import { jsonHandlers } from "./json-requests.js";
import { ready } from "./lifecycle.js";
import { log } from "./log.js";
import { magnetHandlers } from "./magnet-requests.js";
import { popupHandlers } from "./popup-requests.js";

function handlerFor(type, sender) {
  const fromPages = [barHandlers, magnetHandlers, instagramHandlers, jsonHandlers, docsHandlers];
  const table = fromPages.find(t => Object.hasOwn(t, type));
  if (table) return table[type];
  // the popup's commands are not for content scripts
  return Object.hasOwn(popupHandlers, type) && isOwnPage(sender.url) ? popupHandlers[type] : null;
}

function onMessage(message, sender, respond) {
  if (sender.id !== ext.runtime.id || typeof message?.type !== "string") return false;
  const handler = handlerFor(message.type, sender);
  if (!handler) return false;
  ready
    .then(() => handler(message, sender))
    .catch(error => {
      log.warn(message.type, error?.message || error);
      return { ok: false };
    })
    .then(reply => {
      try {
        respond(reply);
      } catch {
        log.debug("sender went away", message.type);
      }
    });
  return true; // the reply comes later
}

export function listenForMessages() {
  ext.runtime.onMessage.addListener(onMessage);
}
