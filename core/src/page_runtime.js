// Cosmetic filtering inside the page. Expects CSS (string), P (procedural filters, adblock-rust
// JSON) and G (true = ask the host for generic class/id rules) from the surrounding function.
var root = function () { return document.head || document.documentElement; };
if (CSS) { var st = document.createElement('style'); st.textContent = CSS; root().appendChild(st); }

// ---- procedural filters (:has-text, :upward, :remove() ...)
function rx(a) {
  var m = /^\/(.*)\/([imsu]*)$/.exec(a);
  try { return m ? new RegExp(m[1], m[2]) : null; } catch (e) { return null; }
}
function textTest(a) {
  var r = rx(a);
  return r ? function (s) { return r.test(s); } : function (s) { return s.indexOf(a) >= 0; };
}
function run(ops) {
  var els = null;
  for (var i = 0; i < ops.length; i++) {
    var o = ops[i], a = o.arg, out = [];
    if (o.type === 'css-selector') {
      if (els === null) { out = Array.prototype.slice.call(document.querySelectorAll(a)); }
      else {
        var rel = /^\s*[>+~]/.test(a) ? ':scope' + a : ':scope ' + a;
        els.forEach(function (e) { try { out.push.apply(out, e.querySelectorAll(rel)); } catch (x) {} });
      }
    } else {
      if (els === null) els = Array.prototype.slice.call(document.querySelectorAll('*'));
      if (o.type === 'has-text') { var t = textTest(a); out = els.filter(function (e) { return t(e.textContent || ''); }); }
      else if (o.type === 'min-text-length') { var n = +a; out = els.filter(function (e) { return (e.textContent || '').length >= n; }); }
      else if (o.type === 'upward') {
        var k = +a;
        els.forEach(function (e) {
          var p = e;
          if (k > 0) { for (var j = 0; j < k && p; j++) p = p.parentElement; }
          else { p = e.parentElement && e.parentElement.closest(a); }
          if (p && out.indexOf(p) < 0) out.push(p);
        });
      } else if (o.type === 'matches-css' || o.type === 'matches-css-before' || o.type === 'matches-css-after') {
        var c = a.indexOf(':'), prop = a.slice(0, c).trim(), want = a.slice(c + 1).trim();
        var tv = textTest(want), pseudo = o.type === 'matches-css' ? null : (o.type === 'matches-css-before' ? '::before' : '::after');
        out = els.filter(function (e) { return tv(getComputedStyle(e, pseudo).getPropertyValue(prop)); });
      } else if (o.type === 'matches-path') {
        if (!textTest(a)(location.pathname + location.search)) return [];
        out = els;
      } else if (o.type === 'xpath') {
        els.forEach(function (e) {
          var r = document.evaluate(a, e, null, XPathResult.ORDERED_NODE_SNAPSHOT_TYPE, null);
          for (var j = 0; j < r.snapshotLength; j++) { var nd = r.snapshotItem(j); if (nd.nodeType === 1 && out.indexOf(nd) < 0) out.push(nd); }
        });
      } else return []; // unknown operator: never guess
    }
    els = out;
    if (!els.length) return els;
  }
  return els || [];
}
function apply() {
  for (var i = 0; i < P.length; i++) {
    var f = P[i], els;
    try { els = run(f.selector); } catch (e) { continue; }
    var act = f.action;
    els.forEach(function (e) {
      if (!act) e.style.setProperty('display', 'none', 'important');
      else if (act.type === 'remove') e.remove();
      else if (act.type === 'style') e.setAttribute('style', (e.getAttribute('style') || '') + ';' + act.arg);
      else if (act.type === 'remove-attr') e.removeAttribute(act.arg);
      else if (act.type === 'remove-class') e.classList.remove(act.arg);
    });
  }
}

// ---- generic class/id rules, asked from the host for names seen in the page
var bridge = G && window.__ferrowCos, seenC = {}, seenI = {}, gs = null;
function scan(nodes) {
  var cs = [], is = [];
  function one(e) {
    if (e.id && !seenI[e.id]) { seenI[e.id] = 1; is.push(e.id); }
    var cl = e.classList;
    if (cl) for (var j = 0; j < cl.length; j++) if (!seenC[cl[j]]) { seenC[cl[j]] = 1; cs.push(cl[j]); }
  }
  nodes.forEach(function (n) {
    if (n.nodeType !== 1) return;
    one(n);
    var all = n.querySelectorAll('[class],[id]');
    for (var i = 0; i < all.length; i++) one(all[i]);
  });
  if (!cs.length && !is.length) return;
  var css = bridge.css(JSON.stringify(cs), JSON.stringify(is));
  if (css) { if (!gs) { gs = document.createElement('style'); root().appendChild(gs); } gs.textContent += '\n' + css; }
}

var pending = [], timer = 0;
function flush() {
  timer = 0;
  var nodes = pending; pending = [];
  if (bridge) { try { scan(nodes); } catch (e) {} }
  if (P.length) apply();
}
function start() {
  if (bridge) pending.push(document.documentElement);
  flush();
  if (!bridge && !P.length) return;
  new MutationObserver(function (ms) {
    if (bridge) ms.forEach(function (m) { for (var i = 0; i < m.addedNodes.length; i++) pending.push(m.addedNodes[i]); });
    if (!timer) timer = setTimeout(flush, 250);
  }).observe(document.documentElement, { childList: true, subtree: true });
}
if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', start); else start();
