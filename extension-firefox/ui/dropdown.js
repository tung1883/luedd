// A <select> replacement: Firefox draws the native one with its own list and scrollbar.
const make = (tag, className, text) => {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
};

/** Fills `root` with a button and a listbox. Returns a setter that does not call `onPick`. */
export function dropdown(root, { label, choices, value, onPick }) {
  const toggle = make("button", "dd-toggle");
  toggle.type = "button";
  toggle.setAttribute("aria-haspopup", "listbox");
  const menu = make("ul", "dd-menu");
  menu.setAttribute("role", "listbox");
  menu.setAttribute("aria-label", label);

  const options = choices.map(([key, text]) => {
    const option = make("button", "", text);
    option.type = "button";
    option.dataset.value = key;
    option.setAttribute("role", "option");
    option.addEventListener("click", () => {
      set(key);
      open(false);
      toggle.focus();
      onPick(key);
    });
    const item = make("li");
    item.setAttribute("role", "presentation");
    item.append(option);
    menu.append(item);
    return option;
  });

  function set(key) {
    const [chosen, text] = choices.find(choice => choice[0] === key) || choices[0];
    toggle.textContent = text;
    toggle.setAttribute("aria-label", `${label}: ${text}`);
    for (const option of options) option.setAttribute("aria-selected", String(option.dataset.value === chosen));
  }

  function open(wanted) {
    menu.hidden = !wanted;
    toggle.setAttribute("aria-expanded", String(wanted));
    if (wanted) options.find(option => option.getAttribute("aria-selected") === "true").focus();
  }

  toggle.addEventListener("click", () => open(menu.hidden));
  root.addEventListener("keydown", event => {
    // preventDefault keeps Escape from closing the whole popup
    if (event.key === "Escape" && !menu.hidden) {
      event.preventDefault();
      open(false);
      toggle.focus();
      return;
    }
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    event.preventDefault();
    if (menu.hidden) return open(true);
    const step = event.key === "ArrowDown" ? 1 : -1;
    const next = options.indexOf(document.activeElement) + step;
    options[(next + options.length) % options.length].focus();
  });
  // Firefox on macOS does not focus clicked buttons, so listen for outside clicks too
  document.addEventListener("click", event => { if (!root.contains(event.target)) open(false); });
  root.addEventListener("focusout", event => {
    if (event.relatedTarget && !root.contains(event.relatedTarget)) open(false);
  });

  root.replaceChildren(toggle, menu);
  set(value);
  open(false);
  return set;
}
