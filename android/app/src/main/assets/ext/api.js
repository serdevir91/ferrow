// Ferrow extension runtime: the chrome.* API for Chrome extensions on Android System WebView.
// __fxMake(cfg, post) -> hub. cfg = {id, ctx: 'content'|'bg'|'page', base, manifest, msgs, lang, perms, incognito}.
// post(json) -> "" (answer comes later through hub.in) or a JSON {v} / {e} answered at once.
// The same file runs in content scripts (one hub per extension per tab, one api per frame), in the
// background page and in popup / options pages. Kotlin side: ExtRuntime.kt.
function __fxMake(cfg, post) {
  'use strict';
  var seq = 0, waits = {}, lastError, reported = {}, apis = [], ports = {}, hub;
  var NONE = 'The message port closed before a response was received.';

  function call(m, a) {
    return new Promise(function (res, rej) {
      var id = ++seq, r;
      waits[id] = [res, rej];
      try { r = post(JSON.stringify({ id: id, m: m, a: a || [] })); } catch (e) { delete waits[id]; rej(e); return; }
      if (r) { delete waits[id]; var o = JSON.parse(r); if (o.e != null) rej(new Error(o.e)); else res(o.v); }
    });
  }
  function callSync(m, a) {
    var r = post(JSON.stringify({ id: 0, m: m, a: a || [] }));
    var o = r ? JSON.parse(r) : {};
    if (o.e != null) throw new Error(o.e);
    return o.v;
  }
  function report(path) { if (!reported[path]) { reported[path] = 1; try { post(JSON.stringify({ id: 0, m: 'report', a: [path] })); } catch (e) {} } }

  function Ev(name) {
    var ls = [];
    return {
      addListener: function (f) { if (typeof f === 'function' && ls.indexOf(f) < 0) ls.push(f); },
      removeListener: function (f) { var i = ls.indexOf(f); if (i >= 0) ls.splice(i, 1); },
      hasListener: function (f) { return ls.indexOf(f) >= 0; },
      hasListeners: function () { return ls.length > 0; },
      addRules: function () { report(name + '.addRules'); }, removeRules: function () {}, getRules: function (a, cb) { cb && cb([]); },
      _ls: ls,
      _fire: function () { var a = arguments; ls.slice().forEach(function (f) { try { f.apply(null, a); } catch (e) { console.error(e); } }); }
    };
  }
  // (args...) -> [args, callback]
  function A(args) { args = [].slice.call(args); var cb = typeof args[args.length - 1] === 'function' ? args.pop() : null; return [args, cb]; }
  function cbify(p, cb, none) {
    if (!cb) return p;
    p.then(function (v) {
      if (none && v === NONE) { lastError = { message: NONE }; try { cb(); } finally { lastError = undefined; } return; }
      cb(v);
    }, function (e) { lastError = { message: String(e && e.message || e) }; try { cb(); } finally { lastError = undefined; } });
    return undefined;
  }
  function fn(m, map) { return function () { var x = A(arguments); return cbify(call(m, map ? map(x[0]) : x[0]), x[1]); }; }
  function val(v) { return function () { var x = A(arguments); return cbify(Promise.resolve(typeof v === 'function' ? v.apply(null, x[0]) : v), x[1]); }; }
  function noop(path, v) { return function () { report(path); var x = A(arguments); return cbify(Promise.resolve(v), x[1]); }; }
  function unwrap(o) { return o && o.none ? NONE : o ? o.r : undefined; }
  function stub(path, t) {
    return new Proxy(t || {}, {
      get: function (o, k) {
        if (k in o || typeof k !== 'string') return o[k];
        report(path + '.' + k);
        if (/^on[A-Z]/.test(k)) return (o[k] = Ev(path + '.' + k));
        if (/^[A-Z_]+$/.test(k)) return undefined;
        return (o[k] = noop(path + '.' + k));
      }
    });
  }

  function getURL(p) { p = String(p == null ? '' : p).replace(/^\//, ''); return cfg.base + p; }

  function message(name, subs) {
    name = String(name || '');
    var k = name.toLowerCase();
    if (k === '@@extension_id') return cfg.id;
    if (k === '@@ui_locale') return (cfg.lang || 'en').replace('-', '_');
    if (k === '@@bidi_dir') return 'ltr';
    if (k === '@@bidi_reversed_dir') return 'rtl';
    if (k === '@@bidi_start_edge') return 'left';
    if (k === '@@bidi_end_edge') return 'right';
    var m = cfg.msgs && cfg.msgs[k];
    if (!m) return '';
    subs = subs == null ? [] : [].concat(subs).map(String);
    var s = String(m.message || '');
    var ph = {};
    if (m.placeholders) Object.keys(m.placeholders).forEach(function (p) { ph[p.toLowerCase()] = String(m.placeholders[p].content || ''); });
    s = s.replace(/\$([a-zA-Z0-9_@]+)\$/g, function (all, p) { var c = ph[p.toLowerCase()]; return c == null ? all : c; });
    return s.replace(/\$(\$|[1-9])/g, function (all, d) { return d === '$' ? '$' : (subs[+d - 1] || ''); });
  }

  function Port(pid, name, sender, inst) {
    var p = {
      name: name, sender: sender, onMessage: Ev('Port.onMessage'), onDisconnect: Ev('Port.onDisconnect'), _inst: inst,
      postMessage: function (m) {
        if (p._dead) throw new Error('Attempting to use a disconnected port object');
        call('pmsg', [pid, m === undefined ? null : m]);
      },
      disconnect: function () { if (p._dead) return; p._dead = 1; delete ports[pid]; call('pclose', [pid]); }
    };
    ports[pid] = p;
    return p;
  }

  // One chrome object per frame (content scripts) or page.
  function make(frameId, url) {
    var ev = {};
    function E(n) { return ev[n] || (ev[n] = Ev(n)); }
    var perms = cfg.perms || [];
    var area = function (name) {
      return {
        get: function () { var x = A(arguments); return cbify(call('storage.get', [name, x[0][0] === undefined ? null : x[0][0]]), x[1]); },
        getKeys: function () { var x = A(arguments); return cbify(call('storage.get', [name, null]).then(Object.keys), x[1]); },
        getBytesInUse: function () { var x = A(arguments); return cbify(call('storage.bytes', [name, x[0][0] === undefined ? null : x[0][0]]), x[1]); },
        set: function () { var x = A(arguments); return cbify(call('storage.set', [name, JSON.parse(JSON.stringify(x[0][0] || {}))]), x[1]); },
        remove: function () { var x = A(arguments); return cbify(call('storage.remove', [name, [].concat(x[0][0])]), x[1]); },
        clear: function () { var x = A(arguments); return cbify(call('storage.clear', [name]), x[1]); },
        setAccessLevel: function () { var x = A(arguments); return cbify(call('storage.access', [name, String((x[0][0] || {}).accessLevel || '')]), x[1]); },
        onChanged: E('storage.' + name),
        QUOTA_BYTES: name === 'sync' ? 102400 : 10485760, QUOTA_BYTES_PER_ITEM: 8192, MAX_ITEMS: 512,
        MAX_WRITE_OPERATIONS_PER_HOUR: 1800, MAX_WRITE_OPERATIONS_PER_MINUTE: 120
      };
    };
    function sendMessage() {
      var x = A(arguments), a = x[0];
      if (a.length > 1 && (typeof a[0] === 'string' || a[0] == null) && (a[0] == null || /^[a-p]{32}$/.test(a[0]) || a.length === 3)) a.shift();
      if (a.length > 1 && a[0] !== undefined && cfg.id && typeof a[0] === 'string' && a[0] !== cfg.id && /^[a-p]{32}$/.test(a[0])) return cbify(Promise.reject(new Error('Other extensions cannot be reached in Ferrow.')), x[1]);
      return cbify(call('send', [a[0] === undefined ? null : a[0], frameId, url]).then(unwrap), x[1], true);
    }
    function connect(a, b) {
      var info = typeof a === 'object' && a ? a : (b || {});
      var pid = callSync('connect', [info.name || '', frameId, url]);
      return Port(pid, info.name || '', { id: cfg.id }, inst);
    }
    var action = {
      setBadgeText: fn('action.badge', function (a) { return [a[0] || {}]; }),
      getBadgeText: val(''), setBadgeBackgroundColor: val(undefined), getBadgeBackgroundColor: val([0, 0, 0, 0]),
      setBadgeTextColor: val(undefined), setTitle: val(undefined), getTitle: val(cfg.manifest.name || ''),
      setIcon: val(undefined), setPopup: fn('action.popup', function (a) { return [a[0] || {}]; }), getPopup: val(''),
      enable: val(undefined), disable: val(undefined), isEnabled: val(true), show: val(undefined), hide: val(undefined),
      openPopup: fn('action.open'), getUserSettings: val({ isOnToolbar: true }), onClicked: E('action.onClicked'), onUserSettingsChanged: E('x')
    };
    var tabs = {
      TAB_ID_NONE: -1, MAX_CAPTURE_VISIBLE_TAB_CALLS_PER_SECOND: 2,
      query: fn('tabs.query', function (a) { return [a[0] || {}]; }),
      get: fn('tabs.get'), getCurrent: fn('tabs.current'), create: fn('tabs.create', function (a) { return [a[0] || {}]; }),
      update: fn('tabs.update', function (a) { return typeof a[0] === 'object' ? [null, a[0]] : [a[0], a[1] || {}]; }),
      remove: fn('tabs.remove', function (a) { return [[].concat(a[0])]; }), reload: fn('tabs.reload', function (a) { return [typeof a[0] === 'number' ? a[0] : null]; }),
      duplicate: fn('tabs.duplicate'), highlight: val(undefined), move: val(undefined), discard: val(undefined),
      detectLanguage: val('und'), getZoom: val(1), setZoom: val(undefined), getZoomSettings: val({ mode: 'automatic', scope: 'per-origin' }),
      captureVisibleTab: function () { var x = A(arguments), a = x[0]; if (typeof a[0] !== 'object' || a[0] === null) a.shift(); return cbify(call('tabs.capture', [a[0] || {}]), x[1]); },
      sendMessage: function () {
        var x = A(arguments), a = x[0];
        return cbify(call('tabs.send', [a[0], a[1] === undefined ? null : a[1], a[2] && a[2].frameId != null ? a[2].frameId : null]).then(unwrap), x[1], true);
      },
      connect: function (tabId, info) {
        info = info || {};
        var pid = callSync('tabs.connect', [tabId, info.name || '', info.frameId == null ? null : info.frameId]);
        return Port(pid, info.name || '', { id: cfg.id }, inst);
      },
      executeScript: function () {
        var x = A(arguments), a = x[0], tabId = typeof a[0] === 'number' ? a.shift() : null, d = a[0] || {};
        return cbify(call('scripting.run', [tabId, d.code || null, d.file ? [d.file] : null, !!d.allFrames]).then(function (r) { return (r || []).map(function (o) { return o.result; }); }), x[1]);
      },
      insertCSS: function () {
        var x = A(arguments), a = x[0], tabId = typeof a[0] === 'number' ? a.shift() : null, d = a[0] || {};
        return cbify(call('scripting.css', [tabId, d.code || null, d.file ? [d.file] : null, false]), x[1]);
      },
      removeCSS: noop('tabs.removeCSS'),
      onCreated: E('tabs.onCreated'), onUpdated: E('tabs.onUpdated'), onRemoved: E('tabs.onRemoved'), onActivated: E('tabs.onActivated'),
      onReplaced: E('tabs.onReplaced'), onMoved: E('x'), onHighlighted: E('x'), onAttached: E('x'), onDetached: E('x'), onZoomChange: E('x')
    };
    // One window that holds every tab; {populate: true} fills in the tabs.
    function win() { return { id: 1, focused: true, top: 0, left: 0, width: screen.width, height: screen.height, incognito: !!cfg.incognito, type: 'normal', state: 'maximized', alwaysOnTop: false }; }
    function full(o) { var w = win(); if (!(o && o.populate)) return Promise.resolve(w); return call('tabs.query', [{}]).then(function (t) { w.tabs = t || []; return w; }); }
    function winFn(i, all) { return function () { var x = A(arguments), o = x[0][i]; return cbify(full(o && typeof o === 'object' ? o : null).then(function (w) { return all ? [w] : w; }), x[1]); }; }
    var windows = {
      WINDOW_ID_NONE: -1, WINDOW_ID_CURRENT: -2,
      get: winFn(1), getCurrent: winFn(0), getLastFocused: winFn(0), getAll: winFn(0, true),
      create: function () { var x = A(arguments), d = x[0][0] || {}, u = [].concat(d.url || 'about:blank')[0]; return cbify(call('tabs.create', [{ url: u, active: d.focused !== false }]).then(function (t) { var w = win(); w.tabs = [t]; return w; }), x[1]); },
      update: val(win), remove: noop('windows.remove'),
      onCreated: E('x'), onRemoved: E('x'), onFocusChanged: E('x'), onBoundsChanged: E('x')
    };
    var scripting = {
      executeScript: function () {
        var x = A(arguments), d = x[0][0] || {}, t = d.target || {}, code = null;
        if (d.func) code = '(' + d.func.toString() + ').apply(null,' + JSON.stringify(d.args || []) + ')';
        return cbify(call('scripting.run', [t.tabId, code, d.files || null, !!t.allFrames]), x[1]);
      },
      insertCSS: function () { var x = A(arguments), d = x[0][0] || {}, t = d.target || {}; return cbify(call('scripting.css', [t.tabId, d.css || null, d.files || null, !!t.allFrames]), x[1]); },
      removeCSS: noop('scripting.removeCSS'),
      registerContentScripts: noop('scripting.registerContentScripts'), getRegisteredContentScripts: val([]),
      unregisterContentScripts: val(undefined), updateContentScripts: noop('scripting.updateContentScripts'),
      ExecutionWorld: { ISOLATED: 'ISOLATED', MAIN: 'MAIN' }
    };
    var alarms = {
      create: function () { var a = [].slice.call(arguments), name = typeof a[0] === 'string' ? a.shift() : '', cb = typeof a[a.length - 1] === 'function' ? a.pop() : null; return cbify(call('alarms.create', [name, a[0] || {}]), cb); },
      get: fn('alarms.get', function (a) { return [a[0] || '']; }), getAll: fn('alarms.all'),
      clear: fn('alarms.clear', function (a) { return [a[0] || '']; }), clearAll: fn('alarms.clearAll'),
      onAlarm: E('alarms.onAlarm')
    };
    var permissions = {
      contains: fn('permissions.contains', function (a) { return [a[0] || {}]; }),
      getAll: val({ permissions: perms.filter(function (p) { return p.indexOf('://') < 0 && p !== '<all_urls>'; }), origins: perms.filter(function (p) { return p.indexOf('://') >= 0 || p === '<all_urls>'; }) }),
      request: val(true), remove: val(false), addHostAccessRequest: val(undefined),
      onAdded: E('x'), onRemoved: E('x')
    };
    var dnr = stub('declarativeNetRequest', {
      MAX_NUMBER_OF_REGEX_RULES: 1000, MAX_NUMBER_OF_DYNAMIC_RULES: 30000, GUARANTEED_MINIMUM_STATIC_RULES: 30000,
      getEnabledRulesets: fn('dnr.enabled'), updateEnabledRulesets: fn('dnr.update', function (a) { return [a[0] || {}]; }),
      getDynamicRules: val([]), getSessionRules: val([]), isRegexSupported: val({ isSupported: true }),
      updateDynamicRules: noop('declarativeNetRequest.updateDynamicRules'), updateSessionRules: noop('declarativeNetRequest.updateSessionRules'),
      setExtensionActionOptions: val(undefined), getAvailableStaticRuleCount: val(30000), onRuleMatchedDebug: E('x')
    });
    var menus = {
      create: function (p, cb) { cb && setTimeout(cb, 0); report('contextMenus.create'); return (p && p.id) || ++seq; },
      update: val(undefined), remove: val(undefined), removeAll: val(undefined), onClicked: E('contextMenus.onClicked'), onShown: E('x'), onHidden: E('x'),
      ContextType: { ALL: 'all', PAGE: 'page', SELECTION: 'selection', LINK: 'link', IMAGE: 'image', ACTION: 'action' }
    };
    var runtime = {
      id: cfg.id, getURL: getURL, getManifest: function () { return JSON.parse(JSON.stringify(cfg.manifest)); },
      sendMessage: sendMessage, connect: connect,
      onMessage: E('runtime.onMessage'), onConnect: E('runtime.onConnect'),
      onMessageExternal: E('x'), onConnectExternal: E('x'), onUserScriptMessage: E('x'),
      onInstalled: E('runtime.onInstalled'), onStartup: E('runtime.onStartup'), onSuspend: E('x'), onSuspendCanceled: E('x'),
      onUpdateAvailable: E('x'), onRestartRequired: E('x'),
      getPlatformInfo: val({ os: 'android', arch: 'arm64', nacl_arch: 'arm' }),
      getBackgroundPage: function (cb) { report('runtime.getBackgroundPage'); var p = Promise.resolve(null); return cb ? (p.then(cb), undefined) : p; },
      openOptionsPage: fn('runtime.options'), setUninstallURL: val(undefined), reload: fn('runtime.reload'), restart: val(undefined),
      requestUpdateCheck: val({ status: 'no_update' }), getContexts: val([]),
      PlatformOs: { ANDROID: 'android', LINUX: 'linux', MAC: 'mac', WIN: 'win', CROS: 'cros', OPENBSD: 'openbsd' },
      OnInstalledReason: { INSTALL: 'install', UPDATE: 'update', CHROME_UPDATE: 'chrome_update', SHARED_MODULE_UPDATE: 'shared_module_update' },
      ContextType: { TAB: 'TAB', POPUP: 'POPUP', BACKGROUND: 'BACKGROUND', OFFSCREEN_DOCUMENT: 'OFFSCREEN_DOCUMENT', SIDE_PANEL: 'SIDE_PANEL' }
    };
    Object.defineProperty(runtime, 'lastError', { get: function () { return lastError; }, enumerable: true });
    var storageEv = E('storage.onChanged');
    var c = {
      runtime: runtime,
      storage: { local: area('local'), sync: area('sync'), session: area('session'), managed: { get: val({}), getBytesInUse: val(0), onChanged: E('x') }, onChanged: storageEv },
      i18n: {
        getMessage: message, getUILanguage: function () { return cfg.lang || navigator.language; },
        getAcceptLanguages: val(function () { return navigator.languages ? [].slice.call(navigator.languages) : [navigator.language]; }),
        detectLanguage: val({ isReliable: false, languages: [] })
      },
      extension: {
        getURL: getURL, inIncognitoContext: !!cfg.incognito, getViews: function () { return []; },
        getBackgroundPage: function () { report('extension.getBackgroundPage'); return null; },
        isAllowedIncognitoAccess: val(!!cfg.incognitoAllowed), isAllowedFileSchemeAccess: val(false),
        sendMessage: sendMessage, onMessage: runtime.onMessage, onRequest: E('x'), sendRequest: sendMessage, lastError: undefined
      },
      tabs: tabs, windows: windows, scripting: scripting, alarms: alarms, permissions: permissions,
      action: action, browserAction: action, pageAction: action,
      contextMenus: menus, menus: menus,
      declarativeNetRequest: dnr,
      commands: { getAll: val([]), onCommand: E('commands.onCommand') },
      fontSettings: stub('fontSettings', { getFontList: val([]) }),
      idle: { queryState: val('active'), setDetectionInterval: val(undefined), onStateChanged: E('x') },
      notifications: stub('notifications', { create: fn('notify', function (a) { return typeof a[0] === 'string' ? [a[0], a[1] || {}] : ['', a[0] || {}]; }), clear: val(true), getAll: val({}), onClicked: E('x'), onClosed: E('x'), onButtonClicked: E('x') }),
      dom: { openOrClosedShadowRoot: function (el) { return el && (el.openOrClosedShadowRoot ? el.openOrClosedShadowRoot() : el.shadowRoot) || null; } },
      webNavigation: stub('webNavigation'), webRequest: stub('webRequest'), contextualIdentities: undefined
    };
    Object.defineProperty(c.extension, 'lastError', { get: function () { return lastError; } });
    // Other APIs the manifest asks for: harmless stubs that report the use (shown in Extensions).
    perms.forEach(function (p) {
      var n = p.split('.')[0];
      if (/^[a-zA-Z]+$/.test(n) && !(n in c) && ['activeTab', 'background', 'unlimitedStorage', 'storage', 'tabs', 'clipboardRead', 'clipboardWrite', 'geolocation'].indexOf(n) < 0) c[n] = stub(n);
    });
    var inst = { frameId: frameId, url: url, ev: E, chrome: c };
    apis.push(inst);
    return c;
  }

  // Message from Kotlin.
  function deliver(insts, msg, sender, respond) {
    var done = false, async = false;
    function sendResponse(v) { if (done) return; done = true; respond({ r: v === undefined ? null : v }); }
    insts.forEach(function (inst) {
      inst.ev('runtime.onMessage')._ls.slice().forEach(function (f) {
        var r;
        try { r = f(msg, sender, sendResponse); } catch (e) { console.error(e); }
        if (r === true) async = true;
        else if (r && typeof r.then === 'function') { async = true; r.then(sendResponse, function (e) { if (!done) { done = true; respond({ e: String(e && e.message || e) }); } }); }
      });
    });
    if (!async && !done) { done = true; respond({ none: 1 }); }
  }
  function pick(frameId) { return frameId == null ? apis : apis.filter(function (i) { return i.frameId === frameId; }); }

  hub = {
    base: cfg.base,
    api: make, call: call,
    in: function (o) {
      switch (o.t) {
        case 'ret': {
          var w = waits[o.id]; if (!w) return; delete waits[o.id];
          if (o.e != null) w[1](new Error(o.e)); else w[0](o.v); return;
        }
        case 'msg': {
          var insts = pick(o.frameId);
          if (!insts.length) { call('resp', [o.mid, { none: 1 }]); return; }
          deliver(insts, o.msg, o.sender, function (r) { call('resp', [o.mid, r]); });
          return;
        }
        case 'connect': {
          var inst = pick(o.frameId == null ? (cfg.ctx === 'content' ? 0 : null) : o.frameId)[0];
          if (!inst) { call('pclose', [o.pid]); return; }
          var p = Port(o.pid, o.name, o.sender, inst);
          inst.ev('runtime.onConnect')._fire(p);
          return;
        }
        case 'pmsg': { var q = ports[o.pid]; if (q) q.onMessage._fire(o.msg, q); return; }
        case 'pclose': { var z = ports[o.pid]; if (z && !z._dead) { z._dead = 1; delete ports[o.pid]; z.onDisconnect._fire(z); } return; }
        case 'ev': {
          apis.forEach(function (inst) {
            if (o.e === 'storage') { inst.ev('storage.onChanged')._fire(o.a[0], o.a[1]); inst.ev('storage.' + o.a[1])._fire(o.a[0]); }
            else { var e = inst.ev(o.e); e._fire.apply(null, o.a || []); }
          });
          return;
        }
      }
    }
  };
  return hub;
}

// Extension pages (background, popup, options) fetch other sites through Ferrow, like Chrome does for
// sites in the extension's host permissions (no CORS there). Content scripts get their own fetch and
// XMLHttpRequest (object T, passed into the script) that read the extension's files through Ferrow,
// because the page's CSP would block the extension origin.
function __fxFetch(hub, allowed, T) {
  T = T || window;
  var nativeFetch = (T.fetch || window.fetch).bind(window);
  function cross(u) { try { var x = new URL(u, location.href); return (x.protocol === 'http:' || x.protocol === 'https:') && x.origin !== location.origin && allowed(x.href) ? x.href : null; } catch (e) { return null; } }
  function b64(s) { var b = atob(s), a = new Uint8Array(b.length); for (var i = 0; i < b.length; i++) a[i] = b.charCodeAt(i); return a; }
  T.fetch = function (input, init) {
    init = init || {};
    var req = typeof input === 'object' && input && input.url ? input : null;
    var url = cross(req ? req.url : String(input));
    var body = init.body;
    if (!url || (body != null && typeof body !== 'string' && !(body instanceof URLSearchParams))) return nativeFetch(input, init);
    var h = {};
    new Headers(init.headers || (req ? req.headers : undefined)).forEach(function (v, k) { h[k] = v; });
    if (body instanceof URLSearchParams && !h['content-type']) h['content-type'] = 'application/x-www-form-urlencoded;charset=UTF-8';
    var sig = init.signal || (req && req.signal);
    if (sig && sig.aborted) return Promise.reject(new DOMException('The operation was aborted.', 'AbortError'));
    var p = hub.call('fetch', [url, init.method || (req ? req.method : 'GET'), h, body == null ? null : String(body), init.credentials || (req ? req.credentials : 'include')]).then(function (r) {
      var res = new Response(r.status === 204 || r.status === 304 ? null : b64(r.body), { status: r.status || 200, statusText: r.statusText || '', headers: r.headers || {} });
      Object.defineProperty(res, 'url', { value: r.url || url });
      return res;
    });
    if (!sig) return p;
    return new Promise(function (res, rej) {
      sig.addEventListener('abort', function () { rej(new DOMException('The operation was aborted.', 'AbortError')); });
      p.then(res, rej);
    });
  };
  // XMLHttpRequest to other sites: same path, for the async GET/POST cases extensions use.
  var X = T.XMLHttpRequest || window.XMLHttpRequest;
  T.XMLHttpRequest = function () {
    var x = new X(), me = this, url = null, method = 'GET', headers = {}, async = true;
    var props = { readyState: 0, status: 0, statusText: '', responseText: '', response: '', responseURL: '' };
    var hdrs = {};
    me.open = function (m, u, a) { method = m; async = a !== false; url = cross(u); if (!url || !async) { url = null; return x.open.apply(x, arguments); } props.readyState = 1; };
    me.setRequestHeader = function (k, v) { if (url) headers[k.toLowerCase()] = v; else x.setRequestHeader(k, v); };
    me.getResponseHeader = function (k) { return url ? (hdrs[String(k).toLowerCase()] != null ? hdrs[String(k).toLowerCase()] : null) : x.getResponseHeader(k); };
    me.getAllResponseHeaders = function () { return url ? Object.keys(hdrs).map(function (k) { return k + ': ' + hdrs[k]; }).join('\r\n') : x.getAllResponseHeaders(); };
    me.abort = function () { if (url) { me._aborted = 1; } else x.abort(); };
    me.overrideMimeType = function (t) { x.overrideMimeType(t); };
    me.addEventListener = function (t, f) { (me['_l_' + t] = me['_l_' + t] || []).push(f); if (!url) x.addEventListener(t, f); };
    me.removeEventListener = function (t, f) { x.removeEventListener(t, f); };
    function fire(t) { var e = { type: t, target: me, currentTarget: me }; if (typeof me['on' + t] === 'function') me['on' + t](e); (me['_l_' + t] || []).forEach(function (f) { f.call(me, e); }); }
    me.send = function (body) {
      if (!url) return x.send(body);
      hub.call('fetch', [url, method, headers, body == null ? null : String(body), me.withCredentials ? 'include' : 'same-origin']).then(function (r) {
        if (me._aborted) return;
        hdrs = r.headers || {};
        var bin = atob(r.body || ''), text;
        try { text = new TextDecoder().decode(b64(r.body || '')); } catch (e) { text = bin; }
        props.status = r.status; props.statusText = r.statusText || ''; props.responseURL = r.url || url; props.readyState = 4;
        props.responseText = text;
        var rt = me.responseType;
        props.response = rt === 'json' ? (function () { try { return JSON.parse(text); } catch (e) { return null; } })() : rt === 'arraybuffer' ? b64(r.body || '').buffer : rt === 'blob' ? new Blob([b64(r.body || '')]) : text;
        fire('readystatechange'); fire('load'); fire('loadend');
      }, function () { if (me._aborted) return; props.readyState = 4; fire('readystatechange'); fire('error'); fire('loadend'); });
    };
    ['readyState', 'status', 'statusText', 'responseText', 'response', 'responseURL'].forEach(function (k) {
      Object.defineProperty(me, k, { get: function () { return url ? props[k] : x[k]; } });
    });
    ['responseType', 'withCredentials', 'timeout'].forEach(function (k) {
      var own;
      Object.defineProperty(me, k, { get: function () { return url ? (own === undefined ? (k === 'responseType' ? '' : k === 'timeout' ? 0 : false) : own) : x[k]; }, set: function (v) { own = v; try { x[k] = v; } catch (e) {} } });
    });
    ['onload', 'onerror', 'onreadystatechange', 'onloadend', 'onabort', 'ontimeout', 'onprogress', 'onloadstart'].forEach(function (k) {
      var own;
      Object.defineProperty(me, k, { get: function () { return own; }, set: function (f) { own = f; x[k] = f ? function (e) { return f.call(me, e); } : null; } });
    });
    me.upload = x.upload;
  };
  ['UNSENT', 'OPENED', 'HEADERS_RECEIVED', 'LOADING', 'DONE'].forEach(function (k, i) { T.XMLHttpRequest[k] = i; });
  return T;
}

// Runs content-script parts P in the top page (TOP = Kotlin's match per part) and, for all_frames
// parts, in same-origin frames (frame variants are fetched from Kotlin on first need: G(ID + ':f')).
function __fxRun(hub, P, TOP, ID, G) {
  var seen = new WeakSet(), hooked = new WeakSet(), observed = new WeakSet(), ids = new WeakMap(), fid = 0, FP = null, waiting = [], asked = false;
  function rx(l) { return l.map(function (s) { try { return new RegExp(s); } catch (e) { return /$^/; } }); }
  P.forEach(function (p) { p.mr = rx(p.m); p.xr = rx(p.x); });
  var N0;
  function net() { return N0 || (N0 = __fxFetch(hub, function (u) { return u.indexOf(hub.base) === 0; }, { fetch: window.fetch, XMLHttpRequest: window.XMLHttpRequest })); }
  function hit(p, u) { return p.mr.some(function (r) { return r.test(u); }) && !p.xr.some(function (r) { return r.test(u); }); }
  function css(d, c) {
    try { var s = new d.defaultView.CSSStyleSheet(); s.replaceSync(c); d.adoptedStyleSheets = d.adoptedStyleSheets.concat([s]); }
    catch (e) { try { var st = d.createElement('style'); st.textContent = c; (d.head || d.documentElement).appendChild(st); } catch (x) {} }
  }
  function when(d, at, f) {
    if (at === 'start') {
      // Chrome runs "document_start" once <html> exists; Ferrow can be earlier than that.
      if (d.documentElement) return f();
      var o = new MutationObserver(function () { if (d.documentElement) { o.disconnect(); f(); } });
      o.observe(d, { childList: true });
      return;
    }
    if (d.readyState === 'loading') { d.addEventListener('DOMContentLoaded', function () { if (at === 'end') f(); else setTimeout(f, 0); }, { once: true }); return; }
    if (at === 'end') f(); else setTimeout(f, 0);
  }
  // Chrome keeps world "MAIN" scripts apart from the rest; here both share the page. A MAIN script that hides the
  // extension's own style sheets from the page (Dark Reader) must not hide them from the extension too.
  function keepSheets(W) {
    try {
      var get = Object.getOwnPropertyDescriptor(W.Document.prototype, 'styleSheets').get, d = W.document;
      if (!Object.getOwnPropertyDescriptor(d, 'styleSheets')) Object.defineProperty(d, 'styleSheets', { configurable: true, get: function () { return get.call(d); } });
    } catch (e) {}
  }
  function run(W, frameId, top) {
    var d, u;
    try { d = W.document; u = String(W.location.href); } catch (e) { return; }
    if (!d || seen.has(d)) return;
    var mu = u;
    if (!/^(https?|file|ftp):/.test(u)) { try { mu = String(W.parent.location.href); } catch (e) { return; } }
    var list = [];
    P.forEach(function (p, i) { if (top ? TOP[i] : (p.a && (mu === u || p.b) && hit(p, mu))) list.push(i); });
    if (!list.length) return;
    if (!top && !FP) { waiting.push([W, frameId]); ask(); return; }
    seen.add(d);
    if (list.some(function (i) { return P[i].w; })) keepSheets(W);
    var chrome = top ? G(ID + ':c')() : hub.api(frameId, u);
    list.forEach(function (i) {
      var p = top ? P[i] : FP[i];
      if (p.c) when(d, 'start', function () { css(d, p.c); });
      if (p.f) when(d, p.r, function () { try { if (top) p.f(chrome, chrome, net().fetch, net().XMLHttpRequest); else p.f(W, chrome, chrome, net()); } catch (e) { console.error('[Ferrow extension]', e); } });
    });
  }
  function ask() {
    if (asked) return;
    asked = true;
    hub.call('frames', []).then(function () { FP = G(ID + ':f'); var w = waiting; waiting = []; if (FP) w.forEach(function (x) { run(x[0], x[1], false); }); });
  }
  function frameOf(f, depth) {
    var W;
    try { W = f.contentWindow; if (!W || !W.document) return; } catch (e) { return; }
    if (!ids.has(f)) ids.set(f, ++fid);
    run(W, ids.get(f), false);
    scan(W.document, depth + 1);
  }
  function hook(f, depth) {
    if (hooked.has(f)) return;
    hooked.add(f);
    f.addEventListener('load', function () { frameOf(f, depth); });
    frameOf(f, depth);
  }
  function scan(d, depth) {
    if (depth > 5 || !d || observed.has(d)) return;
    observed.add(d);
    try {
      [].forEach.call(d.querySelectorAll('iframe,frame'), function (f) { hook(f, depth); });
      new d.defaultView.MutationObserver(function (ms) {
        ms.forEach(function (m) {
          [].forEach.call(m.addedNodes, function (n) {
            if (n.nodeType !== 1) return;
            if (n.tagName === 'IFRAME' || n.tagName === 'FRAME') hook(n, depth);
            else if (n.firstElementChild) [].forEach.call(n.querySelectorAll('iframe,frame'), function (f) { hook(f, depth); });
          });
        });
      }).observe(d, { childList: true, subtree: true });
    } catch (e) {}
  }
  __fxTouch(window);
  run(window, 0, true);
  if (P.some(function (p) { return p.a; })) {
    if (document.readyState !== 'loading') scan(document, 0);
    else document.addEventListener('DOMContentLoaded', function () { scan(document, 0); }, { once: true });
  }
}

// Touch screens: a double-tap selects the word under the finger (as a desktop double-click does) and a
// long-press selection ends with a mouseup, so dictionary / translate-on-select extensions see a selection.
function __fxTouch(W) {
  if (W.__ferrowTouch) return;
  try { Object.defineProperty(W, '__ferrowTouch', { value: 1 }); } catch (e) { return; }
  var d = W.document, lastTouch = 0, timer = 0, fired = '';
  W.addEventListener('touchend', function () { lastTouch = Date.now(); }, true);
  W.addEventListener('dblclick', function (e) {
    var sel = W.getSelection();
    if (!sel || String(sel).trim() || Date.now() - lastTouch > 1500 || !d.caretRangeFromPoint) return;
    var r = d.caretRangeFromPoint(e.clientX, e.clientY);
    if (!r || r.startContainer.nodeType !== 3) return;
    sel.removeAllRanges();
    sel.addRange(r);
    try { sel.modify('move', 'backward', 'word'); sel.modify('extend', 'forward', 'word'); } catch (x) {}
    var t = String(sel);
    if (t !== t.trimEnd()) { try { sel.modify('extend', 'backward', 'character'); } catch (x) {} }
    fired = String(sel);
  }, true);
  d.addEventListener('selectionchange', function () {
    clearTimeout(timer);
    if (Date.now() - lastTouch > 4000 && lastTouch) return;
    timer = setTimeout(function () {
      var sel = W.getSelection(), t = sel ? String(sel).trim() : '';
      if (!t || t === fired || !sel.rangeCount) return;
      fired = t;
      var b = sel.getRangeAt(0).getBoundingClientRect(), n = sel.focusNode;
      var el = n && (n.nodeType === 1 ? n : n.parentElement) || d.body;
      var o = { bubbles: true, cancelable: true, view: W, clientX: b.right, clientY: b.bottom, button: 0, detail: 1 };
      el.dispatchEvent(new MouseEvent('mouseup', o));
    }, 600);
  });
}
