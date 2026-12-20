/* Ferrow extension runtime for macOS: the chrome.* API of one extension in one context.
 * CFG (prepended by Rust): {id, kind: 'content'|'page'|'host'|'worker', manifest, messages, guards, lang, incognito}.
 * Transport: WebKit message handler `ferrowExt` with replies (content scripts in the extension's
 * own content world, extension pages in the page world); a worker talks through its host page.
 * Native -> JS: __ferrowExt.deliver(event). */
(function () {
  'use strict';
  const G = globalThis;
  if (G.__ferrowExt) return;
  const CFG = G.__FERROW_CFG;
  try { delete G.__FERROW_CFG; } catch (e) { G.__FERROW_CFG = undefined; }
  if (!CFG || (CFG.kind !== 'content' && CFG.kind !== 'worker' && G.location && G.location.protocol !== 'ferrow-ext:')) return;
  const ID = CFG.id, KIND = CFG.kind, BASE = 'ferrow-ext://' + ID + '/';
  const content = KIND === 'content';

  // ---------------------------------------------------------------- transport
  let raw; // (string) -> Promise<string>
  if (KIND === 'worker') {
    let seq = 0;
    const wait = new Map();
    raw = s => new Promise((res, rej) => { const q = ++seq; wait.set(q, [res, rej]); G.postMessage({ __ferrowCall: q, body: s }); });
    G.addEventListener('message', e => {
      const d = e.data;
      if (!d || typeof d !== 'object') return;
      if (d.__ferrowRet) {
        const w = wait.get(d.__ferrowRet);
        if (w) { wait.delete(d.__ferrowRet); d.ok ? w[0](d.value) : w[1](new Error(d.error)); }
        e.stopImmediatePropagation();
      } else if (d.__ferrowEvt) {
        e.stopImmediatePropagation();
        deliver(d.__ferrowEvt);
      }
    });
  } else {
    const h = G.webkit && G.webkit.messageHandlers && G.webkit.messageHandlers.ferrowExt;
    const pm = h && h.postMessage.bind(h);
    raw = s => pm ? pm(s) : Promise.reject(new Error('Ferrow extension bridge is missing'));
  }
  // Content scripts tag every call with this document's token (native side maps it to a frame id).
  const FR = content ? Math.random().toString(36).slice(2) + Date.now().toString(36) : '';
  const post = o => raw(JSON.stringify(content ? Object.assign(o, { _fr: FR }) : o)).then(r => {
    const v = typeof r === 'string' ? JSON.parse(r) : r;
    if (v && v.error) throw new Error(v.error);
    return v ? (v.undef ? undefined : v.value) : undefined;
  });
  const missing = new Set();
  const note = name => { if (!missing.has(name)) { missing.add(name); post({ t: 'missing', api: name }).catch(() => {}); } };

  // ---------------------------------------------------------------- helpers
  let lastError;
  const setLE = e => { lastError = { message: (e && e.message) || String(e) }; };
  function api(fn) {
    return function (...a) {
      let cb = null;
      if (a.length && typeof a[a.length - 1] === 'function') cb = a.pop();
      let p;
      try { p = Promise.resolve(fn.apply(null, a)); } catch (e) { p = Promise.reject(e); }
      if (!cb) return p;
      p.then(v => { try { cb(v); } catch (e) { console.error(e); } }, e => {
        setLE(e);
        try { cb(); } catch (x) { console.error(x); } finally { lastError = undefined; }
      });
    };
  }
  const EV = {};
  function makeEvent(name) {
    const list = [];
    return {
      _list: list,
      addListener(f) { if (typeof f === 'function' && !list.includes(f)) list.push(f); },
      removeListener(f) { const i = list.indexOf(f); if (i >= 0) list.splice(i, 1); },
      hasListener(f) { return list.includes(f); },
      hasListeners() { return list.length > 0; },
      addRules() { note(name + '.addRules'); }, removeRules() {}, getRules(cb) { cb && cb([]); },
    };
  }
  const ev = name => EV[name] || (EV[name] = makeEvent(name));
  function fire(name, args) {
    const e = EV[name];
    if (!e) return;
    for (const f of e._list.slice()) { try { f.apply(null, args || []); } catch (x) { console.error(x); } }
  }
  /** Namespace of no-op functions for an API Ferrow does not have; calls are reported once. */
  function stub(ns, fns, events, ret) {
    const o = {};
    for (const f of fns) o[f] = api((...a) => { note(ns + '.' + f); return ret && f in ret ? ret[f](...a) : undefined; });
    for (const e of events || []) o[e] = ev(ns + '.' + e);
    return o;
  }

  // ---------------------------------------------------------------- messaging
  function onMsg(e) {
    const ls = (EV['runtime.onMessage'] || { _list: [] })._list.slice();
    if (!ls.length) { post({ t: 'reply', rid: e.rid, kind: 'none' }).catch(() => {}); return; }
    let done = false, async = false;
    const respond = v => {
      if (done) return;
      done = true;
      post({ t: 'reply', rid: e.rid, kind: 'value', value: v === undefined ? null : v, undef: v === undefined }).catch(() => {});
    };
    for (const f of ls) {
      try {
        const r = f(e.msg, e.sender, respond);
        if (r === true) async = true;
        else if (r && typeof r.then === 'function') { async = true; r.then(v => { if (v !== undefined) respond(v); }, () => {}); }
      } catch (x) { console.error(x); }
    }
    if (!async && !done) { done = true; post({ t: 'reply', rid: e.rid, kind: 'undefined' }).catch(() => {}); }
  }
  const PORTS = new Map();
  class Port {
    constructor(id, name, sender) {
      this._id = id; this.name = name || ''; if (sender) this.sender = sender;
      this.onMessage = makeEvent('Port.onMessage'); this.onDisconnect = makeEvent('Port.onDisconnect');
      this._open = true; PORTS.set(id, this);
    }
    postMessage(m) {
      if (!this._open) throw new Error('Attempting to use a disconnected port object');
      post({ t: 'portMsg', port: this._id, msg: m === undefined ? null : m }).catch(() => {});
    }
    disconnect() {
      if (!this._open) return;
      this._open = false; PORTS.delete(this._id);
      post({ t: 'portClose', port: this._id }).catch(() => {});
    }
  }
  const newPortId = () => ID.slice(0, 4) + '-' + Date.now().toString(36) + '-' + Math.random().toString(36).slice(2);
  function connect(target, info) {
    const id = newPortId();
    const p = new Port(id, info && info.name);
    post(Object.assign({ t: 'connect', port: id, name: p.name }, target)).catch(() => {});
    return p;
  }
  function deliver(e) {
    switch (e.k) {
      case 'msg': return onMsg(e);
      case 'port-open': {
        const ls = (EV['runtime.onConnect'] || { _list: [] })._list;
        if (!ls.length) { post({ t: 'portClose', port: e.port }).catch(() => {}); return; }
        const p = new Port(e.port, e.name, e.sender);
        fire('runtime.onConnect', [p]);
        return;
      }
      case 'port-msg': {
        const p = PORTS.get(e.port);
        if (p) for (const f of p.onMessage._list.slice()) { try { f(e.msg, p); } catch (x) { console.error(x); } }
        return;
      }
      case 'port-close': {
        const p = PORTS.get(e.port);
        if (!p) return;
        p._open = false; PORTS.delete(e.port);
        if (e.error) setLE(e.error);
        for (const f of p.onDisconnect._list.slice()) { try { f(p); } catch (x) { console.error(x); } }
        lastError = undefined;
        return;
      }
      case 'event':
        if (e.name === 'storage.onChanged') {
          fire('storage.onChanged', e.args);
          fire('storage.' + e.args[1] + '.onChanged', [e.args[0]]);
        } else fire(e.name, e.args);
        return;
      case 'eval': // scripting.executeScript in an extension page is not used; kept for symmetry
        return;
    }
  }

  // ---------------------------------------------------------------- i18n
  function getMessage(name, subs) {
    if (typeof name !== 'string') return '';
    const n = name.toLowerCase();
    if (n === '@@extension_id') return ID;
    if (n === '@@ui_locale') return (navigator.language || 'en').replace('-', '_');
    if (n === '@@bidi_dir') return 'ltr';
    if (n === '@@bidi_reversed_dir') return 'rtl';
    if (n === '@@bidi_start_edge') return 'left';
    if (n === '@@bidi_end_edge') return 'right';
    const m = CFG.messages[n];
    if (!m || typeof m.message !== 'string') return '';
    if (subs !== undefined && !Array.isArray(subs)) subs = [subs];
    subs = (subs || []).map(String);
    const ph = {};
    for (const [k, v] of Object.entries(m.placeholders || {})) ph[k.toLowerCase()] = v && v.content != null ? String(v.content) : '';
    let s = m.message.replace(/\$([a-zA-Z0-9_@]+)\$/g, (x, k) => (k.toLowerCase() in ph ? ph[k.toLowerCase()] : x));
    s = s.replace(/\$(\$|\d)/g, (x, d) => (d === '$' ? '$' : (subs[+d - 1] !== undefined ? subs[+d - 1] : '')));
    return s;
  }

  // ---------------------------------------------------------------- chrome object
  const getURL = p => BASE + String(p || '').replace(/^\.?\//, '');
  const manifest = CFG.manifest;
  const isExtId = s => typeof s === 'string' && /^[a-p]{32}$/.test(s);
  const runtime = {
    id: ID,
    get lastError() { return lastError; },
    getURL,
    getManifest: () => JSON.parse(JSON.stringify(manifest)),
    sendMessage: api((...a) => {
      if (a.length >= 2 && (isExtId(a[0]) || a[0] == null)) a.shift();
      if (a.length >= 2 && a[a.length - 1] && typeof a[a.length - 1] === 'object' && !Array.isArray(a[a.length - 1]) && a.length > 1 && ('includeTlsChannelId' in a[a.length - 1] || 'documentId' in a[a.length - 1])) a.pop();
      return post({ t: 'send', msg: a[0] === undefined ? null : a[0] });
    }),
    connect: (...a) => {
      if (isExtId(a[0])) a.shift();
      return connect({}, a[0]);
    },
    onMessage: ev('runtime.onMessage'),
    onConnect: ev('runtime.onConnect'),
    onMessageExternal: ev('runtime.onMessageExternal'),
    onConnectExternal: ev('runtime.onConnectExternal'),
    onInstalled: ev('runtime.onInstalled'),
    onStartup: ev('runtime.onStartup'),
    onSuspend: ev('runtime.onSuspend'),
    onSuspendCanceled: ev('runtime.onSuspendCanceled'),
    onUpdateAvailable: ev('runtime.onUpdateAvailable'),
    onRestartRequired: ev('runtime.onRestartRequired'),
    OnInstalledReason: { INSTALL: 'install', UPDATE: 'update', CHROME_UPDATE: 'chrome_update', SHARED_MODULE_UPDATE: 'shared_module_update' },
    PlatformOs: { MAC: 'mac', WIN: 'win', ANDROID: 'android', CROS: 'cros', LINUX: 'linux', OPENBSD: 'openbsd', FUCHSIA: 'fuchsia' },
    PlatformArch: { ARM: 'arm', ARM64: 'arm64', X86_32: 'x86-32', X86_64: 'x86-64' },
    ContextType: { TAB: 'TAB', POPUP: 'POPUP', BACKGROUND: 'BACKGROUND', OFFSCREEN_DOCUMENT: 'OFFSCREEN_DOCUMENT', SIDE_PANEL: 'SIDE_PANEL' },
  };
  const storageArea = name => ({
    get: api(keys => post({ t: 'storage', op: 'get', area: name, keys: keys === undefined ? null : keys })),
    set: api(items => post({ t: 'storage', op: 'set', area: name, items: JSON.parse(JSON.stringify(items || {})) })),
    remove: api(keys => post({ t: 'storage', op: 'remove', area: name, keys })),
    clear: api(() => post({ t: 'storage', op: 'clear', area: name })),
    getBytesInUse: api(keys => post({ t: 'storage', op: 'bytes', area: name, keys: keys === undefined ? null : keys })),
    getKeys: api(() => post({ t: 'storage', op: 'keys', area: name })),
    setAccessLevel: api(() => undefined),
    onChanged: ev('storage.' + name + '.onChanged'),
    QUOTA_BYTES: name === 'sync' ? 102400 : 10485760,
    QUOTA_BYTES_PER_ITEM: 8192, MAX_ITEMS: 512, MAX_WRITE_OPERATIONS_PER_HOUR: 1800, MAX_WRITE_OPERATIONS_PER_MINUTE: 120,
  });
  const storage = { local: storageArea('local'), sync: storageArea('sync'), session: storageArea('session'), managed: storageArea('managed'), onChanged: ev('storage.onChanged') };
  const i18n = {
    getMessage,
    getUILanguage: () => navigator.language || 'en',
    getAcceptLanguages: api(() => (navigator.languages && navigator.languages.length ? Array.from(navigator.languages) : [navigator.language || 'en'])),
    detectLanguage: api(() => ({ isReliable: false, languages: [] })),
  };
  const chrome = { runtime, storage, i18n, extension: { getURL, inIncognitoContext: !!CFG.incognito, onRequest: ev('extension.onRequest'), sendRequest: api(m => runtime.sendMessage(m)) } };

  if (!content) {
    const tabsApi = {
      TAB_ID_NONE: -1, TAB_INDEX_NONE: -1, MAX_CAPTURE_VISIBLE_TAB_CALLS_PER_SECOND: 2,
      query: api(q => post({ t: 'tabs', op: 'query', q: q || {} })),
      get: api(id => post({ t: 'tabs', op: 'get', id })),
      getCurrent: api(() => post({ t: 'tabs', op: 'current' })),
      create: api(p => post({ t: 'tabs', op: 'create', p: p || {} })),
      update: api((...a) => { const id = typeof a[0] === 'number' ? a.shift() : null; return post({ t: 'tabs', op: 'update', id, p: a[0] || {} }); }),
      remove: api(ids => post({ t: 'tabs', op: 'remove', ids: [].concat(ids) })),
      reload: api((...a) => post({ t: 'tabs', op: 'reload', id: typeof a[0] === 'number' ? a[0] : null })),
      duplicate: api(id => post({ t: 'tabs', op: 'duplicate', id })),
      highlight: api(() => undefined), move: api(() => undefined), discard: api(() => undefined),
      goBack: api(id => post({ t: 'tabs', op: 'back', id: id == null ? null : id })),
      goForward: api(id => post({ t: 'tabs', op: 'forward', id: id == null ? null : id })),
      sendMessage: api((id, msg, opts) => post({ t: 'tabSend', tab: id, frameId: opts && typeof opts.frameId === 'number' ? opts.frameId : null, msg: msg === undefined ? null : msg })),
      connect: (id, info) => connect({ tab: id, frameId: info && typeof info.frameId === 'number' ? info.frameId : null }, info),
      detectLanguage: api(() => 'und'),
      captureVisibleTab: api(() => { note('tabs.captureVisibleTab'); throw new Error('captureVisibleTab is not available in Ferrow for Mac.'); }),
      getZoom: api(() => 1), setZoom: api(() => undefined), getZoomSettings: api(() => ({ mode: 'automatic', scope: 'per-origin', defaultZoomFactor: 1 })),
      executeScript: api((...a) => { const id = typeof a[0] === 'number' ? a.shift() : null; const d = a[0] || {}; return post({ t: 'exec', target: { tabId: id, allFrames: !!d.allFrames, frameIds: typeof d.frameId === 'number' ? [d.frameId] : null }, files: d.file ? [d.file] : null, code: d.code || null }); }),
      insertCSS: api((...a) => { const id = typeof a[0] === 'number' ? a.shift() : null; const d = a[0] || {}; return post({ t: 'css', target: { tabId: id, allFrames: !!d.allFrames }, files: d.file ? [d.file] : null, css: d.code || null }); }),
      onUpdated: ev('tabs.onUpdated'), onActivated: ev('tabs.onActivated'), onRemoved: ev('tabs.onRemoved'), onCreated: ev('tabs.onCreated'),
      onReplaced: ev('tabs.onReplaced'), onHighlighted: ev('tabs.onHighlighted'), onMoved: ev('tabs.onMoved'), onAttached: ev('tabs.onAttached'),
      onDetached: ev('tabs.onDetached'), onZoomChange: ev('tabs.onZoomChange'), onSelectionChanged: ev('tabs.onSelectionChanged'),
    };
    const win = () => ({ id: 1, focused: true, top: 0, left: 0, width: G.screen ? screen.width : 1280, height: G.screen ? screen.height : 800, incognito: false, type: 'normal', state: 'normal', alwaysOnTop: false });
    const withTabs = (w, info) => (info && info.populate ? post({ t: 'tabs', op: 'query', q: {} }).then(tabs => Object.assign(w, { tabs })) : w);
    const windows = {
      WINDOW_ID_NONE: -1, WINDOW_ID_CURRENT: -2,
      get: api((id, info) => withTabs(win(), info)),
      getCurrent: api(info => withTabs(win(), info)),
      getLastFocused: api(info => withTabs(win(), info)),
      getAll: api(info => withTabs(win(), info).then(w => [w])),
      create: api(d => { const u = d && d.url; return Promise.all([].concat(u || []).map(url => post({ t: 'tabs', op: 'create', p: { url } }))).then(tabs => Object.assign(win(), { tabs })); }),
      update: api(() => win()),
      remove: api(() => { note('windows.remove'); }),
      onCreated: ev('windows.onCreated'), onRemoved: ev('windows.onRemoved'), onFocusChanged: ev('windows.onFocusChanged'), onBoundsChanged: ev('windows.onBoundsChanged'),
    };
    const alarms = {
      create: api((...a) => { const name = typeof a[0] === 'string' ? a.shift() : ''; return post({ t: 'alarm', op: 'create', name, info: a[0] || {} }); }),
      get: api(name => post({ t: 'alarm', op: 'get', name: name || '' })),
      getAll: api(() => post({ t: 'alarm', op: 'all' })),
      clear: api(name => post({ t: 'alarm', op: 'clear', name: name || '' })),
      clearAll: api(() => post({ t: 'alarm', op: 'clearAll' })),
      onAlarm: ev('alarms.onAlarm'),
    };
    const action = {
      setBadgeText: api(d => post({ t: 'action', op: 'badge', text: (d && d.text) || '', tab: d && d.tabId })),
      getBadgeText: api(() => post({ t: 'action', op: 'getBadge' })),
      setBadgeBackgroundColor: api(() => undefined), getBadgeBackgroundColor: api(() => [0, 0, 0, 0]),
      setBadgeTextColor: api(() => undefined), getBadgeTextColor: api(() => [255, 255, 255, 255]),
      setIcon: api(() => undefined),
      setTitle: api(d => post({ t: 'action', op: 'title', title: (d && d.title) || '' })),
      getTitle: api(() => post({ t: 'action', op: 'getTitle' })),
      setPopup: api(d => post({ t: 'action', op: 'popup', popup: (d && d.popup) || '' })),
      getPopup: api(() => post({ t: 'action', op: 'getPopup' })),
      enable: api(() => undefined), disable: api(() => undefined), isEnabled: api(() => true),
      openPopup: api(() => post({ t: 'action', op: 'open' })),
      getUserSettings: api(() => ({ isOnToolbar: true })),
      onClicked: ev('action.onClicked'), onUserSettingsChanged: ev('action.onUserSettingsChanged'),
    };
    const scripting = {
      executeScript: api(inj => post({ t: 'exec', target: inj.target || {}, files: inj.files || null, func: inj.func ? String(inj.func) : (inj.function ? String(inj.function) : null), args: inj.args || [], world: inj.world || 'ISOLATED' })),
      insertCSS: api(inj => post({ t: 'css', target: inj.target || {}, files: inj.files || null, css: inj.css || null })),
      removeCSS: api(() => undefined),
      registerContentScripts: api(scripts => post({ t: 'regCS', op: 'register', scripts: scripts || [] })),
      getRegisteredContentScripts: api(f => post({ t: 'regCS', op: 'get', ids: (f && f.ids) || null })),
      unregisterContentScripts: api(f => post({ t: 'regCS', op: 'unregister', ids: (f && f.ids) || null })),
      updateContentScripts: api(scripts => post({ t: 'regCS', op: 'update', scripts: scripts || [] })),
      ExecutionWorld: { ISOLATED: 'ISOLATED', MAIN: 'MAIN' },
    };
    const dnr = {
      getEnabledRulesets: api(() => post({ t: 'dnr', op: 'enabled' })),
      updateEnabledRulesets: api(() => { note('declarativeNetRequest.updateEnabledRulesets'); }),
      getDynamicRules: api(() => []), getSessionRules: api(() => []),
      updateDynamicRules: api(() => { note('declarativeNetRequest.updateDynamicRules'); }),
      updateSessionRules: api(() => { note('declarativeNetRequest.updateSessionRules'); }),
      getAvailableStaticRuleCount: api(() => 30000), isRegexSupported: api(() => ({ isSupported: true })),
      getMatchedRules: api(() => ({ rulesMatchedInfo: [] })), setExtensionActionOptions: api(() => undefined),
      testMatchOutcome: api(() => ({ matchedRules: [] })), updateStaticRules: api(() => undefined), getDisabledRuleIds: api(() => []),
      MAX_NUMBER_OF_REGEX_RULES: 1000, MAX_NUMBER_OF_DYNAMIC_RULES: 30000, MAX_NUMBER_OF_SESSION_RULES: 5000,
      MAX_NUMBER_OF_ENABLED_STATIC_RULESETS: 50, MAX_NUMBER_OF_STATIC_RULESETS: 100, GUARANTEED_MINIMUM_STATIC_RULES: 30000,
      onRuleMatchedDebug: ev('declarativeNetRequest.onRuleMatchedDebug'),
    };
    const declared = new Set([].concat(manifest.permissions || [], manifest.host_permissions || []));
    const permissions = {
      contains: api(p => [].concat((p && p.permissions) || [], (p && p.origins) || []).every(x => declared.has(x) || declared.has('<all_urls>') || declared.has('*://*/*'))),
      getAll: api(() => ({ permissions: manifest.permissions || [], origins: manifest.host_permissions || [] })),
      request: api(() => { note('permissions.request'); return false; }),
      remove: api(() => false),
      addHostAccessRequest: api(() => undefined), removeHostAccessRequest: api(() => undefined),
      onAdded: ev('permissions.onAdded'), onRemoved: ev('permissions.onRemoved'),
    };
    Object.assign(runtime, {
      getPlatformInfo: api(() => ({ os: 'mac', arch: /arm|aarch/i.test(navigator.userAgent) ? 'arm' : 'x86-64', nacl_arch: 'x86-64' })),
      getBackgroundPage: api(() => { note('runtime.getBackgroundPage'); return null; }),
      openOptionsPage: api(() => post({ t: 'options' })),
      setUninstallURL: api(() => undefined),
      reload: () => { post({ t: 'reload' }).catch(() => {}); },
      requestUpdateCheck: api(() => ({ status: 'no_update' })),
      restart: () => {}, restartAfterDelay: api(() => undefined),
      getContexts: api(() => []),
      getPackageDirectoryEntry: api(() => { note('runtime.getPackageDirectoryEntry'); return null; }),
    });
    chrome.extension.getBackgroundPage = () => null;
    chrome.extension.getViews = () => [G];
    chrome.extension.isAllowedFileSchemeAccess = api(() => false);
    chrome.extension.isAllowedIncognitoAccess = api(() => false);
    chrome.extension.setUpdateUrlData = () => {};
    Object.assign(chrome, {
      tabs: tabsApi, windows, alarms, scripting, permissions, declarativeNetRequest: dnr,
      contextMenus: stub('contextMenus', ['create', 'update', 'remove', 'removeAll'], ['onClicked'], { create: () => Math.floor(Math.random() * 1e9) }),
      commands: stub('commands', ['getAll'], ['onCommand'], { getAll: () => [] }),
      notifications: stub('notifications', ['create', 'update', 'clear', 'getAll', 'getPermissionLevel'], ['onClicked', 'onClosed', 'onButtonClicked', 'onShowSettings'], { create: id => (typeof id === 'string' ? id : String(Date.now())), getAll: () => ({}), getPermissionLevel: () => 'denied', clear: () => false }),
      fontSettings: stub('fontSettings', ['getFontList', 'getFont', 'setFont', 'clearFont', 'getDefaultFontSize', 'getDefaultFixedFontSize', 'getMinimumFontSize'], ['onFontChanged'], { getFontList: () => [], getFont: () => ({ fontId: '', levelOfControl: 'not_controllable' }), getDefaultFontSize: () => ({ pixelSize: 16 }), getDefaultFixedFontSize: () => ({ pixelSize: 13 }), getMinimumFontSize: () => ({ pixelSize: 0 }) }),
      offscreen: stub('offscreen', ['createDocument', 'closeDocument', 'hasDocument'], [], { createDocument: () => { throw new Error('Offscreen documents are not available in Ferrow for Mac.'); }, hasDocument: () => false }),
      identity: stub('identity', ['getAuthToken', 'launchWebAuthFlow', 'getProfileUserInfo', 'removeCachedAuthToken', 'clearAllCachedAuthTokens'], ['onSignInChanged'], { getRedirectURL: () => '', getAuthToken: () => { throw new Error('Sign-in is not available in Ferrow for Mac.'); }, launchWebAuthFlow: () => { throw new Error('Sign-in is not available in Ferrow for Mac.'); }, getProfileUserInfo: () => ({ email: '', id: '' }) }),
      webNavigation: stub('webNavigation', ['getFrame', 'getAllFrames'], ['onBeforeNavigate', 'onCommitted', 'onCompleted', 'onDOMContentLoaded', 'onErrorOccurred', 'onHistoryStateUpdated', 'onReferenceFragmentUpdated', 'onCreatedNavigationTarget', 'onTabReplaced'], { getAllFrames: () => [] }),
      webRequest: stub('webRequest', ['handlerBehaviorChanged'], ['onBeforeRequest', 'onBeforeSendHeaders', 'onSendHeaders', 'onHeadersReceived', 'onAuthRequired', 'onResponseStarted', 'onBeforeRedirect', 'onCompleted', 'onErrorOccurred']),
      sidePanel: stub('sidePanel', ['setOptions', 'setPanelBehavior', 'open', 'getOptions', 'getPanelBehavior'], []),
      management: stub('management', ['getSelf', 'getAll', 'get'], ['onEnabled', 'onDisabled', 'onInstalled', 'onUninstalled'], { getSelf: () => ({ id: ID, name: manifest.name, version: manifest.version, enabled: true, installType: 'normal', type: 'extension', mayDisable: true }), getAll: () => [] }),
      downloads: stub('downloads', ['download', 'search', 'open', 'show', 'cancel', 'erase'], ['onCreated', 'onChanged', 'onErased'], { search: () => [] }),
      history: stub('history', ['search', 'addUrl', 'deleteUrl', 'getVisits'], ['onVisited', 'onVisitRemoved'], { search: () => [], getVisits: () => [] }),
      bookmarks: stub('bookmarks', ['get', 'getTree', 'search', 'create', 'remove', 'update', 'getChildren', 'getRecent'], ['onCreated', 'onRemoved', 'onChanged', 'onMoved'], { getTree: () => [], search: () => [], get: () => [], getChildren: () => [], getRecent: () => [] }),
      cookies: stub('cookies', ['get', 'getAll', 'set', 'remove', 'getAllCookieStores'], ['onChanged'], { get: () => null, getAll: () => [], getAllCookieStores: () => [] }),
      tts: stub('tts', ['speak', 'stop', 'getVoices', 'isSpeaking'], ['onEvent'], { getVoices: () => [], isSpeaking: () => false }),
      idle: stub('idle', ['queryState', 'setDetectionInterval', 'getAutoLockDelay'], ['onStateChanged'], { queryState: () => 'active' }),
      dom: { openOrClosedShadowRoot: el => (el && el.shadowRoot) || null },
    });
    chrome.browserAction = action;
    chrome.pageAction = action;
    if (manifest.manifest_version >= 3) chrome.action = action;
    // Cross-origin fetch from extension pages: Ferrow fetches natively for the extension's host
    // permissions; other hosts get CORS like Chrome (Origin chrome-extension://<id>).
    const nf = G.fetch && G.fetch.bind(G);
    if (nf) {
      const b64 = bytes => { let s = ''; for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000)); return btoa(s); };
      const unb64 = s => { const b = atob(s || ''); const u = new Uint8Array(b.length); for (let i = 0; i < b.length; i++) u[i] = b.charCodeAt(i); return u; };
      G.fetch = async function (input, init) {
        let req;
        try { req = new Request(input, init); } catch (e) { return nf(input, init); }
        const u = new URL(req.url, G.location && G.location.href);
        if (u.protocol !== 'http:' && u.protocol !== 'https:') return nf(input, init);
        const headers = {};
        req.headers.forEach((v, k) => { headers[k] = v; });
        const body = req.method === 'GET' || req.method === 'HEAD' ? null : b64(new Uint8Array(await req.arrayBuffer()));
        let r;
        try { r = await post({ t: 'fetch', url: u.href, method: req.method, headers, body }); } catch (e) { throw new TypeError('Failed to fetch'); }
        const nobody = [101, 204, 205, 304].includes(r.status) || req.method === 'HEAD';
        const resp = new Response(nobody ? null : unb64(r.body), { status: r.status, statusText: r.statusText || '', headers: r.headers });
        try { Object.defineProperty(resp, 'url', { value: r.url }); Object.defineProperty(resp, 'redirected', { value: r.url !== u.href }); } catch (e) {}
        return resp;
      };
    }
  }

  G.chrome = Object.assign(G.chrome && typeof G.chrome === 'object' ? G.chrome : {}, chrome);

  // ---------------------------------------------------------------- context specifics
  const ext = { deliver };
  if (content) {
    let hello = false;
    const re = new Map();
    const R = s => { let r = re.get(s); if (!r) { r = new RegExp(s); re.set(s, r); } return r; };
    ext.go = i => {
      const g = CFG.guards[i];
      if (!g) return false;
      let href = String(G.location && location.href);
      if (/^(about:|data:|blob:|javascript:)/.test(href)) {
        if (!g.blank) return false;
        try { href = G.parent !== G ? String(parent.location.href) : href; } catch (e) { return false; }
      }
      const t = list => list.some(s => R(s).test(href));
      const ok = (g.h == null || t(g.h)) && t(g.m) && !t(g.x) && (!g.ig.length || t(g.ig)) && !t(g.xg);
      if (ok && !hello) { hello = true; post({ t: 'hello', url: href }).catch(() => {}); }
      return ok;
    };
    ext.css = text => {
      const add = () => {
        const root = document.documentElement;
        if (!root) return false;
        const s = document.createElement('style');
        s.textContent = text;
        s.setAttribute('data-ferrow-ext', ID);
        (document.head || root).appendChild(s);
        return true;
      };
      if (!add()) {
        const mo = new MutationObserver(() => { if (add()) mo.disconnect(); });
        mo.observe(document, { childList: true, subtree: true });
      }
    };
  } else if (KIND === 'host') {
    // Hidden background page: runs the MV3 service worker as a dedicated worker and relays.
    const w = new Worker(BASE + CFG.sw + '?__ferrow_sw', CFG.module ? { type: 'module' } : undefined);
    w.onmessage = e => {
      const d = e.data;
      if (!d || !d.__ferrowCall) return;
      raw(d.body).then(v => w.postMessage({ __ferrowRet: d.__ferrowCall, ok: true, value: v }), err => w.postMessage({ __ferrowRet: d.__ferrowCall, ok: false, error: String((err && err.message) || err) }));
    };
    w.onerror = e => { console.error('Ferrow: background worker error', e.message); post({ t: 'bgError', message: String(e.message || 'error') }).catch(() => {}); };
    ext.deliver = evt => w.postMessage({ __ferrowEvt: evt });
  }
  if (KIND === 'worker') {
    // Service-worker globals a dedicated worker lacks.
    if (!G.registration) G.registration = { scope: BASE, active: null, showNotification: () => Promise.resolve(), unregister: () => Promise.resolve(true), addEventListener() {} };
    if (!G.skipWaiting) G.skipWaiting = () => Promise.resolve();
    if (!G.clients) G.clients = { claim: () => Promise.resolve(), matchAll: () => Promise.resolve([]), get: () => Promise.resolve(undefined), openWindow: url => post({ t: 'tabs', op: 'create', p: { url } }) };
  }
  if (KIND === 'page' || KIND === 'worker') {
    // Background page / worker is up: native side sends onInstalled / onStartup and queued messages.
    setTimeout(() => { post({ t: 'ready' }).catch(() => {}); }, 0);
    if (KIND === 'page' && CFG.popup && G.document) {
      // Popup windows follow their content size (Chrome: 25x25 up to 800x600).
      const report = () => {
        const d = document.documentElement, b = document.body;
        if (!d) return;
        // Preferred width like Chrome (shrink to fit), not the window's current width.
        const old = d.style.width;
        d.style.width = 'max-content';
        const w = Math.ceil(d.getBoundingClientRect().width);
        d.style.width = old;
        const h = Math.max(d.scrollHeight, b ? b.scrollHeight : 0);
        post({ t: 'size', w, h }).catch(() => {});
      };
      G.addEventListener('load', () => { report(); setTimeout(report, 150); setTimeout(report, 600); });
      if (G.ResizeObserver) G.addEventListener('DOMContentLoaded', () => { try { new ResizeObserver(report).observe(document.documentElement); } catch (e) {} });
      G.close = () => { post({ t: 'closePopup' }).catch(() => {}); };
    }
  }
  Object.defineProperty(G, '__ferrowExt', { value: ext, configurable: false, enumerable: false, writable: false });
})();
