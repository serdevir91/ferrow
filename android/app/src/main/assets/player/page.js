// Runs at the start of every document and frame (DocStart.kt), before the page's own scripts. __TOKEN__ is a secret of
// this WebView: the bridge ignores calls without it, so a page cannot use it.
// 1. Filter scriptlets and hiding rules for this frame. 2. Tells the app what every tap hit (pop-up guard).
// 3. Ferrow's player: controls over the page's own <video>, in the page and in full screen. The video element is never
// replaced or loaded again, so full screen opens at once and the position stays. Nothing here uses innerHTML or <style>:
// pages with a strict Content-Security-Policy would block them.
(function () {
'use strict';
var T = '__TOKEN__', B = window.__ferrowVid, W = window, D = document;
if (!B || W.__ferrowTap) return;
var cfg;
try { cfg = JSON.parse(B.cfg(T, location.href)); } catch (e) { return; }
if (!cfg.ok) return;
W.__ferrowTap = 1; // the late tap reporter is not needed here
// The page may replace these later.
var later = W.setTimeout.bind(W), stopT = W.clearTimeout.bind(W), every = W.setInterval.bind(W), raf = W.requestAnimationFrame.bind(W);
var reqFull = Element.prototype.requestFullscreen, exitFull = Document.prototype.exitFullscreen, mkShadow = Element.prototype.attachShadow;
var on = function (t, ev, fn, o) { EventTarget.prototype.addEventListener.call(t, ev, fn, o); };

// ---------------------------------------------------------------- 1. filters
function filters() {
  if (W.__ferrowCosDone) return;
  try { var js = B.page(T, location.href); if (js) (0, eval)(js); } catch (e) {} // a strict policy refuses eval: the app injects later
}
if (cfg.block) { filters(); on(D, 'DOMContentLoaded', filters, true); }

// ---------------------------------------------------------------- 2. taps
var HIT = 'a[href],button,[role=button],[role=link],[role=menuitem],[role=tab],[role=option],input,select,textarea,label,summary,video,[onclick],[contenteditable],[tabindex]';
var trap = null;
/** A big element with nothing to see in it: an ad script's tap catcher over the page or the video. */
function seeThrough(e) {
  if (!e || e === D.documentElement || e === D.body || e.nodeType !== 1 || e.tagName === 'VIDEO' || e.tagName === 'CANVAS') return false;
  var r = e.getBoundingClientRect();
  if (r.width * r.height < innerWidth * innerHeight * 0.12) return false;
  var c = getComputedStyle(e);
  if (+c.opacity < 0.05) return true;
  if ((e.textContent || '').trim() || e.querySelector('img,video,canvas,svg,iframe,input,button')) return false;
  return c.backgroundImage === 'none' && /^rgba\(.*, ?0(\.0\d*)?\)$/.test(c.backgroundColor) && e.tagName !== 'IFRAME';
}
/** The spot lies on a video or an embedded frame, or element [t] covers half of the window. */
function overMedia(t, x, y) {
  var r = t.getBoundingClientRect();
  if (r.width * r.height > innerWidth * innerHeight * 0.5) return true;
  return D.elementsFromPoint(x, y).some(function (u) { return u.tagName === 'VIDEO' || u.tagName === 'IFRAME'; });
}
var tapSeen = 0;
function tapped(e) {
  var t = e.composedPath ? e.composedPath()[0] : e.target;
  if (!t || t.nodeType !== 1) t = e.target;
  tapSeen = Date.now();
  var hit = !!(t && t.closest && t.closest(HIT)), a = t && t.closest && t.closest('a[href]');
  var st = seeThrough(t);
  // A clear link to another site laid over the page or its video is a tap catcher too. A video is no link either.
  if (st && a && a.hostname !== location.hostname && overMedia(t, e.clientX, e.clientY)) a = null;
  if (!a && t && t.tagName === 'VIDEO') hit = false;
  trap = st ? { el: t, n: B.blocked(T) } : null;
  B.tap(T, hit && !(st && !a) ? 1 : 0, a ? a.href : '');
}
/** The tap went into an ad's catcher and its pop-up was blocked: the catcher goes and the tap reaches what the user saw. */
function untrap(e) {
  var tr = trap; trap = null;
  if (!tr || e.target !== tr.el) return;
  var x = e.clientX, y = e.clientY;
  later(function () {
    if (B.blocked(T) === tr.n) return;
    if (tr.el.isConnected && seeThrough(tr.el)) tr.el.style.setProperty('pointer-events', 'none', 'important');
    var u = D.elementFromPoint(x, y);
    if (!u || u === tr.el || u === host || seeThrough(u) || !u.click) return;
    var a = u.closest('a[href]');
    if (a) B.tap(T, 1, a.href);
    u.click();
  }, 500);
}

// ---------------------------------------------------------------- 3. player: small tools
var host = null, sh = null, ui = {}, V = null, box = null, full = false, filled = null, inside = null;
var SVG = 'http://www.w3.org/2000/svg';
function h(tag, cls, kids, attrs) {
  var e = D.createElement(tag); if (cls) e.className = cls;
  if (attrs) for (var k in attrs) e.setAttribute(k, attrs[k]);
  (kids || []).forEach(function (c) { e.appendChild(typeof c === 'string' ? D.createTextNode(c) : c); });
  return e;
}
function icon(d) {
  var s = D.createElementNS(SVG, 'svg'), p = D.createElementNS(SVG, 'path');
  s.setAttribute('viewBox', '0 0 24 24'); p.setAttribute('d', d); s.appendChild(p); s.p = p; return s;
}
function btn(k, label, d, cls) { var b = h('button', cls || '', [icon(d)], { 'data-k': k, 'aria-label': label, type: 'button' }); return b; }
function css(e, o) { for (var k in o) e.style.setProperty(k, o[k], 'important'); }
var I = {
  play: 'M8 5v14l11-7z', pause: 'M6 19h4V5H6v14zm8-14v14h4V5h-4z',
  close: 'M19 6.41 17.59 5 12 10.59 6.41 5 5 6.41 10.59 12 5 17.59 6.41 19 12 13.41 17.59 19 19 17.59 13.41 12z',
  pip: 'M19 7h-8v6h8V7zm2-4H3c-1.1 0-2 .9-2 2v14c0 1.1.9 1.98 2 1.98h18c1.1 0 2-.88 2-1.98V5c0-1.1-.9-2-2-2zm0 16.01H3V4.98h18v14.03z',
  more: 'M12 8c1.1 0 2-.9 2-2s-.9-2-2-2-2 .9-2 2 .9 2 2 2zm0 2c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2zm0 6c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2z',
  lock: 'M12 17c1.1 0 2-.9 2-2s-.9-2-2-2-2 .9-2 2 .9 2 2 2zm6-9h-1V6c0-2.76-2.24-5-5-5S7 3.24 7 6h1.9c0-1.71 1.39-3.1 3.1-3.1 1.71 0 3.1 1.39 3.1 3.1v2H6c-1.1 0-2 .9-2 2v10c0 1.1.9 2 2 2h12c1.1 0 2-.9 2-2V10c0-1.1-.9-2-2-2zm0 12H6V10h12v10z',
  fit: 'M15 3l2.3 2.3-2.89 2.87 1.42 1.42L18.7 6.7 21 9V3zM3 9l2.3-2.3 2.87 2.89 1.42-1.42L6.7 5.3 9 3H3zm6 12-2.3-2.3 2.89-2.87-1.42-1.42L5.3 17.3 3 15v6zm12-6-2.3 2.3-2.87-2.89-1.42 1.42 2.89 2.87L15 21h6z',
  fill: 'M17 4h3c1.1 0 2 .9 2 2v2h-2V6h-3V4zM4 8V6h3V4H4c-1.1 0-2 .9-2 2v2h2zm16 8v2h-3v2h3c1.1 0 2-.9 2-2v-2h-2zM7 18H4v-2H2v2c0 1.1.9 2 2 2h3v-2zM18 8H6v8h12V8z',
  full: 'M7 14H5v5h5v-2H7v-3zm-2-4h2V7h3V5H5v5zm12 7h-3v2h5v-5h-2v3zM14 5v2h3v3h2V5h-5z',
  unfull: 'M5 16h3v3h2v-5H5v2zm3-8H5v2h5V5H8v3zm6 11h2v-3h3v-2h-5v5zm2-11V5h-2v5h5V8h-3z',
  vol: 'M3 9v6h4l5 5V4L7 9H3zm13.5 3c0-1.77-1.02-3.29-2.5-4.03v8.05c1.48-.73 2.5-2.25 2.5-4.02zM14 3.23v2.06c2.89.86 5 3.54 5 6.71s-2.11 5.85-5 6.71v2.06c4.01-.91 7-4.49 7-8.77s-2.99-7.86-7-8.77z',
  mute: 'M16.5 12c0-1.77-1.02-3.29-2.5-4.03v2.21l2.45 2.45c.03-.2.05-.41.05-.63zm2.5 0c0 .94-.2 1.82-.54 2.64l1.51 1.51C20.63 14.91 21 13.5 21 12c0-4.28-2.99-7.86-7-8.77v2.06c2.89.86 5 3.54 5 6.71zM4.27 3 3 4.27 7.73 9H3v6h4l5 5v-6.73l4.25 4.25c-.67.52-1.42.93-2.25 1.18v2.06c1.38-.31 2.63-.95 3.69-1.81L19.73 21 21 19.73l-9-9L4.27 3zM12 4 9.91 6.09 12 8.18V4z',
  sun: 'M20 8.69V4h-4.69L12 .69 8.69 4H4v4.69L.69 12 4 15.31V20h4.69L12 23.31 15.31 20H20v-4.69L23.31 12 20 8.69zM12 18c-3.31 0-6-2.69-6-6s2.69-6 6-6 6 2.69 6 6-2.69 6-6 6zm0-10c-2.21 0-4 1.79-4 4s1.79 4 4 4 4-1.79 4-4-1.79-4-4-4z',
  back: 'M11 18V6l-8.5 6 8.5 6zm.5-6 8.5 6V6l-8.5 6z', fwd: 'm4 18 8.5-6L4 6v12zm9-12v12l8.5-6L13 6z'
};
var CSS = ':host{color-scheme:dark}*{box-sizing:border-box;-webkit-tap-highlight-color:transparent;user-select:none;-webkit-user-select:none}' +
'#r{position:absolute;inset:0;overflow:hidden;font:15px system-ui,Roboto,sans-serif;color:#fff;touch-action:pan-y;--pt:4px;--pb:2px;--pl:4px;--pr:4px;line-height:1.3;text-align:left}' +
'#r.full{touch-action:none;--pt:max(10px,env(safe-area-inset-top));--pb:max(10px,env(safe-area-inset-bottom));--pl:max(12px,env(safe-area-inset-left));--pr:max(12px,env(safe-area-inset-right))}' +
'button{appearance:none;border:0;outline:0;background:none;color:#fff;padding:0;margin:0;display:flex;align-items:center;justify-content:center;border-radius:8px;width:44px;height:44px;flex:none;font:inherit}' +
'button.dn{background:rgba(255,255,255,.14)}svg{fill:currentColor;width:24px;height:24px;pointer-events:none}' +
'#ui{position:absolute;inset:0;opacity:0;transition:opacity .2s}.show #ui{opacity:1}' +
'#sh{position:absolute;inset:0;background:linear-gradient(rgba(0,0,0,.45),rgba(0,0,0,.12) 34%,rgba(0,0,0,.12) 58%,rgba(0,0,0,.62))}' +
'#top{position:absolute;top:var(--pt);left:var(--pl);right:var(--pr);display:flex;align-items:center;gap:4px}' +
'#ti{flex:1;min-width:0;padding:0 6px;font-weight:600;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;text-shadow:0 1px 3px rgba(0,0,0,.5);visibility:hidden}.full #ti{visibility:visible}' +
'#play{position:absolute;left:50%;top:50%;width:76px;height:76px;margin:-38px 0 0 -38px;border-radius:10px}#play svg{width:56px;height:56px;filter:drop-shadow(0 2px 8px rgba(0,0,0,.5))}.full #play svg{width:64px;height:64px}' +
'#bot{position:absolute;left:var(--pl);right:var(--pr);bottom:var(--pb)}#row{display:flex;align-items:center;gap:2px;height:40px}.full #row{height:44px}' +
'#time{flex:1;font-size:13px;font-variant-numeric:tabular-nums;padding-left:8px;text-shadow:0 1px 3px rgba(0,0,0,.5);white-space:nowrap}#time b{font-weight:600}#dur{opacity:.7}' +
'#live{display:none;margin-left:8px;font-weight:700;font-size:11px;letter-spacing:.06em;padding:2px 6px;border-radius:4px;background:#ef4444}.islive #live{display:inline-block}.islive #dur{display:none}.islive #track{visibility:hidden}' +
'#track{position:relative;height:26px;margin:0 8px;display:flex;align-items:center;touch-action:none}.full #track{height:30px}' +
'#rail{position:relative;width:100%;height:3px;border-radius:2px;background:rgba(255,255,255,.28);transition:height .15s}.drag #rail{height:6px;border-radius:3px}' +
'#buf,#prog{position:absolute;left:0;top:0;bottom:0;width:0;border-radius:inherit}#buf{background:rgba(255,255,255,.4)}#prog{background:var(--ac)}' +
'#knob{position:absolute;top:50%;left:0;width:14px;height:14px;margin:-7px 0 0 -7px;border-radius:7px;background:var(--ac);transition:transform .15s}.drag #knob{transform:scale(1.3)}' +
'.fo{display:none}.full .fo{display:flex}.full .io{display:none}#mute{display:none}.muted #mute{display:flex}' +
'#bub{position:absolute;left:50%;top:22%;transform:translateX(-50%);padding:8px 14px;border-radius:10px;background:rgba(20,20,22,.78);font-weight:600;font-size:18px;font-variant-numeric:tabular-nums;text-align:center;opacity:0;transition:opacity .15s;pointer-events:none;white-space:nowrap}#bub.on{opacity:1}#bub small{display:block;font-size:13px;font-weight:500;opacity:.75}' +
'.lv{position:absolute;top:50%;transform:translateY(-50%);display:flex;flex-direction:column;align-items:center;gap:10px;padding:14px 10px;border-radius:10px;background:rgba(20,20,22,.72);opacity:0;transition:opacity .15s;pointer-events:none}.lv.on{opacity:1}' +
'.lv div{position:relative;width:6px;height:120px;border-radius:3px;background:rgba(255,255,255,.25);overflow:hidden}.lv i{position:absolute;left:0;right:0;bottom:0;background:var(--ac)}.lv span{font-weight:600;font-size:12px}#lv{right:calc(var(--pr) + 20px)}#lb{left:calc(var(--pl) + 20px)}' +
'.rip{position:absolute;top:0;bottom:0;width:38%;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:4px;font-weight:600;font-size:13px;opacity:0;transition:opacity .25s;pointer-events:none}.rip.on{opacity:1}.rip svg{width:30px;height:30px}' +
'#rl{left:0;background:radial-gradient(ellipse 100% 70% at 0% 50%,rgba(255,255,255,.2),rgba(255,255,255,.08) 70%,transparent 71%)}#rr{right:0;background:radial-gradient(ellipse 100% 70% at 100% 50%,rgba(255,255,255,.2),rgba(255,255,255,.08) 70%,transparent 71%)}' +
'#spin{position:absolute;left:50%;top:50%;width:52px;height:52px;margin:-26px 0 0 -26px;display:none;pointer-events:none;overflow:visible;fill:none;stroke:#fff;stroke-width:3.4;stroke-linecap:round;filter:drop-shadow(0 1px 6px rgba(0,0,0,.6))}#spin .a{fill:var(--ac);stroke:none}#spin .o{transform-origin:45px 54px;animation:o 1.1s linear infinite}#spin .m{transform-origin:45px 54px;animation:m 1.1s ease-in-out infinite alternate}' +
'@keyframes o{to{transform:rotate(360deg)}}@keyframes m{from{transform:scaleX(1)}to{transform:scaleX(-1)}}.wait #spin{display:block}.wait #play{visibility:hidden}' +
'#unlock{position:absolute;left:50%;bottom:calc(var(--pb) + 18px);transform:translateX(-50%);display:none;gap:8px;width:auto;padding:0 16px;background:rgba(20,20,22,.78);font-weight:600;font-size:14px}.hint #unlock{display:flex}.locked #ui{display:none}' +
'#menu{position:absolute;top:calc(var(--pt) + 46px);right:var(--pr);width:min(260px,82%);max-height:calc(100% - var(--pt) - 52px);overflow-y:auto;touch-action:pan-y;padding:4px 0;border-radius:10px;background:rgba(28,28,32,.96);opacity:0;visibility:hidden;transition:opacity .16s;pointer-events:none}#menu.on{opacity:1;visibility:visible;pointer-events:auto}' +
'.it{display:flex;align-items:center;gap:8px;padding:11px 14px;font-size:14.5px}.it.dn{background:rgba(255,255,255,.08)}.it .c{width:16px;text-align:center;color:var(--ac);font-weight:700}.it .l{flex:1}.it .v{opacity:.6;font-size:13.5px}.it.hd{font-weight:600;border-bottom:1px solid rgba(255,255,255,.08)}' +
'.pip #ui,.pip #menu,.pip .rip,.pip .lv,.pip #bub,.pip #unlock{display:none!important}';

function build() {
  host = D.createElement('div');
  css(host, { all: 'initial', margin: '0', padding: '0', border: '0', 'max-width': 'none', 'max-height': 'none', background: 'transparent', 'z-index': '2147483647', overflow: 'visible' });
  sh = mkShadow.call(host, { mode: 'closed' });
  var st = new CSSStyleSheet(); st.replaceSync(CSS); sh.adoptedStyleSheets = [st];
  var spin = D.createElementNS(SVG, 'svg'); spin.setAttribute('viewBox', '16 25 58 58'); spin.id = 'spin';
  [['M25.25,54a19.75,19.75 0 1,0 39.5,0a19.75,19.75 0 1,0 -39.5,0', ''], ['M37.5,54a7.5,20 0 1,0 15,0a7.5,20 0 1,0 -15,0', 'm'], ['M26,54H64', ''], ['M66,47L78,54L66,61Z', 'a o']].forEach(function (x) {
    var p = D.createElementNS(SVG, 'path'); p.setAttribute('d', x[0]); if (x[1]) p.setAttribute('class', x[1]); spin.appendChild(p);
  });
  function id(e, i) { e.id = i; ui[i] = e; return e; }
  function lv(i, ic) { return id(h('div', 'lv', [icon(ic), h('div', '', [h('i')]), h('span')]), i); }
  var un = btn('unlock', 'Unlock', I.lock); un.appendChild(D.createTextNode('Tap to unlock'));
  id(h('div', '', [
    id(h('div', '', [
      id(h('div'), 'sh'),
      id(h('div', '', [btn('close', 'Close full screen', I.close, 'fo'), id(h('div'), 'ti'), id(btn('mute', 'Sound on', I.mute), 'mute'), id(btn('pip', 'Picture in picture', I.pip), 'pip'), btn('more', 'More', I.more)]), 'top'),
      id(btn('play', 'Play', I.play), 'play'),
      id(h('div', '', [
        id(h('div', '', [id(h('div', '', [id(h('b'), 'cur'), id(h('span'), 'dur'), id(h('span', '', ['LIVE']), 'live')]), 'time'),
          btn('lock', 'Lock', I.lock, 'fo'), id(btn('fit', 'Fill screen', I.fit, 'fo'), 'fit'), id(btn('full', 'Full screen', I.full), 'full')]), 'row'),
        id(h('div', '', [id(h('div', '', [id(h('div'), 'buf'), id(h('div'), 'prog')]), 'rail'), id(h('div'), 'knob')], { 'data-k': 'track' }), 'track')]), 'bot')]), 'ui'),
    spin, id(h('div', 'rip', [icon(I.back), h('span')]), 'rl'), id(h('div', 'rip', [icon(I.fwd), h('span')]), 'rr'),
    id(h('div'), 'bub'), lv('lv', I.vol), lv('lb', I.sun), id(un, 'unlock'), id(h('div', '', [], { 'data-k': 'menu' }), 'menu')]), 'r');
  ui.r.style.setProperty('--ac', cfg.accent);
  sh.appendChild(ui.r);
}
function cl(c, y) { ui.r.classList.toggle(c, !!y); }
function has(c) { return ui.r.classList.contains(c); }

// ---------------------------------------------------------------- which video
var live = new Set(), roots = new WeakSet();
var media = ['play', 'playing', 'loadedmetadata', 'volumechange', 'emptied', 'pause', 'waiting', 'canplay', 'seeked', 'timeupdate', 'progress', 'durationchange', 'ended', 'error', 'resize'];
function watch(root) {
  if (roots.has(root)) return; roots.add(root);
  media.forEach(function (ev) { on(root, ev, mediaEvent, true); });
}
function mediaEvent(e) {
  var v = e.target;
  if (!v || v.tagName !== 'VIDEO') return;
  live.add(v);
  if (v === V) own(e.type);
  else if (e.type === 'play' || e.type === 'playing' || e.type === 'loadedmetadata' || e.type === 'volumechange') { look(); later(look, 400); }
}
function big(v) { var r = v.getBoundingClientRect(); return r.width >= 200 && r.height >= 110 ? r : null; }
function usable(v, forced) {
  if (!v.isConnected || v.__no || !(v.currentSrc || v.src || v.querySelector('source')) || (v.srcObject && W.MediaStream && v.srcObject instanceof MediaStream)) return false;
  if (forced) return true;
  if (!cfg.inline) return false;
  var r = big(v); if (!r) return false;
  if (v.readyState < 1 && v.networkState === 3) return false;
  if (cfg.yt && !/^\/(watch|embed|live)/.test(location.pathname)) return false;
  if (v.closest('a[href]')) return false; // a preview that leads to its page
  if (v.muted && v.loop) return false; // moving pictures
  if (v.muted && isFinite(v.duration) && v.duration < 8) return false;
  if (v.loop && r.height > innerHeight * 0.75 && r.height > r.width) return false; // swipe feeds have their own gestures
  if (v.muted && !v.paused && !v.controls) { var n = 0; live.forEach(function (x) { if (x.isConnected && big(x)) n++; }); if (n > 1) return false; } // feeds that play by themselves
  return true;
}
function shown(r) { return r.bottom > 0 && r.top < innerHeight && r.right > 0 && r.left < innerWidth; }
function find() {
  var best = null, score = -1;
  live.forEach(function (v) {
    if (!v.isConnected) { live.delete(v); return; }
    if (!usable(v)) return;
    var r = v.getBoundingClientRect(), s = r.width * r.height + (shown(r) ? 1e7 : 0) + (!v.paused ? 1e8 : 0) + (v === V ? 5e6 : 0);
    if (s > score) { score = s; best = v; }
  });
  return best;
}
var looking = false;
function look() {
  if (looking || !cfg.player || full || filled) return;
  looking = true;
  raf(function () { looking = false; if (full || filled) return; var v = find(); if (v !== V) { if (V) release(); if (v) adopt(v); } });
  later(function () { looking = false; }, 1000);
}
function scan() { if (D.querySelectorAll) [].forEach.call(D.querySelectorAll('video'), function (v) { live.add(v); }); look(); }

// ---------------------------------------------------------------- taking over a video, and giving it back
var hid = [], attrs = null, tick = 0;
var ADS = '.ad-showing,.ad-interrupting,.vjs-ad-playing,.vjs-ad-loading,.jw-flag-ads,.plyr--ad,.fp-ad,.ads-playing';
function adopt(v) {
  if (!host) build();
  V = v; live.add(v);
  attrs = { controls: v.hasAttribute('controls') };
  v.removeAttribute('controls'); hideEngine(v);
  ctl = new MutationObserver(function () { if (V && V.hasAttribute('controls') && !handsOff) { attrs.controls = true; V.removeAttribute('controls'); } });
  ctl.observe(v, { attributes: true, attributeFilter: ['controls'] });
  box = boxOf(v);
  ui.r.className = '';
  if (!host.isConnected) D.documentElement.appendChild(host);
  place(); if (!full && !parked()) hideSite(); top(); cover();
  if (!tick) tick = every(beat, 400);
  paint(); icons(); show(); if (!v.paused) arm();
}
var ctl = null, handsOff = false, bare = null;
/** A full-screen <video> gets the engine's own controls even without the attribute: hidden while ours are up. */
function hideEngine(v) {
  try {
    if (!bare) { bare = new CSSStyleSheet(); bare.replaceSync('video[data-ferrow-player]::-webkit-media-controls{display:none!important}'); }
    var root = v.getRootNode(); if (root.adoptedStyleSheets.indexOf(bare) < 0) root.adoptedStyleSheets = [].concat([].slice.call(root.adoptedStyleSheets), bare);
    v.setAttribute('data-ferrow-player', '');
  } catch (e) {}
}
function release() {
  var v = V; if (!v) return;
  if (full || filled) { if (D.fullscreenElement) exitFull.call(D); else if (filled && W.parent !== W) W.parent.postMessage({ ferrow: T, k: 'exit' }, '*'); unfill(); inside = null; full = false; }
  menuOff(); clearInterval(tick); tick = 0; stopT(waitT);
  if (ctl) { ctl.disconnect(); ctl = null; }
  unhide(); setFill(false, true);
  if (attrs && attrs.controls) v.setAttribute('controls', '');
  v.removeAttribute('data-ferrow-player');
  V = null; box = null; handsOff = false; locked = false;
  if (host) host.remove();
}
/** The part of the video that its box shows. */
function seen() {
  var r = V.getBoundingClientRect(); if (!box || box === V) return r;
  var b = box.getBoundingClientRect(), l = Math.max(r.left, b.left), t = Math.max(r.top, b.top), w = Math.min(r.right, b.right) - l, h2 = Math.min(r.bottom, b.bottom) - t;
  return w > 150 && h2 > 90 ? { left: l, top: t, right: l + w, bottom: t + h2, width: w, height: h2 } : r;
}
/** The site keeps the video outside its player until it starts (YouTube's desktop page): its own start picture and button stay. */
function parked() {
  if (!V || !box || box === V) return false;
  var r = V.getBoundingClientRect(), b = box.getBoundingClientRect();
  return b.width > 150 && b.height > 90 && (r.bottom <= b.top + 2 || r.top >= b.bottom - 2 || r.right <= b.left + 2 || r.left >= b.right - 2);
}
/** Parent element, also out of a shadow root. */
function up(n) { return n.parentElement || (n.getRootNode && n.getRootNode().host) || null; }
function boxOf(v) {
  var p = v, r = v.getBoundingClientRect();
  for (;;) {
    var q = up(p); if (!q || q === D.body || q === D.documentElement) break;
    var b = q.getBoundingClientRect();
    while (b.height < 2 && b.width && up(q) && up(q) !== D.body && up(q) !== D.documentElement) { q = up(q); b = q.getBoundingClientRect(); } // a wrapper without a height of its own (YouTube's desktop page)
    var tall = b.height >= r.height * 0.7 && b.height <= r.height + 90, wide = Math.abs(b.width - r.width) <= 12 || (b.width >= r.width * 0.7 && b.width < r.width) || (/player|video/i.test(q.id + ' ' + q.className) && b.width <= innerWidth + 2);
    if (!tall || !wide || q.querySelectorAll('video').length > 1) break;
    p = q;
  }
  return p;
}
/** The site's own buttons over the picture would show through ours. */
function hideSite() {
  if (!V || !box) return;
  var r = seen(), n, p, i;
  for (n = V; n && n !== box; n = p) {
    p = up(n); if (!p) break;
    if (n.parentNode) [].forEach.call(n.parentNode.children, function (c) { if (c !== n) hideOne(c, r); });
    if (p.shadowRoot && n.parentNode === p) stripShadow(p.shadowRoot, r);
  }
  if (box.shadowRoot) stripShadow(box.shadowRoot, r);
  // Players that draw their buttons next to the video's own box.
  for (i = 0; i < 9; i++) {
    var x = r.left + r.width * [0.08, 0.5, 0.92][i % 3], y = r.top + r.height * [0.1, 0.5, 0.9][Math.floor(i / 3)];
    if (x < 0 || y < 0 || x >= innerWidth || y >= innerHeight) continue;
    var l = D.elementsFromPoint(x, y);
    for (var j = 0; j < l.length; j++) {
      var e = l[j];
      if (e === V || e.contains(V) || box.contains(e) || e.contains(box)) break;
      if (e === host || e.__frw) continue;
      for (var t = e; (p = up(t)) && !p.contains(V) && !p.contains(box) && within(p, r); t = p);
      if (within(t, r)) hideOne(t, r);
    }
  }
}
function within(e, r) { var b = e.getBoundingClientRect(); return b.left >= r.left - 4 && b.right <= r.right + 4 && b.top >= r.top - 4 && b.bottom <= r.bottom + 24; }
/** A player element that keeps its buttons in a shadow root around a slotted <video>. */
function stripShadow(root, r) {
  [].forEach.call(root.children, function (c) {
    if (c.tagName === 'SLOT') return;
    var s = c.querySelector('slot:not([name]),slot[name=media],slot[name=video]');
    if (s) stripShadow(c, r); else hideOne(c, r);
  });
}
/** The site's preview picture stays until the video was started; only what lies on it goes. */
function still(c, r) {
  if (!V.paused || V.currentTime > 0 || V.poster) return false;
  function big(e) { var b = e.getBoundingClientRect(); return b.width >= r.width * 0.8 && b.height >= r.height * 0.8; }
  if (!big(c)) return false;
  if (c.tagName === 'IMG' || /url\(/.test(getComputedStyle(c).backgroundImage)) return true;
  return [].some.call(c.querySelectorAll('img'), big);
}
function hideOne(c, r) {
  if (c === host || c === V || (c.__frw && c.style && c.style.opacity === '0') || c.tagName === 'SCRIPT' || c.tagName === 'STYLE' || c.tagName === 'VIDEO' || !c.style || c.contains(V)) return;
  if (/caption|subtitle|text-?track|\bcue/i.test((typeof c.className === 'string' ? c.className + ' ' : '') + c.id)) return;
  var b = c.getBoundingClientRect(); if (!b.width || !b.height) { if (c.children.length < 30) [].forEach.call(c.children, function (k) { hideOne(k, r); }); return; } // a wrapper without a size of its own
  if (b.top + b.height / 2 > r.bottom || b.bottom - b.height / 2 < r.top) return; // under the picture, not on it
  if (still(c, r)) { [].forEach.call(c.children, function (k) { if (!/^(IMG|PICTURE|SOURCE)$/.test(k.tagName)) hideOne(k, r); }); return; }
  if (!c.__frw) { c.__frw = 1; hid.push([c, c.style.getPropertyValue('opacity'), c.style.getPropertyPriority('opacity')]); } // else the site drew it again
  c.style.setProperty('opacity', '0', 'important');
}
function unhide() { hid.forEach(function (x) { x[0].__frw = 0; if (x[1]) x[0].style.setProperty('opacity', x[1], x[2]); else x[0].style.removeProperty('opacity'); }); hid = []; }
function beat() {
  if (!V) return;
  if (!V.isConnected) { release(); look(); return; }
  if (!host.isConnected) { (inside && inside.isConnected ? inside : D.documentElement).appendChild(host); top(); }
  var ads = cfg.ads !== false && !full && box && ((box.matches && box.matches(ADS)) || box.querySelector(ADS) || (box.closest && box.closest(ADS)));
  if (!!ads !== handsOff) { handsOff = !!ads; if (handsOff) { unhide(); V.removeAttribute('data-ferrow-player'); if (attrs.controls) V.setAttribute('controls', ''); } else { V.removeAttribute('controls'); hideEngine(V); } }
  if (!full && !filled) { if (!usable(V)) { release(); look(); return; } box = boxOf(V); /* pages build and resize their player later */ place(); if (!handsOff && !parked()) hideSite(); cover(); }
}
var fixed = false;
function place() {
  if (!V || !host) return;
  if (full || filled) { css(host, { position: 'fixed', inset: '0', width: '100%', height: '100%', display: 'block', 'touch-action': 'none' }); host.style.removeProperty('clip-path'); return; }
  var r = seen(); fixed = false;
  for (var p = V; p && p.nodeType === 1; p = p.parentElement || (p.getRootNode && p.getRootNode().host)) { var c = getComputedStyle(p).position; if (c === 'fixed' || c === 'sticky') { fixed = true; break; } }
  var x = fixed ? 0 : W.scrollX, y = fixed ? 0 : W.scrollY;
  css(host, { position: fixed ? 'fixed' : 'absolute', left: r.left + x + 'px', top: r.top + y + 'px', right: 'auto', bottom: 'auto', width: r.width + 'px', height: r.height + 'px', display: handsOff || parked() ? 'none' : 'block', 'touch-action': 'pan-y' });
}
/** Above everything, also above a full-screen element: the browser's top layer. */
var layer = typeof HTMLElement !== 'undefined' && HTMLElement.prototype.showPopover;
function top() {
  if (!layer || !host) return;
  try { if (host.getAttribute('popover') !== 'manual') host.setAttribute('popover', 'manual'); if (host.matches(':popover-open')) host.hidePopover(); layer.call(host); } catch (e) {}
}
/** A header, dialog or cookie bar over the video stays usable: our controls are cut away there. */
function cover() {
  if (!V || full || filled || handsOff) return;
  var r = seen(), N = 9, x = r.left + r.width / 2, hit = [], any = false;
  for (var i = 0; i < N; i++) {
    var y = r.top + r.height * (i + 0.5) / N, c = false;
    if (y > 0 && y < innerHeight && x > 0 && x < innerWidth) {
      any = true;
      var l = D.elementsFromPoint(x, y);
      for (var j = 0; j < l.length; j++) {
        var e = l[j];
        if (e === host) continue;
        if (e === V || (box && box.contains(e)) || e.contains(V) || e.__frw) break;
        if (e.shadowRoot && V.getRootNode() !== D) break;
        if (seeThrough(e) || +getComputedStyle(e).opacity < 0.05) continue;
        c = true; break;
      }
    }
    hit.push(c);
  }
  if (!any) return;
  var a = 0, b = 0;
  while (a < N && hit[a]) a++;
  while (b < N && hit[N - 1 - b]) b++;
  var all = a === N;
  host.style.setProperty('visibility', all ? 'hidden' : 'visible', 'important');
  ui.top.style.marginTop = !all && a ? Math.round(a / N * r.height) + 'px' : ''; // the buttons stay reachable under a sticky header
  if (!all && (a || b)) css(host, { 'clip-path': 'inset(' + a / N * 100 + '% 0 ' + b / N * 100 + '% 0)' }); else host.style.removeProperty('clip-path');
}
var moveT = 0;
function moved() { if (!V || full || filled) return; if (!fixed) place(); stopT(moveT); moveT = later(function () { place(); cover(); }, 120); }

// ---------------------------------------------------------------- full screen: the same element, no second load
// The document goes full screen and the video fills it in the top layer: everything outside a full-screen element is
// inert in Chromium, so controls over a full-screen <video> itself would never get a tap.
function goFull() {
  if (!V || full || filled) return;
  B.full(T, V.videoWidth || 0, V.videoHeight || 0);
  fillWith(V); enter();
  if (!D.fullscreenEnabled) { viaParent(); return; }
  ask(D.documentElement, viaParent, 0);
}
/** The browser process may count the tap a moment after the page: a refusal is not final while the tap still counts. */
function ask(el, no, n) {
  var p = reqFull.call(el);
  if (p && p.catch) p.catch(function () {
    if (n < 3 && navigator.userActivation && navigator.userActivation.isActive) later(function () { if (!D.fullscreenElement && (filled || el !== D.documentElement)) ask(el, no, n + 1); }, 60 + n * 90);
    else no();
  });
}
/** This frame may not go full screen: the frame around it does. */
function viaParent() { if (W.parent !== W) W.parent.postMessage({ ferrow: T, k: 'full' }, '*'); else { unfill(); left(); } }
function fillWith(e) {
  filled = { el: e, style: e.getAttribute('style'), pop: e.getAttribute('popover'), x: W.scrollX, y: W.scrollY };
  css(e, { position: 'fixed', inset: '0', width: '100vw', height: '100vh', 'max-width': 'none', 'max-height': 'none', margin: '0', padding: '0', border: '0', 'border-radius': '0', 'clip-path': 'none', transform: 'none', background: '#000', display: 'block', 'z-index': '2147483646' });
  if (e.tagName === 'VIDEO') css(e, { 'object-fit': 'contain' });
  if (layer) try { e.setAttribute('popover', 'manual'); layer.call(e); } catch (x) {}
}
function unfill() {
  var f = filled; if (!f) return; filled = null;
  try { if (layer && f.el.matches(':popover-open')) f.el.hidePopover(); } catch (x) {}
  if (f.pop == null) f.el.removeAttribute('popover'); else f.el.setAttribute('popover', f.pop);
  if (f.style == null) f.el.removeAttribute('style'); else f.el.setAttribute('style', f.style);
  backTo = [f.x, f.y]; W.scrollTo(f.x, f.y);
}
var backTo = null; // where the page was scrolled to before full screen
function leaveFull() {
  if (D.fullscreenElement) { exitFull.call(D); return; }
  if (filled && W.parent === W) { unfill(); left(); }
  if (filled) { W.parent.postMessage({ ferrow: T, k: 'exit' }, '*'); unfill(); left(); }
}
function enter() {
  full = true; unhide(); hideEngine(V); cl('full', 1); place(); top();
  ui.full.firstChild.p.setAttribute('d', I.unfull); ui.full.setAttribute('aria-label', 'Close full screen');
  host.style.setProperty('visibility', 'visible', 'important');
  ui.ti.textContent = D.title || cfg.title || '';
  if (W.parent !== W && !D.fullscreenEnabled) { ui.r.style.setProperty('--pl', '44px'); ui.r.style.setProperty('--pr', '24px'); } // a frame is not told about the camera cut-out
  tiny(); show(); if (V.videoWidth) B.size(T, V.videoWidth, V.videoHeight);
}
function left() {
  full = false; locked = false; menuOff(); setFill(false, true);
  if (!host) return;
  if (inside) { inside = null; D.documentElement.appendChild(host); }
  ui.r.style.removeProperty('--pl'); ui.r.style.removeProperty('--pr');
  cl('full', 0); cl('pip', 0); cl('locked', 0); cl('hint', 0);
  ui.full.firstChild.p.setAttribute('d', I.full); ui.full.setAttribute('aria-label', 'Full screen');
  if (!V) return;
  if (!usable(V)) { release(); look(); return; }
  box = boxOf(V); hideSite(); place(); top(); show();
  // The page is laid out again for the turned screen: keep the video in view.
  var v = V; later(function () { if (backTo && !full) W.scrollTo(backTo[0], backTo[1]); backTo = null; if (v === V && !full && !shown(v.getBoundingClientRect())) v.scrollIntoView({ block: 'center' }); moved(); }, 450);
}
function fullChange() {
  var f = D.fullscreenElement;
  if (f) {
    if (filled) { tiny(); top(); return; } // ours
    if (f.tagName === 'IFRAME' || !cfg.player) return;
    // The site's own full-screen button: the same controls, inside the element it chose.
    var v = f.tagName === 'VIDEO' ? f : null, a = -1;
    if (!v) { [].forEach.call(f.querySelectorAll('video'), function (x) { var r = x.getBoundingClientRect(), s = r.width * r.height; if (s > a) { a = s; v = x; } }); if (!v && V && f.contains(V.getRootNode().host || V)) v = V; }
    if (!v || f === v || !usable(v, true)) return;
    if (v !== V) { if (V) release(); adopt(v); }
    inside = f; f.appendChild(host); enter();
  } else {
    if (filled && filled.el.tagName === 'IFRAME') { tell(filled.el, 'gone'); unfill(); }
    [].forEach.call(D.querySelectorAll('iframe'), function (i) { if (i.__frwFull) { i.__frwFull = 0; tell(i, 'gone'); } });
    if (full) { unfill(); left(); }
  }
}
/** A page that sends the bare <video> to full screen gets Ferrow's full screen; everything else is passed on. */
function wrapFull(proto, name) {
  var f = proto[name]; if (typeof f !== 'function') return;
  try {
    proto[name] = new Proxy(f, { apply: function (fn, self, a) {
      if (cfg.player && self && self.tagName === 'VIDEO' && !full && !filled && usable(self, true)) { if (self !== V) { if (V) release(); adopt(self); } goFull(); return Promise.resolve(); }
      return Reflect.apply(fn, self, a);
    } });
  } catch (e) {}
}
if (cfg.player) {
  wrapFull(Element.prototype, 'requestFullscreen'); wrapFull(Element.prototype, 'webkitRequestFullscreen'); wrapFull(Element.prototype, 'webkitRequestFullScreen');
  wrapFull(HTMLVideoElement.prototype, 'webkitEnterFullscreen'); wrapFull(HTMLVideoElement.prototype, 'webkitEnterFullScreen');
}
function tell(i, k) { try { i.contentWindow.postMessage({ ferrow: T, k: k }, '*'); } catch (e) {} }
on(W, 'message', function (e) {
  var d = e.data; if (!d || typeof d !== 'object' || d.ferrow !== T) return;
  e.stopImmediatePropagation();
  if (d.k === 'gone') { if (filled) { var fr = filled.el; if (fr.tagName === 'IFRAME') tell(fr, 'gone'); unfill(); if (full) left(); } return; }
  var fr2 = [].filter.call(D.querySelectorAll('iframe'), function (i) { return i.contentWindow === e.source; })[0];
  if (!fr2) return;
  if (d.k === 'full') {
    fr2.__frwFull = 1;
    if (D.fullscreenEnabled) ask(fr2, function () { tell(fr2, 'gone'); }, 0);
    else if (W.parent !== W) { fillWith(fr2); W.parent.postMessage({ ferrow: T, k: 'full' }, '*'); }
  } else if (d.k === 'exit') {
    fr2.__frwFull = 0;
    if (D.fullscreenElement) exitFull.call(D); else if (filled) { unfill(); W.parent.postMessage({ ferrow: T, k: 'exit' }, '*'); }
  }
}, true);
function tiny() { if (host) cl('pip', full && Math.min(innerWidth, innerHeight) < 230); }

// ---------------------------------------------------------------- state of the video
var hideT = 0, waitT = 0, dragging = false, seeking = false, locked = false, menuKind = '';
function fmt(s) { if (!isFinite(s) || s < 0) s = 0; s = Math.floor(s); var a = Math.floor(s / 3600), m = Math.floor(s % 3600 / 60), x = s % 60; return (a ? a + ':' + (m < 10 ? '0' : '') : '') + m + ':' + (x < 10 ? '0' : '') + x; }
function range() { if (isFinite(V.duration)) return [0, V.duration]; var s = V.seekable; return s.length ? [s.start(0), s.end(s.length - 1)] : [0, 0]; }
function clampT(t) { var r = range(); return r[1] > r[0] ? Math.max(r[0], Math.min(r[1] - 0.25, t)) : Math.max(0, t); }
function paint(at) {
  var r = range(), len = r[1] - r[0], t = at == null ? V.currentTime : at, p = len > 0 ? Math.max(0, Math.min(100, (t - r[0]) / len * 100)) : 0, b = V.buffered, e = 0;
  cl('islive', V.duration === Infinity);
  ui.prog.style.width = p + '%'; ui.knob.style.left = p + '%'; ui.cur.textContent = fmt(t - r[0]); ui.dur.textContent = ' / ' + fmt(len);
  for (var i = 0; i < b.length; i++) if (b.start(i) <= V.currentTime + 1) e = Math.max(e, b.end(i));
  ui.buf.style.width = (len > 0 ? Math.min(100, (e - r[0]) / len * 100) : 0) + '%';
}
function icons() { ui.play.firstChild.p.setAttribute('d', V.paused ? I.play : I.pause); ui.play.setAttribute('aria-label', V.paused ? 'Play' : 'Pause'); cl('muted', V.muted); }
function own(ev) {
  if (ev === 'timeupdate' || ev === 'progress' || ev === 'durationchange') { if (ev === 'timeupdate' && has('wait') && !V.seeking) cl('wait', 0); if (!dragging && !seeking && has('show')) paint(); return; }
  if (ev === 'play') { icons(); arm(); }
  else if (ev === 'pause') { icons(); show(); }
  else if (ev === 'waiting') { stopT(waitT); waitT = later(function () { if (V && !V.paused && V.readyState < 3) cl('wait', 1); }, 350); }
  else if (ev === 'playing' || ev === 'canplay' || ev === 'seeked') { stopT(waitT); cl('wait', 0); if (ev === 'seeked' && !dragging && !seeking) paint(); }
  else if (ev === 'volumechange') icons();
  else if (ev === 'ended') show();
  else if (ev === 'loadedmetadata' || ev === 'resize') { paint(); if (full && V.videoWidth) B.size(T, V.videoWidth, V.videoHeight); }
  else if (ev === 'error' && !full) { var v = V; later(function () { if (v === V && v.error) release(); }, 300); } // the site shows its own message
}
function visible() { return has('show'); }
function show() { if (locked) return; cl('show', 1); if (V) paint(); arm(); }
function hide() { if (menuKind || dragging || !V || V.paused) return; cl('show', 0); }
function arm() { stopT(hideT); hideT = later(hide, 3000); }
function seekTo(t) { V.currentTime = clampT(t); paint(); }
function play() {
  var v = V, p = v.play();
  if (p && p.catch) p.catch(function (e) {
    if (!e || e.name === 'NotAllowedError' || e.name === 'AbortError' || v !== V || v.readyState > 0) { show(); return; }
    v.__no = 1; release(); // it needs the site's own start button
  });
}
function toggle() { if (V.paused) play(); else V.pause(); }
var bubT = 0;
function bubble(a, b, keep) { ui.bub.textContent = a; if (b) ui.bub.appendChild(h('small', '', [b])); ui.bub.classList.add('on'); stopT(bubT); if (!keep) bubT = later(bubOff, 900); }
function bubOff() { stopT(bubT); bubT = later(function () { ui.bub.classList.remove('on'); }, 300); }
var fillOn = false;
function setFill(y, quiet) {
  if (V && (y || fillOn)) { if (y) css(V, { 'object-fit': 'cover' }); else V.style.removeProperty('object-fit'); }
  fillOn = y; if (!host) return;
  ui.fit.firstChild.p.setAttribute('d', y ? I.fill : I.fit); ui.fit.setAttribute('aria-label', y ? 'Fit to screen' : 'Fill screen');
  if (!quiet) bubble(y ? 'Fill screen' : 'Fit to screen');
}
var hintT = 0;
function hint() { cl('hint', 1); stopT(hintT); hintT = later(function () { cl('hint', 0); }, 2500); }
function setLock(y) { locked = y; menuOff(); cl('locked', y); if (y) { cl('show', 0); hint(); bubble('Screen locked'); } else { cl('hint', 0); show(); } }
function level(e, f) { e.classList.add('on'); e.querySelector('i').style.height = Math.round(f * 100) + '%'; e.lastChild.textContent = Math.round(f * 100); }
function levelOff() { later(function () { ui.lv.classList.remove('on'); ui.lb.classList.remove('on'); }, 500); }

function act(k) {
  if (!V) return;
  switch (k) {
    case 'play': toggle(); arm(); break;
    case 'close': leaveFull(); break;
    case 'full': full ? leaveFull() : withTap(goFull); break;
    case 'fit': setFill(!fillOn); arm(); break;
    case 'lock': setLock(true); break;
    case 'unlock': setLock(false); break;
    case 'mute': V.muted = false; if (!V.volume) V.volume = 1; icons(); arm(); break;
    case 'more': menuKind ? menuOff() : menu('main'); break;
    case 'pip': menuOff(); if (V.paused) play(); if (full) { B.pip(T, V.videoWidth || 16, V.videoHeight || 9); B.pipNow(T); } else withTap(function () { B.pip(T, V.videoWidth || 16, V.videoHeight || 9); goFull(); }); break;
  }
}

/**
 * Full screen is asked for in the click of a tap, a few milliseconds after pointerup: asked any earlier, the browser
 * process often has not counted the tap yet and refuses, or never answers.
 */
var due = null, dueT = 0;
function withTap(f) { due = f; stopT(dueT); dueT = later(tapDone, 350); }
function tapDone() { var f = due; due = null; stopT(dueT); if (f && V) f(); }

// ---------------------------------------------------------------- touch
// Tap = controls; double tap left/right = 10 s back/forward, centre = play/pause; sideways = seek. Full screen also:
// up/down on the right = volume, on the left = brightness, pinch = fill. Inline, up/down scrolls the page.
var pts = {}, g = null, lastTap = 0, lastX = 0, tapT = 0, streak = { side: 0, n: 0, until: 0 }, EDGE = 28;
function rect() { return host.getBoundingClientRect(); }
function key(e) { var t = sh.elementFromPoint(e.clientX, e.clientY); return t && t.closest ? t.closest('[data-k],.it') : null; }
function live2(k) { return k && (visible() || k.dataset.k === 'unlock' || k.classList.contains('it') || k.dataset.k === 'menu') ? k : null; }
function route(e) {
  if (!V) return;
  var R = rect(), x = e.clientX - R.left, y = e.clientY - R.top, w = R.width, hh = R.height;
  if (e.type === 'pointerdown') {
    B.tap(T, 2, '');
    pts[e.pointerId] = { x: x, y: y };
    var ids = Object.keys(pts);
    if (ids.length === 2) { if (g && g.k) g.k.classList.remove('dn'); var a = pts[ids[0]], b = pts[ids[1]]; g = { m: 'pinch', d0: Math.hypot(a.x - b.x, a.y - b.y) }; return; }
    if (ids.length > 2) return;
    var k = live2(key(e));
    if (menuKind && !(k && (k.classList.contains('it') || k.dataset.k === 'menu' || k.dataset.k === 'more'))) { menuOff(); g = { m: 'none' }; return; }
    g = { m: '', x0: x, y0: y, k: k, edge: full && (x < EDGE || x > w - EDGE || y < EDGE || y > hh - EDGE) };
    if (k && k.dataset.k === 'track') { g.m = 'track'; dragging = true; cl('drag', 1); stopT(hideT); scrub(e.clientX); }
    else if (k && k.dataset.k !== 'menu') k.classList.add('dn');
    return;
  }
  if (!pts[e.pointerId]) return;
  if (e.type === 'pointermove') {
    pts[e.pointerId] = { x: x, y: y };
    if (!g) return;
    if (g.m === 'track') { scrub(e.clientX); return; }
    if (g.m === 'pinch') {
      var ii = Object.keys(pts); if (locked || !full || ii.length < 2) return;
      var p = pts[ii[0]], q = pts[ii[1]], d = Math.hypot(p.x - q.x, p.y - q.y);
      if (d - g.d0 > 50 && !fillOn) { setFill(true); g.d0 = d; } else if (g.d0 - d > 50 && fillOn) { setFill(false); g.d0 = d; }
      return;
    }
    if (locked || g.edge || menuKind || g.m === 'none') { if (Math.abs(x - g.x0) > 14 || Math.abs(y - g.y0) > 14) { if (g.k) g.k.classList.remove('dn'); g.far = true; } return; }
    var dx = x - g.x0, dy = y - g.y0;
    if (!g.m) {
      if (Math.abs(dx) < 16 && Math.abs(dy) < 16) return;
      if (g.k) { g.k.classList.remove('dn'); g.k = null; }
      stopT(tapT); lastTap = 0;
      if (Math.abs(dx) > Math.abs(dy)) { var r = range(); if (!(r[1] > r[0])) { g.m = 'none'; return; } g.m = 'seek'; g.t0 = V.currentTime; g.x0 = x; dx = 0; seeking = true; }
      else if (!full) { g.m = 'none'; return; }
      else { g.m = g.x0 > w / 2 ? 'vol' : 'bri'; g.y0 = y; dy = 0; g.l0 = g.m === 'vol' ? B.volume(T) : B.brightness(T); }
    }
    if (g.m === 'seek') {
      var r2 = range(), span = Math.min(r2[1] - r2[0], 180); g.t = clampT(g.t0 + dx / w * span); var df = g.t - g.t0;
      paint(g.t); bubble(fmt(g.t - r2[0]) + ' / ' + fmt(r2[1] - r2[0]), (df < 0 ? '−' : '+') + fmt(Math.abs(df)), true);
    } else if (g.m === 'vol' || g.m === 'bri') {
      var lv = Math.max(0, Math.min(1, g.l0 - dy / (hh * 0.6)));
      if (g.m === 'vol') { if (V.muted) V.muted = false; lv = B.setVolume(T, lv); level(ui.lv, lv); } else { B.setBrightness(T, lv); level(ui.lb, lv); }
    }
    return;
  }
  // pointerup, pointercancel
  delete pts[e.pointerId];
  if (Object.keys(pts).length) return;
  var s = g, gone = e.type === 'pointercancel'; g = null; if (!s) return;
  if (s.k) s.k.classList.remove('dn');
  if (s.m === 'track') { dragging = false; cl('drag', 0); bubOff(); if (gone) paint(); else seekTo(at(e.clientX)); arm(); return; }
  if (s.m === 'seek') { seeking = false; if (!gone && s.t != null) seekTo(s.t); bubOff(); arm(); return; }
  if (s.m === 'vol' || s.m === 'bri') { levelOff(); return; }
  if (s.m || gone || s.far) return;
  if (s.k) { if (s.k.classList.contains('it')) { if (s.k.go) s.k.go(); } else if (s.k.dataset.k !== 'menu') act(s.k.dataset.k); return; }
  if (locked) { hint(); return; }
  tap(x, w);
}
function at(cx) { var r = range(), b = ui.rail.getBoundingClientRect(); return r[0] + Math.max(0, Math.min(1, (cx - b.left) / b.width)) * (r[1] - r[0]); }
function scrub(cx) { var t = at(cx); paint(t); bubble(fmt(t - range()[0]), '', true); }
function tap(x, w) {
  var now = Date.now(), side = x < w * 0.38 ? -1 : x > w * 0.62 ? 1 : 0;
  if (side && streak.side === side && now < streak.until) { skip(side); return; }
  if (now - lastTap < 280 && Math.abs(x - lastX) < 90) { stopT(tapT); lastTap = 0; if (side) { streak = { side: side, n: 0, until: 0 }; skip(side); } else { toggle(); show(); } return; }
  if (V.paused && !V.played.length) { play(); return; } // not started yet: a tap anywhere starts it
  lastTap = now; lastX = x;
  if (!visible()) { show(); return; } // at once; only hiding waits for a second tap
  tapT = later(function () { if (V && !V.paused) { stopT(hideT); cl('show', 0); } }, 280);
}
function skip(side) {
  streak.n++; streak.until = Date.now() + 650; seekTo(V.currentTime + side * 10);
  var e = side < 0 ? ui.rl : ui.rr; e.lastChild.textContent = streak.n * 10 + ' seconds'; e.classList.add('on'); stopT(e.t); e.t = later(function () { e.classList.remove('on'); streak.n = 0; }, 650);
}

// ---------------------------------------------------------------- qualities, sound, subtitles: whatever the site's player offers
var hlsSeen = [];
if (cfg.player) try {
  // hls.js sets this field in its constructor; that is the only way to reach a player kept in a closure.
  Object.defineProperty(Object.prototype, 'levelController', { configurable: true, enumerable: false, get: function () { return undefined; }, set: function (x) {
    try { Object.defineProperty(this, 'levelController', { value: x, writable: true, configurable: true, enumerable: true }); if (typeof this.loadSource === 'function') hlsSeen.push(new WeakRef(this)); } catch (e) {}
  } });
} catch (e) {}
function hls() { for (var i = hlsSeen.length - 1; i >= 0; i--) { var x = hlsSeen[i].deref(); if (x && x.media === V && x.levels) return x; } return null; }
function byHeight(a, b) { return (b.h || 0) - (a.h || 0); }
/** {now, list:[{label,h,on,pick}]} */
function quality() {
  var x = hls(), l;
  try {
    if (x && x.levels.length > 1) {
      var auto = x.autoLevelEnabled, c = x.levels[x.currentLevel];
      l = x.levels.map(function (q, i) { return { h: q.height || 0, label: q.height ? q.height + 'p' : Math.round((q.bitrate || 0) / 1000) + ' kbps', on: !auto && x.currentLevel === i, pick: function () { x.nextLevel = i; } }; }).sort(byHeight);
      l.unshift({ label: 'Auto', on: auto, pick: function () { x.nextLevel = -1; } });
      return { now: auto ? 'Auto' + (c && c.height ? ' (' + c.height + 'p)' : '') : c && c.height ? c.height + 'p' : '', list: l };
    }
    var y = cfg.yt && (D.getElementById('movie_player') || D.querySelector('.html5-video-player'));
    if (y && y.getAvailableQualityLevels) {
      var N = { highres: '4320p', hd2880: '2880p', hd2160: '2160p', hd1440: '1440p', hd1080: '1080p', hd720: '720p', large: '480p', medium: '360p', small: '240p', tiny: '144p', auto: 'Auto' }, cur = y.getPlaybackQuality();
      l = y.getAvailableQualityLevels().map(function (q) { return { label: N[q] || q, on: q === cur, pick: function () { (y.setPlaybackQualityRange || y.setPlaybackQuality).call(y, q, q); } }; });
      return { now: N[cur] || '', list: l };
    }
    if (W.jwplayer && box) { var j = W.jwplayer(), q = j && j.getQualityLevels && j.getQualityLevels(); if (q && q.length > 1) { var ci = j.getCurrentQuality(); return { now: q[ci] && q[ci].label, list: q.map(function (z, i) { return { label: z.label || 'Level ' + (i + 1), on: i === ci, pick: function () { j.setCurrentQuality(i); } }; }) }; } }
    if (W.videojs && W.videojs.getAllPlayers) {
      var vp = W.videojs.getAllPlayers().filter(function (z) { return z.el() && z.el().contains(V); })[0], ql = vp && vp.qualityLevels && vp.qualityLevels();
      if (ql && ql.length > 1) {
        l = [].map.call(ql, function (z, i) { return { h: z.height || 0, label: z.height ? z.height + 'p' : Math.round((z.bitrate || 0) / 1000) + ' kbps', on: false, pick: function () { [].forEach.call(ql, function (o, k) { o.enabled = k === i; }); } }; }).sort(byHeight);
        l.unshift({ label: 'Auto', pick: function () { [].forEach.call(ql, function (o) { o.enabled = true; }); } });
        return { now: V.videoHeight + 'p', list: l };
      }
    }
    var s = [].filter.call(V.querySelectorAll('source'), function (z) { return z.src && (z.getAttribute('label') || z.getAttribute('size') || z.getAttribute('res') || z.getAttribute('title')); });
    if (s.length > 1) return { now: V.videoHeight + 'p', list: s.map(function (z) { var n = z.getAttribute('label') || z.getAttribute('size') || z.getAttribute('res') || z.getAttribute('title'); return { label: /^\d+$/.test(n) ? n + 'p' : n, on: V.currentSrc === z.src, pick: function () { swap(z.src); } }; }) };
  } catch (e) {}
  return { now: V.videoHeight ? V.videoHeight + 'p' : 'Auto', list: [] };
}
function swap(src) { var v = V, t = v.currentTime, was = !v.paused, r = v.playbackRate; v.src = src; v.addEventListener('loadedmetadata', function f() { v.removeEventListener('loadedmetadata', f); v.currentTime = t; v.playbackRate = r; if (was) v.play(); }); }
function subs() {
  var l = [], x = hls();
  if (x && x.subtitleTracks && x.subtitleTracks.length) x.subtitleTracks.forEach(function (t, i) { l.push({ label: t.name || t.lang || 'Track ' + (i + 1), on: x.subtitleTrack === i && x.subtitleDisplay, pick: function () { x.subtitleTrack = i; x.subtitleDisplay = true; } }); });
  else [].forEach.call(V.textTracks, function (t) { if (t.kind !== 'subtitles' && t.kind !== 'captions') return; l.push({ label: t.label || t.language || 'Subtitles', on: t.mode === 'showing', pick: function () { [].forEach.call(V.textTracks, function (o) { if (o !== t && o.mode === 'showing') o.mode = 'disabled'; }); t.mode = 'showing'; } }); });
  return l;
}
function subsOff() { var x = hls(); if (x) { x.subtitleDisplay = false; x.subtitleTrack = -1; } [].forEach.call(V.textTracks, function (t) { if (t.mode === 'showing') t.mode = 'disabled'; }); }

// ---------------------------------------------------------------- menu
function item(label, val, sel, go, cls) { var r = h('div', 'it' + (cls ? ' ' + cls : ''), [h('span', 'c', [sel ? '✓' : '']), h('span', 'l', [label]), h('span', 'v', [val || ''])]); r.go = go; ui.menu.appendChild(r); }
function menu(kind) {
  menuKind = kind; ui.menu.textContent = ''; stopT(hideT); cl('show', 1);
  var head = function (t) { item('‹  ' + t, '', false, function () { menu('main'); }, 'hd'); };
  var x = hls();
  if (kind === 'main') {
    var q = quality(), s = subs();
    item('Speed', V.playbackRate === 1 ? 'Normal' : V.playbackRate + '×', false, function () { menu('speed'); });
    item('Quality', q.now, false, q.list.length ? function () { menu('quality'); } : null);
    if (x && x.audioTracks && x.audioTracks.length > 1) item('Audio', (x.audioTracks[x.audioTrack] || {}).name || '', false, function () { menu('audio'); });
    if (s.length) item('Subtitles', (s.filter(function (z) { return z.on; })[0] || {}).label || 'Off', false, function () { menu('subs'); });
    item('Repeat', V.loop ? 'On' : 'Off', false, function () { V.loop = !V.loop; menu('main'); });
    item("Use the site's player", '', false, function () { var wasFull = full; menuOff(); cfg.inline = false; cfg.player = false; B.own(T, location.href); if (wasFull) leaveFull(); later(release, wasFull ? 300 : 0); });
  } else if (kind === 'speed') { head('Speed'); [0.25, 0.5, 0.75, 1, 1.25, 1.5, 1.75, 2, 2.5, 3].forEach(function (r) { item(r === 1 ? 'Normal' : r + '×', '', V.playbackRate === r, function () { V.playbackRate = r; menu('speed'); }); }); }
  else if (kind === 'quality') { head('Quality'); quality().list.forEach(function (o) { item(o.label, '', o.on, function () { try { o.pick(); } catch (e) {} menuOff(); }); }); }
  else if (kind === 'audio' && x) { head('Audio'); x.audioTracks.forEach(function (t, i) { item(t.name || t.lang || 'Track ' + (i + 1), '', x.audioTrack === i, function () { x.audioTrack = i; menu('audio'); }); }); }
  else if (kind === 'subs') { head('Subtitles'); var l = subs(); item('Off', '', !l.some(function (z) { return z.on; }), function () { subsOff(); menu('subs'); }); l.forEach(function (o) { item(o.label, '', o.on, function () { o.pick(); menu('subs'); }); }); }
  ui.menu.classList.add('on');
}
function menuOff() { if (!menuKind) return; menuKind = ''; ui.menu.classList.remove('on'); arm(); }

// ---------------------------------------------------------------- listeners: first on the window, so the page never sees a tap on our controls
['pointerdown', 'pointerup', 'pointermove', 'pointercancel', 'mousedown', 'mouseup', 'click', 'dblclick', 'auxclick', 'contextmenu', 'touchstart', 'touchend', 'touchmove', 'touchcancel'].forEach(function (ev) {
  on(W, ev, function (e) {
    if (host && e.target === host) { e.stopImmediatePropagation(); if (ev === 'contextmenu') e.preventDefault(); if (ev.indexOf('pointer') === 0) route(e); else if (ev === 'click') tapDone(); return; }
    if (!e.isTrusted) return;
    if (ev === 'pointerdown') tapped(e);
    else if (ev === 'click') { if (Date.now() - tapSeen > 1500) tapped(e); untrap(e); } // a click without a tap: keyboard, screen reader
  }, { capture: true, passive: ev.indexOf('touch') === 0 });
});
if (!cfg.player) { on(D, 'visibilitychange', away, true); return; }
/** Left the app: in incognito, and after the small window was closed, nothing plays on. */
function away() { if (D.visibilityState === 'hidden' && B.away(T)) [].forEach.call(D.querySelectorAll('video,audio'), function (m) { m.pause(); }); }
on(D, 'visibilitychange', away, true);
on(D, 'fullscreenchange', fullChange, true);
on(W, 'scroll', moved, { capture: true, passive: true });
on(W, 'resize', function () { tiny(); moved(); look(); }, true);
watch(W);
try {
  // Media events do not leave a shadow root: listen in each one the page makes.
  Element.prototype.attachShadow = new Proxy(Element.prototype.attachShadow, { apply: function (f, self, a) { var r = Reflect.apply(f, self, a); watch(r); return r; } });
} catch (e) {}
on(D, 'DOMContentLoaded', scan, true); on(W, 'load', scan, true);
every(function () { if (!V && live.size) look(); }, 1500);
})();
