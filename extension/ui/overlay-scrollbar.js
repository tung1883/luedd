// A scrollbar drawn over the list, visible only while scrolling, hovered or dragged.
const MIN_KNOB = 28;
const IDLE_MS = 800;

/** `rail` holds one child, the knob. The native bar of `scroll` must be hidden by CSS. */
export function overlayScrollbar(scroll, rail) {
  const knob = rail.firstElementChild;
  let idle;

  function sync() {
    const { scrollTop, scrollHeight, clientHeight } = scroll;
    rail.hidden = scrollHeight <= clientHeight;
    if (rail.hidden) return;
    const height = Math.max(MIN_KNOB, rail.clientHeight * clientHeight / scrollHeight);
    knob.style.height = `${height}px`;
    knob.style.top = `${(rail.clientHeight - height) * scrollTop / (scrollHeight - clientHeight)}px`;
  }

  scroll.addEventListener("scroll", () => {
    sync();
    rail.classList.add("scrolling");
    clearTimeout(idle);
    idle = setTimeout(() => rail.classList.remove("scrolling"), IDLE_MS);
  });
  // rows come and go, open and close, and banners change the height
  new MutationObserver(sync).observe(scroll, { childList: true, subtree: true, attributeFilter: ["hidden"] });
  new ResizeObserver(sync).observe(scroll);

  knob.addEventListener("pointerdown", down => {
    down.preventDefault();
    knob.setPointerCapture(down.pointerId);
    knob.classList.add("drag");
    const from = scroll.scrollTop;
    const ratio = (scroll.scrollHeight - scroll.clientHeight) / (rail.clientHeight - knob.offsetHeight || 1);
    const move = event => { scroll.scrollTop = from + (event.clientY - down.clientY) * ratio; };
    knob.addEventListener("pointermove", move);
    knob.addEventListener("lostpointercapture", () => {
      knob.removeEventListener("pointermove", move);
      knob.classList.remove("drag");
    }, { once: true });
  });
  sync();
}
