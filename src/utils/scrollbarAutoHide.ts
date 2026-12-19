/**
 * Per-scroller scrollbar auto-hide. A scroll event is emitted by the element
 * that actually scrolled, so only that element receives data-ui-scrolling;
 * sibling and ancestor scrollbars stay transparent. Each element has its own
 * idle timer, cleared 800ms after its last scroll event. The capture phase is
 * required because scroll events do not bubble.
 */
const IDLE_DELAY_MS = 800;
const SCROLLING_ATTRIBUTE = "data-ui-scrolling";

export function startScrollbarAutoHide() {
  if (typeof document === "undefined") return;
  const timers = new WeakMap<Element, number>();

  const show = (element: Element) => {
    const previousTimer = timers.get(element);
    if (previousTimer !== undefined) window.clearTimeout(previousTimer);
    if (!element.hasAttribute(SCROLLING_ATTRIBUTE)) {
      element.setAttribute(SCROLLING_ATTRIBUTE, "");
    }
    timers.set(
      element,
      window.setTimeout(() => {
        element.removeAttribute(SCROLLING_ATTRIBUTE);
        timers.delete(element);
      }, IDLE_DELAY_MS),
    );
  };

  const onScroll = (event: Event) => {
    const target = event.target;
    if (target instanceof Element) {
      show(target);
    } else if (target === document) {
      show(document.documentElement);
    }
  };
  document.addEventListener("scroll", onScroll, { capture: true, passive: true });
}
