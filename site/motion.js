// Shared, decorative motion. Without script, or with reduced motion,
// every block is simply shown. No storage, no network.
const MOTION = !matchMedia("(prefers-reduced-motion: reduce)").matches && "IntersectionObserver" in window;

if (MOTION) {
  document.documentElement.classList.add("motion");
  // Children of [data-reveal] rise into view once, staggered per batch.
  const shown = new IntersectionObserver((entries) => {
    let order = 0;
    for (const entry of entries) {
      if (!entry.isIntersecting) continue;
      entry.target.style.transitionDelay = `${order++ * 80}ms`;
      entry.target.classList.add("shown");
      shown.unobserve(entry.target);
    }
  }, { rootMargin: "0px 0px -6% 0px", threshold: 0.06 });
  for (const el of document.querySelectorAll("[data-reveal] > *")) {
    el.classList.add("reveal");
    shown.observe(el);
  }
}
