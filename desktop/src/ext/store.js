/* Chrome Web Store detail pages: "Add to Ferrow" in place of the store's own install button
 * (falls back to a floating pill). Click = IPC {t:'storeAdd'}; Ferrow takes the extension id
 * from the tab's URL and asks natively before installing. Runs in every tab, does nothing elsewhere. */
(function () {
  if (window.top !== window || window.__ferrowStore) return;
  const host = location.hostname;
  if (host !== 'chromewebstore.google.com' && !(host === 'chrome.google.com' && location.pathname.startsWith('/webstore'))) return;
  window.__ferrowStore = 1;
  const ID = /\/detail\/(?:[^/]+\/)?([a-p]{32})(?:[/?#]|$)/;
  const LABEL = /^(add to chrome|add to brave|add to edge|get|install|remove from chrome|switch to chrome|available on chrome)/i;
  const send = () => { if (window.ipc) window.ipc.postMessage(JSON.stringify({ t: 'storeAdd' })); };
  let pill = null;
  function makeButton(like) {
    const b = document.createElement('button');
    b.type = 'button';
    b.textContent = 'Add to Ferrow';
    b.dataset.ferrowAdd = '1';
    if (like) {
      b.className = like.className;
      b.style.cssText = 'cursor:pointer';
    }
    // Ferrow's accent; text on accent = the on-accent colour.
    b.style.setProperty('--on-accent', '#0b1220');
    b.style.setProperty('background', '#38bdf8', 'important');
    b.style.setProperty('color', 'var(--on-accent)', 'important');
    b.style.setProperty('border', '0', 'important');
    if (!like) b.style.cssText += ';font:600 14px system-ui,-apple-system,"Segoe UI",sans-serif;padding:10px 18px;border-radius:10px;box-shadow:0 6px 20px rgba(0,0,0,.25)';
    b.addEventListener('click', e => { e.preventDefault(); e.stopPropagation(); send(); }, true);
    return b;
  }
  function storeButton() {
    for (const b of document.querySelectorAll('button')) {
      if (b.dataset.ferrowAdd || b.closest('[role=dialog]')) continue;
      const t = (b.innerText || b.textContent || '').trim();
      if (LABEL.test(t) && b.offsetParent !== null) return b;
    }
    return null;
  }
  function update() {
    const onDetail = ID.test(location.pathname);
    const mine = document.querySelector('button[data-ferrow-add]:not([data-ferrow-pill])');
    if (!onDetail) {
      if (mine) mine.remove();
      document.querySelectorAll('[data-ferrow-hidden]').forEach(el => { el.style.display = ''; delete el.dataset.ferrowHidden; });
      if (pill) { pill.remove(); pill = null; }
      return;
    }
    // The store keeps the view the user left in the page, hidden: a button there does not count.
    if (mine && mine.offsetParent !== null && mine.previousElementSibling && mine.previousElementSibling.dataset.ferrowHidden) return;
    const orig = storeButton();
    if (orig) {
      if (mine) mine.remove();
      const b = makeButton(orig);
      orig.dataset.ferrowHidden = '1';
      orig.style.display = 'none';
      orig.after(b);
      if (pill) { pill.remove(); pill = null; }
    } else if (!pill && document.body) {
      pill = makeButton(null);
      pill.dataset.ferrowPill = '1';
      pill.style.cssText += ';position:fixed;right:24px;bottom:24px;z-index:2147483647';
      document.body.appendChild(pill);
    }
  }
  let t = 0;
  const later = () => { if (!t) t = setTimeout(() => { t = 0; update(); }, 250); };
  const start = () => {
    update();
    new MutationObserver(later).observe(document.documentElement, { childList: true, subtree: true });
    // The store is a single-page app: watch the address too.
    let last = location.href;
    setInterval(() => { if (location.href !== last) { last = location.href; update(); } }, 500);
  };
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', start);
  else start();
})();
