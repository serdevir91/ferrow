/* Shared motion of Ferrow's own pages; look.rs puts it into every one. HTML strings come in already escaped. */
window.Motion = (() => {
  const calm = matchMedia('(prefers-reduced-motion:reduce)');
  const EASE = 'cubic-bezier(.22,1,.36,1)', EXIT = 'cubic-bezier(.4,0,.7,.2)', T1 = 160, T2 = 280;
  const still = el => calm.matches || document.hidden || !el.getClientRects().length;

  /** Frame of `el` folded away along the direction its neighbours follow it, its gap included. */
  function folded(el) {
    const p = getComputedStyle(el.parentNode), s = getComputedStyle(el), f = {opacity: 0, overflow: 'hidden'};
    if (p.display.includes('grid') || s.display === 'inline' || s.position === 'absolute' || s.position === 'fixed') return {opacity: 0};
    const row = p.display.includes('flex') ? p.flexDirection.startsWith('row') : s.display.startsWith('inline');
    const [size, a, b, gap] = row ? ['Width', 'Left', 'Right', p.columnGap] : ['Height', 'Top', 'Bottom', p.rowGap];
    f[size.toLowerCase()] = f['min' + size] = f['padding' + a] = f['padding' + b] = f['margin' + a] = '0px';
    f[`border${a}Width`] = f[`border${b}Width`] = '0px';
    f['margin' + b] = -(p.display.includes('flex') && parseFloat(gap) || 0) + 'px';
    return f;
  }
  const open = el => { const s = getComputedStyle(el); return {overflow: 'hidden', width: s.width, height: s.height}; };

  /** `el` was just added or shown: its place opens while it fades in. */
  function enter(el) {
    if (still(el)) return null;
    const from = folded(el), to = 'height' in from || 'width' in from ? open(el) : {};
    return el.animate([from, to], {duration: T2, easing: EASE});
  }
  function exit(el, fold) {
    const to = fold ? folded(el) : {opacity: 0};
    const from = 'height' in to || 'width' in to ? open(el) : {};
    if (!('height' in to)) to.transform = 'scale(.98)';
    return el.animate([from, to], {duration: T1, easing: EXIT, fill: 'forwards'});
  }
  /** Fades `el` out and removes it; with `fold` its place closes too. A second call does nothing. */
  function leave(el, fold = false) {
    if (el.__out) return;
    el.__out = true;
    if (still(el) || el.matches('[data-now]') || el.querySelector('[data-now]')) { el.remove(); return; } // data-now: never lingers (a shown password)
    el.classList.add('leaving');
    exit(el, fold).onfinish = () => el.remove();
  }
  /** Shows or hides a block that stays in the page. `soft` = false: at once (the first state of a page). */
  function show(el, on, soft = true) {
    if (el.__shown === undefined) el.__shown = getComputedStyle(el).display !== 'none';
    if (el.__shown === on) return;
    el.__shown = on;
    if (el.__a) { el.__a.onfinish = null; el.__a.cancel(); el.__a = null; }
    el.classList.remove('leaving');
    const set = v => { el.hidden = !v; el.style.display = v ? '' : 'none'; };
    if (on) { set(true); if (soft) el.__a = enter(el); return; }
    if (!soft || still(el)) return set(false);
    el.classList.add('leaving');
    const a = el.__a = exit(el, true);
    a.onfinish = () => { set(false); el.classList.remove('leaving'); a.cancel(); el.__a = null; };
  }

  /** Listener that `morph` can replace. */
  function on(el, type, fn) {
    const all = el.__on || (el.__on = {});
    if (!(type in all)) el.addEventListener(type, e => all[type] && all[type].call(el, e));
    all[type] = fn;
  }
  const key = n => n.nodeType !== 1 ? '' : n.dataset.k || n.dataset.id || n.dataset.type || n.id;
  /** Makes `a` look like `b` and keeps its nodes, so transitions run, hover and focus stay. */
  function morph(a, b) {
    const keep = b.dataset.keep && a.dataset.keep === b.dataset.keep; // same picture: leave it alone
    for (const {name} of [...a.attributes]) if (!b.hasAttribute(name) && name !== 'open') a.removeAttribute(name);
    for (const {name, value} of b.attributes) if (a.getAttribute(name) !== value) a.setAttribute(name, value);
    if (a.__on || b.__on) {
      for (const t in a.__on) if (!b.__on || !(t in b.__on)) a.__on[t] = null;
      for (const t in b.__on) on(a, t, b.__on[t]);
    }
    if ('checked' in a && a.checked !== b.checked) a.checked = b.checked;
    if ('value' in a && a !== document.activeElement && a.value !== b.value) a.value = b.value;
    if (keep) return;
    const left = [...a.childNodes].filter(n => !n.__out);
    const pairs = [...b.childNodes].map(y => {
      const i = left.findIndex(x => x.nodeName === y.nodeName && key(x) === key(y));
      return [i < 0 ? null : left.splice(i, 1)[0], y];
    });
    left.forEach(n => n.nodeType === 1 ? leave(n, true) : n.remove());
    let at = a.firstChild;
    for (const [x, y] of pairs) {
      while (at && at.__out) at = at.nextSibling;
      if (!x) { a.insertBefore(y, at); if (y.nodeType === 1) enter(y); continue; }
      if (x === at) at = at.nextSibling; else a.insertBefore(x, at);
      if (x.nodeType === 1) morph(x, y); else if (x.data !== y.data) x.data = y.data;
    }
  }

  const make = html => { const t = document.createElement('template'); t.innerHTML = html.trim(); return t.content.firstElementChild; };
  /**
   * Shows `items` ([key, html of one element]) in `box`. Rows keep their node: new ones open, gone ones close, moved
   * ones glide, changed ones change in place. The first fill and big changes (a search) are not animated.
   * `ready(el)` runs for new and changed rows.
   */
  function keyed(box, items, ready) {
    const old = new Map(), want = new Set(), fresh = [];
    for (const n of [...box.children]) if (!n.__out) n.__k === undefined ? n.remove() : old.set(n.__k, n);
    const nodes = items.map(([k, html]) => {
      k = String(k);
      while (want.has(k)) k += '+';
      want.add(k);
      let n = old.get(k);
      if (!n) { n = make(html); n.__k = k; fresh.push(n); }
      else if (n.__html !== html) morph(n, make(html));
      else return n;
      n.__html = html;
      return n;
    });
    const gone = [...old.values()].filter(n => !want.has(n.__k)), stay = nodes.filter(n => old.has(n.__k));
    const quiet = !box.__filled || fresh.length + gone.length > 12 || still(box);
    const moved = !quiet && [...old.keys()].filter(k => want.has(k)).join('\n') !== stay.map(n => n.__k).join('\n');
    const was = moved && new Map(stay.map(n => [n, n.getBoundingClientRect().top]));
    gone.forEach(n => quiet ? n.remove() : leave(n, true));
    let at = box.firstChild;
    for (const n of nodes) {
      while (at && at.__out) at = at.nextSibling;
      if (n === at) at = at.nextSibling; else box.insertBefore(n, at);
    }
    if (was) was.forEach((top, n) => {
      const d = top - n.getBoundingClientRect().top;
      if (Math.abs(d) > 1) n.animate([{transform: `translateY(${d}px)`}, {transform: 'none'}], {duration: T2, easing: EASE});
    });
    if (ready) nodes.forEach(n => { if (fresh.includes(n) || n.__seen !== n.__html) ready(n); n.__seen = n.__html; });
    if (!quiet) fresh.forEach(enter);
    box.__filled = true;
  }
  /** Text only when it differs: a selection in it stays. */
  const text = (el, s) => { if (el.textContent !== String(s)) el.textContent = s; };
  return {calm, enter, leave, show, on, morph, keyed, text};
})();
