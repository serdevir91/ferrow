// Ferrow PDF viewer and editor: pdf.js (Apache-2.0) with Ferrow's own interface, on the desktop and on Android.
// Desktop: page `ferrow://pdf/<token>/v/<name>` (desktop/src/pdf.rs). Android: PdfActivity, https://ferrow.pdf/.
// Editing = text, highlights, drawings, pictures, signatures, form fields, and whole pages (turn, move, delete, add,
// extract). Text that is already in the document cannot be rewritten.
const $ = id => document.getElementById(id);
const Q = new URLSearchParams(location.search);
const asset = p => new URL(p, import.meta.url).href;
const phone = matchMedia("(max-width:719px)");
const el = (tag, props = {}, ...kids) => { const e = Object.assign(document.createElement(tag), props); e.append(...kids); return e; };

// ---------------------------------------------------------------- the app around the page

/** What the app gives the page: `doc` (address of the bytes) and the calls below. `save` answers {ok, name, error}. */
const INFO = window.FERROW_PDF || {};
const waiting = [];
window.ferrowPdfDone = r => waiting.shift()?.(r);
const answer = () => new Promise(done => waiting.push(done));
function desktopApp() {
  const root = location.pathname.split("/v/")[0];
  const send = (k, data = "") => window.ipc.postMessage(JSON.stringify({ t: "pdf", k, data: String(data) }));
  return {
    doc: root + "/doc", name: INFO.name, file: !!INFO.file, canSave: true,
    async save(bytes, how, name) {
      const r = await fetch(root + "/stash", { method: "POST", body: bytes });
      if (!r.ok) return { ok: false, error: "Ferrow could not take the file." };
      const a = answer();
      send(how, name);
      return a;
    },
    open: url => send("open", url), print: () => send("print"), dirty: on => send("dirty", on ? "1" : ""), folder: () => send("folder"),
  };
}
function androidApp() {
  const A = window.FerrowPdf;
  for (const [k, v] of [["accent", "--accent"], ["bar", "--card"], ["bg", "--bg"], ["on", "--on-accent"]]) if (Q.get(k)) document.documentElement.style.setProperty(v, Q.get(k));
  document.documentElement.className = Q.get("light") === "1" ? "light" : "dark";
  INFO.private = Q.get("private") === "1";
  // The bridge takes text only: base64 in parts.
  const send = bytes => { A.begin(); for (let i = 0; i < bytes.length; i += 393216) A.part(base64(bytes.subarray(i, i + 393216))); };
  return {
    doc: asset("doc"), name: Q.get("name"), file: Q.get("file") === "1", canSave: true,
    async save(bytes, how, name) {
      send(bytes);
      const a = answer();
      A.save(how, name);
      return a;
    },
    // Android prints the document itself.
    printFile(bytes) { send(bytes); A.print(fileName); },
    open: url => A.open(url), dirty() {}, close: () => A.close(), download: A.canDownload() ? () => A.download() : null,
  };
}
function base64(b) {
  let s = "";
  for (let i = 0; i < b.length; i += 32768) s += String.fromCharCode.apply(null, b.subarray(i, i + 32768));
  return btoa(s);
}
const app = window.FerrowPdf ? androidApp() : desktopApp();
let fileName = app.name || "document.pdf";

// ---------------------------------------------------------------- small interface parts

const I = {
  back: "M20 11H7.83l5.59-5.59L12 4l-8 8 8 8 1.41-1.41L7.83 13H20v-2z",
  side: "M3 5v14h18V5H3zm5 12H5V7h3v10zm11 0h-9V7h9v10z",
  plus: "M19 13h-6v6h-2v-6H5v-2h6V5h2v6h6v2z", minus: "M19 13H5v-2h14v2z",
  undo: "M12.5 8c-2.65 0-5.05.99-6.9 2.6L2 7v9h9l-3.62-3.62c1.39-1.16 3.16-1.88 5.12-1.88 3.54 0 6.55 2.31 7.6 5.5l2.37-.78C21.08 11.03 17.15 8 12.5 8z",
  redo: "M18.4 10.6C16.55 8.99 14.15 8 11.5 8c-4.65 0-8.58 3.03-9.96 7.22L3.9 16c1.05-3.19 4.05-5.5 7.6-5.5 1.95 0 3.73.72 5.12 1.88L13 16h9V7l-3.6 3.6z",
  search: "M15.5 14h-.79l-.28-.27A6.47 6.47 0 0 0 16 9.5 6.5 6.5 0 1 0 9.5 16c1.61 0 3.09-.59 4.23-1.57l.27.28v.79l5 4.99L20.49 19l-4.99-5zm-6 0C7.01 14 5 11.99 5 9.5S7.01 5 9.5 5 14 7.01 14 9.5 11.99 14 9.5 14z",
  print: "M19 8H5c-1.66 0-3 1.34-3 3v6h4v4h12v-4h4v-6c0-1.66-1.34-3-3-3zm-3 11H8v-5h8v5zm3-7c-.55 0-1-.45-1-1s.45-1 1-1 1 .45 1 1-.45 1-1 1zm-1-9H6v4h12V3z",
  more: "M12 8c1.1 0 2-.9 2-2s-.9-2-2-2-2 .9-2 2 .9 2 2 2zm0 2c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2zm0 6c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2z",
  up: "M7.41 15.41 12 10.83l4.59 4.58L18 14l-6-6-6 6z", down: "M7.41 8.59 12 13.17l4.59-4.58L18 10l-6 6-6-6z",
  x: "M19 6.41 17.59 5 12 10.59 6.41 5 5 6.41 10.59 12 5 17.59 6.41 19 12 13.41 17.59 19 19 17.59 13.41 12z",
  rotl: "M7.11 8.53 5.7 7.11C4.8 8.27 4.24 9.61 4.07 11h2.02c.14-.87.49-1.72 1.02-2.47zM6.09 13H4.07c.17 1.39.72 2.73 1.62 3.89l1.41-1.42c-.52-.75-.87-1.59-1.01-2.47zm1.01 5.32c1.16.9 2.51 1.44 3.9 1.61V17.9c-.87-.15-1.71-.49-2.46-1.03L7.1 18.32zM13 4.07V1L8.45 5.55 13 10V6.09c2.84.48 5 2.94 5 5.91s-2.16 5.43-5 5.91v2.02c3.95-.49 7-3.85 7-7.93s-3.05-7.44-7-7.93z",
  rotr: "M15.55 5.55 11 1v3.07C7.06 4.56 4 7.92 4 12s3.05 7.44 7 7.93v-2.02c-2.84-.48-5-2.94-5-5.91s2.16-5.43 5-5.91V10l4.55-4.45zM19.93 11c-.17-1.39-.72-2.73-1.62-3.89l-1.42 1.42c.54.75.88 1.6 1.02 2.47h2.02zM13 17.9v2.02c1.39-.17 2.74-.71 3.9-1.61l-1.44-1.44c-.75.54-1.59.89-2.46 1.03zm3.89-2.42 1.42 1.41c.9-1.16 1.45-2.5 1.62-3.89h-2.02c-.14.87-.48 1.72-1.02 2.48z",
  extract: "M14 2H6c-1.1 0-2 .9-2 2v16c0 1.1.9 2 2 2h7v-2H6V4h7v5h5v3h2V8l-6-6zm4 12-1.4 1.4 1.6 1.6H13v2h5.2l-1.6 1.6L18 22l4-4-4-4z",
  add: "M14 2H6c-1.1 0-2 .9-2 2v16c0 1.1.9 2 2 2h12c1.1 0 2-.9 2-2V8l-6-6zm2 13h-3v3h-2v-3H8v-2h3v-3h2v3h3v2zm-3-6V3.5L18.5 9H13z",
  del: "M6 19c0 1.1.9 2 2 2h8c1.1 0 2-.9 2-2V7H6v12zM19 4h-3.5l-1-1h-5l-1 1H5v2h14V4z",
  text: "M5 4v3h5.5v12h3V7H19V4H5z",
  mark: "m6 14 3 3v5h6v-5l3-3V9H6v5zm5-12h2v3h-2V2zM3.5 5.88l1.41-1.41 2.12 2.12L5.62 8 3.5 5.88zm13.46.71 2.12-2.12 1.41 1.41L18.38 8l-1.42-1.41z",
  draw: "M3 17.25V21h3.75L17.81 9.94l-3.75-3.75L3 17.25zM20.71 7.04a1 1 0 0 0 0-1.41l-2.34-2.34a1 1 0 0 0-1.41 0l-1.83 1.83 3.75 3.75 1.83-1.83z",
  image: "M21 19V5c0-1.1-.9-2-2-2H5c-1.1 0-2 .9-2 2v14c0 1.1.9 2 2 2h14c1.1 0 2-.9 2-2zM8.5 13.5l2.5 3.01L14.5 12l4.5 6H5l3.5-4.5z",
  sign: "M3 20h18v1.6H3zM4.6 17.4c-1 0-1.7-.7-1.7-1.8 0-2.6 4.6-4.9 6.3-7.9.5-.9.7-1.9.2-2.2-.8-.4-2.4 1.6-2.9 4.6-.5 3.2.6 6 2.6 6 2.2 0 3.5-3.6 4.6-3.6.9 0 .3 2.6 1.7 2.6 1 0 1.5-.9 2.3-.9.9 0 1 .9 2.6.9v1.7c-2 0-2.3-.9-2.8-.9-.6 0-1 .9-2.4.9-1.700 0-1.900-1.300-2-1.900-.8.900-2 3-4.100 3-2.400 0-3.600-1.900-4-4.200C4.900 14.700 4.500 15.100 4.500 15.500c0 .2.100.3.300.3z",
  save: "M17 3H5a2 2 0 0 0-2 2v14c0 1.1.9 2 2 2h14c1.1 0 2-.9 2-2V7l-4-4zm-5 16c-1.66 0-3-1.34-3-3s1.34-3 3-3 3 1.34 3 3-1.34 3-3 3zm3-10H5V5h10v4z",
  page: "M14 2H6c-1.1 0-2 .9-2 2v16c0 1.1.9 2 2 2h12c1.1 0 2-.9 2-2V8l-6-6zm-1 7V3.5L18.5 9H13z",
  two: "M3 4v16h8V4H3zm6 14H5V6h4v12zm4-14v16h8V4h-8zm6 14h-4V6h4v12z",
  night: "M12 3a9 9 0 1 0 9 9c0-.46-.04-.92-.1-1.36a5.39 5.39 0 0 1-4.4 2.26 5.4 5.4 0 0 1-3.140-9.800A9.100 9.100 0 0 0 12 3z",
  info: "M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20zm1 15h-2v-6h2v6zm0-8h-2V7h2v2z",
  folder: "M10 4H4c-1.100 0-2 .9-2 2v12c0 1.100.9 2 2 2h16c1.100 0 2-.9 2-2V8c0-1.100-.9-2-2-2h-8l-2-2z",
  get: "M5 20h14v-2H5v2zM19 9h-4V3H9v6H5l7 7 7-7z",
  fit: "M3 5v4h2V5h4V3H5a2 2 0 0 0-2 2zm2 10H3v4c0 1.100.9 2 2 2h4v-2H5v-4zm14 4h-4v2h4c1.100 0 2-.9 2-2v-4h-2v4zm0-16h-4v2h4v4h2V5c0-1.100-.9-2-2-2z",
  width: "M21 11H6.830l3.580-3.590L9 6l-6 6 6 6 1.410-1.410L6.830 13h10.340l-3.580 3.590L15 18l6-6-6-6-1.410 1.410L17.170 11z",
};
const icon = n => `<svg class="i" viewBox="0 0 24 24" aria-hidden="true"><path d="${I[n]}"/></svg>`;
const mac = /Mac/.test(navigator.platform);
const keys = s => mac ? s.replace("Ctrl+", "⌘").replace("Shift+", "⇧") : s;
document.querySelectorAll("[data-i]").forEach(b => { b.innerHTML = icon(b.dataset.i); b.setAttribute("aria-label", b.title); });
for (const [id, k] of [["undo", "Ctrl+Z"], ["redo", mac ? "Ctrl+Shift+Z" : "Ctrl+Y"], ["search", "Ctrl+F"], ["print", "Ctrl+P"], ["save", "Ctrl+S"]]) $(id).title += ` (${keys(k)})`;

let toastTimer = 0;
function toast(text, ms = 2600) {
  $("toast").textContent = text;
  $("toast").classList.add("show");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => $("toast").classList.remove("show"), ms);
}
function message(...kids) {
  $("msg").replaceChildren(...kids);
  $("msg").classList.toggle("on", kids.length > 0);
}
function progress(f) {
  const p = $("progress").style;
  p.opacity = f >= 1 ? "0" : "1";
  p.width = `${Math.min(100, f * 100)}%`;
}
/** A dialog; resolves with the value of the pressed button, "" when it was dismissed. */
function dialog(build) {
  const d = $("dlg");
  return new Promise(done => {
    d.replaceChildren();
    build(d, v => d.close(v));
    d.returnValue = "";
    d.onclose = () => { d.replaceChildren(); done(d.returnValue); };
    d.showModal();
  });
}
const question = (title, text, yes, no = "Cancel") => dialog((d, end) => d.append(el("h2", { textContent: title }), el("div", { textContent: text }),
  el("div", { className: "row" }, el("button", { className: "btn ghost", textContent: no, onclick: () => end("") }), el("button", { className: "btn", textContent: yes, onclick: () => end("yes") }))));
const store = {
  get(k, or) { try { return JSON.parse(localStorage.getItem(k)) ?? or; } catch { return or; } },
  set(k, v) { try { localStorage.setItem(k, JSON.stringify(v)); return true; } catch { return false; } },
};

// ---------------------------------------------------------------- pdf.js

const P = await import("./pdfjs/pdf.min.mjs");
globalThis.pdfjsLib = P;
const V = await import("./pdfjs/pdf_viewer.mjs");
// Started here: pdf.js itself would fall back to the page's own thread on an address that is not http.
P.GlobalWorkerOptions.workerSrc = asset("pdfjs/pdf.worker.min.mjs");
const newWorker = () => { try { return P.PDFWorker.create({ port: new Worker(P.GlobalWorkerOptions.workerSrc, { type: "module" }) }); } catch (e) { console.warn("no worker", e); } };
const T = P.AnnotationEditorType, S = P.AnnotationEditorParamsType;

const INKS = ["#1d2024", "#e11d48", "#2563eb", "#16a34a", "#f59e0b"];
const MARKS = { yellow: "#FFFF98", green: "#53FFBC", blue: "#80EBFF", pink: "#FFCBE6", red: "#FF9A9F" };
const container = $("viewerContainer");
const eventBus = new V.EventBus();
const linkService = new V.PDFLinkService({ eventBus });
const findController = new V.PDFFindController({ eventBus, linkService });
const viewer = new V.PDFViewer({
  container, viewer: $("viewer"), eventBus, linkService, findController,
  annotationMode: P.AnnotationMode.ENABLE_FORMS,
  annotationEditorMode: T.NONE,
  annotationEditorHighlightColors: Object.entries(MARKS).map(c => c.join("=")).join(","),
  enableHighlightFloatingButton: true,
  signatureManager: { getSignature: o => (signing = signatureFor(o).catch(() => o.editor.remove())), loadSignatures() {}, renderEditButton: async () => el("span", { hidden: true }), destroy() {} },
  imageResourcesPath: asset("pdfjs/images/"),
  // Sharp pages on phone screens without running out of memory.
  maxCanvasPixels: 16777216,
});
linkService.setViewer(viewer);

let pdf = null, worker = null, password, signing;
/** Pages were changed since the last save (the annotations say so themselves). */
let pagesChanged = false, edited = false, busy = false;
/** Page changes to take back: whole documents, at most 200 MB of them. */
let back = [], forth = [];
let editorCan = { undo: false, redo: false };

/** Android WebView leaves pages half drawn above ~1x scale when pdf.js's worker uses OffscreenCanvas (tracemonkey page 2:
    everything after the figure is missing). But without it pictures and typed text are not saved: see `bytesNow`. */
const halfDrawn = !!window.FerrowPdf;
function open(source, offscreen = !halfDrawn) {
  const own = newWorker();
  const task = P.getDocument({
    ...source, password, worker: own,
    cMapUrl: asset("pdfjs/cmaps/"), cMapPacked: true,
    standardFontDataUrl: asset("pdfjs/standard_fonts/"), wasmUrl: asset("pdfjs/wasm/"), iccUrl: asset("pdfjs/iccs/"),
    disableRange: true, isEvalSupported: false, enableXfa: true,
    isOffscreenCanvasSupported: offscreen,
  });
  task.onPassword = (update, reason) => {
    const pw = el("input", { type: "password", placeholder: "Password", autocomplete: "off" });
    const go = () => { message(); password = pw.value; update(pw.value); };
    pw.onkeydown = e => { if (e.key === "Enter") go(); };
    message(el("b", { textContent: reason === P.PasswordResponses.INCORRECT_PASSWORD ? "Wrong password. Try again." : "This PDF is protected with a password." }), pw, el("button", { className: "btn", textContent: "Open", onclick: go }));
    pw.focus();
  };
  return { task, done: task.promise.then(doc => ({ doc, own })) };
}

/** Puts a document into the viewer. `at` = {page, scale, top}: where to stand. */
async function show({ doc, own }, at) {
  const old = pdf, oldWorker = worker;
  pdf = doc;
  worker = own;
  const storage = doc.annotationStorage;
  // Also called when a tool only gets ready to edit the marks that are there: those look the same as before.
  storage.onSetModified = compareMarks;
  savedMarks = "";
  const ready = new Promise(done => eventBus.on("pagesinit", done, { once: true }));
  viewer.setDocument(doc);
  linkService.setDocument(doc, null);
  await ready;
  viewer.currentScaleValue = at?.scale || (phone.matches ? "page-width" : "auto");
  if (at?.page > 1) viewer.currentPageNumber = Math.min(at.page, doc.numPages);
  if (at?.top !== undefined) container.scrollTop = at.top;
  if (old) close(old, oldWorker);
  $("pages").textContent = `/ ${doc.numPages}`;
  editorCan = { undo: false, redo: false };
  buildThumbs();
  buildOutline();
  pageShown();
  state();
}

/** Lines and text that pdf.js puts into the document only when the tool is put away. */
let pending = false;
const changed = () => pagesChanged || edited || (pending && (editorCan.undo || !!document.querySelector(".freeTextEditor")));
container.addEventListener("pointerup", () => setTimeout(() => { if (viewer.annotationEditorMode === T.INK) { pending = true; state(); } }));
container.addEventListener("input", e => { if (e.target.closest(".freeTextEditor")) { pending = true; state(); } });
/** What the marks looked like when they were last saved: pdf.js does not say that a saved mark was moved, recoloured or deleted. */
let savedMarks = "";
const marksNow = () => { try { return pdf?.annotationStorage.serializable.hash ?? ""; } catch { return savedMarks; } };
function checkMarks() {
  if (!pdf || busy || changed()) return;
  if (marksNow() !== savedMarks) { edited = true; state(); } else pdf.annotationStorage.resetModified();
}
const compareMarks = () => setTimeout(checkMarks, 30);
for (const e of ["pointerup", "keyup"]) addEventListener(e, () => viewer.annotationEditorMode > T.NONE && compareMarks());
let told = false;
/** Buttons and the app's "unsaved changes" flag. */
function state() {
  const on = changed();
  $("save").disabled = !on || busy || !app.canSave;
  $("undo").disabled = busy || !(editorCan.undo || back.length);
  $("redo").disabled = busy || !(editorCan.redo || forth.length);
  $("title").textContent = (on ? "• " : "") + fileName;
  document.title = fileName;
  if (told !== on) app.dirty(told = on);
}
eventBus.on("editingstateschanged", ({ details: d }) => {
  if ("hasSomethingToUndo" in d) editorCan.undo = d.hasSomethingToUndo;
  if ("hasSomethingToRedo" in d) editorCan.redo = d.hasSomethingToRedo;
  state();
  compareMarks();
});

/** The document as it looks now, edits and form fields included. */
async function bytesNow() {
  await signing; // a signature without a picture yet cannot be saved
  await settle();
  const storage = pdf.annotationStorage;
  if (!storage.size) return pdf.getData();
  if (!halfDrawn) return pdf.saveDocument();
  // The same document once more, not drawn, takes over what was changed and is saved.
  const { doc, own } = await open({ data: await pdf.getData() }, true).done;
  try {
    for (const [k, v] of storage) doc.annotationStorage.setValue(k, v);
    return await doc.saveDocument();
  } finally { close(doc, own); }
}
const close = (doc, own) => doc.loadingTask.destroy().finally(() => own?.destroy());
/** Ends a text being typed or a line being drawn, so it is part of the document. */
async function settle() {
  const mode = viewer.annotationEditorMode;
  if (mode > T.NONE) {
    const left = new Promise(done => { eventBus.on("annotationeditormodechanged", done, { once: true }); setTimeout(done, 1500); });
    viewer.annotationEditorMode = { mode: T.NONE };
    await left;
  }
  document.activeElement?.blur?.();
}
async function work(f) {
  if (busy || !pdf || $("dlg").open) return;
  busy = true;
  state();
  try { return await f(); } catch (e) { console.error(e); toast("That did not work: " + (e?.message || e), 5000); } finally { busy = false; state(); compareMarks(); }
}

// ---------------------------------------------------------------- saving

const saveAs = how => work(async () => {
  const bytes = await bytesNow();
  const r = await app.save(bytes, how, fileName);
  if (r.ok) {
    pagesChanged = edited = pending = false;
    pdf.annotationStorage.resetModified();
    savedMarks = marksNow();
    buildThumbs();
    if (r.name) fileName = r.name;
    toast(r.where ? `Saved in ${r.where}` : "Saved");
  } else if (r.error) toast(r.error, 6000);
  return r.ok;
});
const save = () => { checkMarks(); return changed() && saveAs("save"); };

// ---------------------------------------------------------------- pages: turn, move, delete, add, extract

const selected = new Set(); // page numbers
const remember = (list, bytes) => {
  list.push({ bytes, page: viewer.currentPageNumber });
  while (list.length > 1 && list.reduce((n, d) => n + d.bytes.length, 0) > 200e6) list.shift();
};
/** Makes a new document from pages of this one and shows it. `infos(n)` = pdf.js page infos; `to` = page to stand on. */
const change = (infos, to) => work(async () => {
  progress(.3);
  try {
    const at = { page: to || viewer.currentPageNumber, scale: viewer.currentScaleValue, top: to ? undefined : container.scrollTop };
    const before = await bytesNow();
    progress(.5);
    const out = await rebuilt(before, infos(pdf.numPages));
    progress(.8);
    const next = await open({ data: out.slice() }).done;
    remember(back, before);
    forth = [];
    pagesChanged = true;
    edited = false;
    if (password) toast("The saved file will have no password", 5000);
    password = undefined;
    await show(next, at);
  } finally { progress(1); }
});
/** pdf.js builds the new file from `bytes`. A second document is opened for it, so edits and form fields are in it. */
async function rebuilt(bytes, infos) {
  const { doc, own } = await open({ data: bytes.slice() }).done;
  try {
    const out = await doc.extractPages(infos);
    if (!out) throw new Error("the document could not be rebuilt");
    return out;
  } finally { close(doc, own); }
}
async function takeBack(from, to) {
  await work(async () => {
    const now = await bytesNow(), d = from.pop();
    remember(to, now);
    const next = await open({ data: d.bytes.slice() }).done;
    pagesChanged = true;
    edited = false;
    selected.clear();
    await show(next, { page: d.page, scale: viewer.currentScaleValue });
  });
}
const typing = t => t?.isContentEditable || (/^(INPUT|TEXTAREA)$/.test(t?.tagName) && !/^(range|color|checkbox)$/.test(t.type)) || t?.tagName === "SELECT";
function undo() { if (typing(document.activeElement)) document.execCommand("undo"); else if (editorCan.undo) eventBus.dispatch("editingaction", { source: null, name: "undo" }); else if (back.length) takeBack(back, forth); }
function redo() { if (typing(document.activeElement)) document.execCommand("redo"); else if (editorCan.redo) eventBus.dispatch("editingaction", { source: null, name: "redo" }); else if (forth.length) takeBack(forth, back); }

const all = n => Array.from({ length: n }, (_, i) => i);
/** The selected pages, or the one on screen (0-based, in order). */
const chosen = () => (selected.size ? [...selected] : [viewer.currentPageNumber]).map(n => n - 1).sort((a, b) => a - b);
/** `order[i]` = the old page that comes to place i. */
const arranged = (order, turn = {}) => {
  const place = new Map(order.map((from, to) => [from, to])), pages = [...order].sort((a, b) => a - b);
  // `ferrowTurn`: degrees by new page, read by the patched worker (scripts/pdfjs_patch.py).
  return [{ document: null, includePages: pages, pageIndices: pages.map(p => place.get(p)), ferrowTurn: turn }];
};
const turnPages = (pages, by) => change(n => arranged(all(n), Object.fromEntries(pages.map(p => [p, by]))));
function movePages(pages, before) {
  const n = pdf.numPages, rest = all(n).filter(p => !pages.includes(p));
  const at = rest.filter(p => p < before).length;
  const order = [...rest.slice(0, at), ...pages, ...rest.slice(at)];
  if (order.every((p, i) => p === i)) return;
  const many = selected.size > 0;
  return change(() => arranged(order), at + 1).then(() => { if (many) { selected.clear(); pages.forEach((_, i) => selected.add(at + 1 + i)); marks(); } });
}
async function deletePages(pages) {
  if (pages.length >= pdf.numPages) return toast("A document needs at least one page");
  selected.clear();
  await change(n => arranged(all(n).filter(p => !pages.includes(p))), Math.min(pages[0] + 1, pdf.numPages - pages.length));
  toast(pages.length > 1 ? `${pages.length} pages deleted` : "Page deleted");
}
const extractPages = pages => work(async () => {
  const out = await rebuilt(await bytesNow(), [{ document: null, includePages: pages }]);
  const label = pages.length > 1 ? `pages ${pages[0] + 1}-${pages.at(-1) + 1}` : `page ${pages[0] + 1}`;
  const r = await app.save(out, "export", fileName.replace(/\.pdf$/i, "") + ` (${label}).pdf`);
  if (r.ok) toast(r.where ? `Saved in ${r.where}` : "Saved as a new PDF"); else if (r.error) toast(r.error, 6000);
});
/** A PDF of plain pages: {w, h} in points, and a JPEG {w, h, bytes} that fills the page or nothing for an empty one. */
function plainPdf(pages) {
  const parts = [], at = [];
  let size = 0;
  const put = x => { const b = typeof x === "string" ? new TextEncoder().encode(x) : x; parts.push(b); size += b.length; };
  const obj = (...body) => { at.push(size); put(`${at.length} 0 obj\n`); body.forEach(put); put("\nendobj\n"); };
  put("%PDF-1.7\n%\u00ff\u00ff\n");
  obj("<</Type/Catalog/Pages 2 0 R>>");
  obj(`<</Type/Pages/Kids[${pages.map((_, i) => `${3 + i * 3} 0 R`).join(" ")}]/Count ${pages.length}>>`);
  pages.forEach(({ w, h, jpg }, i) => {
    const n = 3 + i * 3, draw = jpg ? `q ${w} 0 0 ${h} 0 0 cm /P Do Q` : "";
    obj(`<</Type/Page/Parent 2 0 R/MediaBox[0 0 ${w} ${h}]/Resources<<${jpg ? `/XObject<</P ${n + 2} 0 R>>` : ""}>>/Contents ${n + 1} 0 R>>`);
    obj(`<</Length ${draw.length}>>stream\n${draw}\nendstream`);
    if (jpg) obj(`<</Type/XObject/Subtype/Image/Width ${jpg.w}/Height ${jpg.h}/ColorSpace/DeviceRGB/BitsPerComponent 8/Filter/DCTDecode/Length ${jpg.bytes.length}>>stream\n`, jpg.bytes, "\nendstream");
    else obj("null");
  });
  const x = size;
  put(`xref\n0 ${at.length + 1}\n0000000000 65535 f \n${at.map(n => String(n).padStart(10, "0") + " 00000 n \n").join("")}trailer\n<</Size ${at.length + 1}/Root 1 0 R>>\nstartxref\n${x}\n%%EOF`);
  const out = new Uint8Array(size);
  let o = 0;
  for (const b of parts) { out.set(b, o); o += b.length; }
  return out;
}
const pickFiles = accept => new Promise(done => {
  const f = el("input", { type: "file", accept, multiple: true });
  f.onchange = () => done([...f.files]);
  f.oncancel = () => done([]);
  f.click();
});
async function addFiles(files, after) {
  const infos = [];
  for (const f of files) {
    if (f.type === "application/pdf" || /\.pdf$/i.test(f.name)) infos.push({ document: new Uint8Array(await f.arrayBuffer()), insertAfter: after });
    else if (f.type.startsWith("image/")) infos.push({ image: await createImageBitmap(f), insertAfter: after });
    else toast(`${f.name} is not a PDF or a picture`);
  }
  if (!infos.length) return;
  const n = pdf.numPages;
  await change(() => [{ document: null }, ...infos], after + 2);
  const more = pdf.numPages - n;
  toast(more > 0 ? (more > 1 ? `${more} pages added` : "1 page added") : "No page could be added");
}
async function addBlank(after) {
  const { width, height } = (await pdf.getPage(Math.max(1, after + 1))).getViewport({ scale: 1 });
  await change(() => [{ document: null }, { document: plainPdf([{ w: width.toFixed(2), h: height.toFixed(2) }]), insertAfter: after }], after + 2);
}
const actions = {
  left: () => turnPages(chosen(), 270),
  right: () => turnPages(chosen(), 90),
  up: () => { const c = chosen(); if (c[0] > 0) movePages(c, c[0] - 1); },
  down: () => { const c = chosen(); if (c.at(-1) < pdf.numPages - 1) movePages(c, c.at(-1) + 2); },
  extract: () => extractPages(chosen()),
  del: () => deletePages(chosen()),
  add: e => menu(e.currentTarget, [
    ["page", "Blank page", () => addBlank(chosen().at(-1))],
    ["add", "PDF or pictures…", async () => { const at = chosen().at(-1); addFiles(await pickFiles("application/pdf,image/png,image/jpeg,image/webp"), at); }],
  ]),
};
$("pgacts").onclick = e => { const b = e.target.closest("[data-a]"); if (b && pdf && !busy) actions[b.dataset.a]({ currentTarget: b }); };

// Small pictures of the pages, drawn when they come into view.
let thumbSeen = null, thumbJobs = Promise.resolve();
function buildThumbs() {
  for (const n of [...selected]) if (n > pdf.numPages) selected.delete(n);
  const list = $("thumbs"), top = list.scrollTop, doc = pdf;
  thumbSeen?.disconnect();
  thumbSeen = new IntersectionObserver(es => es.forEach(e => {
    if (!e.isIntersecting || e.target.dataset.drawn) return;
    e.target.dataset.drawn = 1;
    thumbJobs = thumbJobs.then(() => doc === pdf && drawThumb(doc, e.target)).catch(() => {});
  }), { root: list, rootMargin: "300px" });
  list.replaceChildren(...all(pdf.numPages).map(i => {
    const t = el("div", { className: "th", draggable: !phone.matches }, el("div", { className: "pg" }), String(i + 1));
    t.dataset.n = i + 1;
    t.setAttribute("role", "option");
    t.firstChild.style.cssText = "width:120px;height:160px";
    return t;
  }));
  if (!$("panel").hidden) for (const t of list.children) thumbSeen.observe(t);
  list.scrollTop = top;
  marks();
}
async function drawThumb(doc, t) {
  const page = await doc.getPage(+t.dataset.n), v1 = page.getViewport({ scale: 1 });
  const scale = Math.min(132 / v1.width, 176 / v1.height), dpr = Math.min(2, devicePixelRatio || 1), vp = page.getViewport({ scale: scale * dpr });
  const canvas = el("canvas", { width: Math.ceil(vp.width), height: Math.ceil(vp.height) });
  // With the marks that are not part of `doc` yet: it stays as it was opened, also after saving.
  const marked = !halfDrawn && doc.annotationStorage.size > 0 && { intent: "print", annotationMode: P.AnnotationMode.ENABLE_STORAGE, printAnnotationStorage: doc.annotationStorage.print };
  await page.render({ canvas, viewport: vp, ...marked }).promise;
  t.firstChild.style.cssText = `width:${Math.round(v1.width * scale)}px;height:${Math.round(v1.height * scale)}px`;
  t.firstChild.replaceChildren(canvas);
}
function marks() {
  for (const t of $("thumbs").children) {
    const n = +t.dataset.n;
    t.classList.toggle("cur", n === viewer.currentPageNumber);
    t.classList.toggle("sel", selected.has(n));
    t.setAttribute("aria-selected", selected.has(n));
  }
}
let lastPicked = 0;
$("thumbs").onclick = e => {
  const t = e.target.closest(".th");
  if (!t) return selected.clear(), marks();
  const n = +t.dataset.n;
  if (e.shiftKey && lastPicked) for (let i = Math.min(n, lastPicked); i <= Math.max(n, lastPicked); i++) selected.add(i);
  else if (e.ctrlKey || e.metaKey || (phone.matches && selected.size)) selected.has(n) ? selected.delete(n) : selected.add(n);
  else {
    selected.clear();
    viewer.currentPageNumber = n;
    if (phone.matches) panel(false);
  }
  lastPicked = n;
  marks();
};
// Phone: a long press starts choosing pages.
$("thumbs").oncontextmenu = e => {
  const t = e.target.closest(".th");
  if (!t) return;
  e.preventDefault();
  selected.add(lastPicked = +t.dataset.n);
  marks();
};
$("thumbs").onkeydown = e => {
  if (e.key === "Delete" || (mac && e.key === "Backspace")) { e.preventDefault(); actions.del(); }
  else if (e.key === "a" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); all(pdf.numPages).forEach(i => selected.add(i + 1)); marks(); }
  else if (e.key === "Escape" && selected.size) { e.stopPropagation(); selected.clear(); marks(); }
};
// Dragging pages to another place; files dropped here become pages.
let dragged = null;
const dropMark = (t, after) => {
  document.querySelectorAll(".th.before,.th.after").forEach(x => x.classList.remove("before", "after"));
  t?.classList.add(after ? "after" : "before");
};
$("thumbs").ondragstart = e => {
  const t = e.target.closest?.(".th");
  if (!t || busy) return e.preventDefault();
  const n = +t.dataset.n;
  dragged = selected.has(n) ? chosen() : [n - 1];
  e.dataTransfer.effectAllowed = "move";
  e.dataTransfer.setData("text/plain", "");
  setTimeout(() => dragged?.forEach(p => $("thumbs").children[p].classList.add("drag")));
};
$("thumbs").ondragover = e => {
  if (!dragged && !e.dataTransfer.types.includes("Files")) return;
  e.preventDefault();
  const t = e.target.closest(".th");
  if (t) { const r = t.getBoundingClientRect(); dropMark(t, e.clientY > r.top + r.height / 2); }
};
$("thumbs").ondrop = e => {
  e.preventDefault();
  const t = document.querySelector(".th.before,.th.after"), to = t ? +t.dataset.n - (t.classList.contains("before") ? 1 : 0) : pdf.numPages;
  const move = dragged;
  dropMark(null);
  if (move) movePages(move, to); else if (e.dataTransfer.files.length) addFiles([...e.dataTransfer.files], to - 1);
};
$("thumbs").ondragend = () => { dragged = null; dropMark(null); document.querySelectorAll(".th.drag").forEach(t => t.classList.remove("drag")); };
// A file dropped on the page itself would replace the viewer.
for (const t of ["dragover", "drop"]) addEventListener(t, e => { if (!e.defaultPrevented && e.dataTransfer?.types.includes("Files")) { e.preventDefault(); if (t === "dragover") e.dataTransfer.dropEffect = "none"; } });

async function buildOutline() {
  const doc = pdf, items = await doc.getOutline().catch(() => null);
  if (doc !== pdf) return;
  const list = l => l.map(i => {
    const b = el("button", { textContent: i.title || "…", onclick: () => { if (i.dest) linkService.goToDestination(i.dest); else if (i.url) openLink(i.url); if (phone.matches) panel(false); } });
    if (i.bold) b.style.fontWeight = 600;
    return i.items?.length ? [b, el("div", {}, ...list(i.items))] : [b];
  }).flat();
  $("outline").replaceChildren(...(items?.length ? list(items) : [el("div", { className: "none", textContent: "This document has no table of contents." })]));
}
function panel(on) {
  $("panel").hidden = !on;
  document.body.classList.toggle("side", on);
  $("side").classList.toggle("on", on);
  if (on && pdf) for (const t of $("thumbs").children) thumbSeen?.observe(t);
  if (on) $("thumbs").children[viewer.currentPageNumber - 1]?.scrollIntoView({ block: "center" });
  if (!phone.matches) store.set("panel", on);
  refit();
}
function tab(pages) {
  $("thumbs").hidden = $("pgacts").hidden = !pages;
  $("outline").hidden = pages;
  $("tpages").setAttribute("aria-selected", pages);
  $("toutline").setAttribute("aria-selected", !pages);
}
$("side").onclick = () => panel($("panel").hidden);
$("sideclose").onclick = () => panel(false);
$("tpages").onclick = () => tab(true);
$("toutline").onclick = () => tab(false);

// ---------------------------------------------------------------- tools

const pen = store.get("pen", { inkColor: INKS[2], ink: 2, textColor: INKS[0], text: 12, mark: MARKS.yellow, markSize: 12 });
const set = (type, value) => eventBus.dispatch("switchannotationeditorparams", { source: null, type, value });
const keep = (k, v) => { pen[k] = v; store.set("pen", pen); };
const colors = (list, k, type, free = true) => {
  const box = el("div", { className: "sw" });
  const mark = c => { box.querySelectorAll("button").forEach(b => b.setAttribute("aria-pressed", b.dataset.c.toLowerCase() === c.toLowerCase())); if (own) own.value = c; };
  const own = free && el("input", { type: "color", title: "Other colour", oninput: e => { keep(k, e.target.value); set(type, e.target.value); mark(e.target.value); } });
  for (const c of list) {
    const b = el("button", { title: c, onclick: () => { keep(k, c); set(type, c); mark(c); } });
    b.dataset.c = c;
    b.style.setProperty("--c", c);
    box.append(b);
  }
  if (own) box.append(own);
  mark(pen[k]);
  return box;
};
const size = (name, k, type, min, max) => {
  const out = el("output", { textContent: pen[k] });
  return el("label", {}, name, el("input", { type: "range", min, max, value: pen[k], oninput: e => { const v = e.target.valueAsNumber; out.textContent = v; keep(k, v); set(type, v); } }), out);
};
const hint = textContent => el("span", { className: "hint", textContent });
const TOOLS = [
  { id: "text", name: "Text", mode: T.FREETEXT, title: "Add text", opts: () => [colors(INKS, "textColor", S.FREETEXT_COLOR), size("Size", "text", S.FREETEXT_SIZE, 6, 72)], start: () => { set(S.FREETEXT_COLOR, pen.textColor); set(S.FREETEXT_SIZE, pen.text); } },
  { id: "mark", name: "Highlight", mode: T.HIGHLIGHT, title: "Highlight", opts: () => [colors(Object.values(MARKS), "mark", S.HIGHLIGHT_COLOR, false), size("Thickness", "markSize", S.HIGHLIGHT_THICKNESS, 8, 24)], start: () => { set(S.HIGHLIGHT_COLOR, pen.mark); set(S.HIGHLIGHT_THICKNESS, pen.markSize); } },
  { id: "draw", name: "Draw", mode: T.INK, title: "Draw", opts: () => [colors(INKS, "inkColor", S.INK_COLOR), size("Thickness", "ink", S.INK_THICKNESS, 1, 20)], start: () => { set(S.INK_COLOR, pen.inkColor); set(S.INK_THICKNESS, pen.ink); } },
  { id: "image", name: "Picture", mode: T.STAMP, title: "Add a picture", opts: () => [el("button", { className: "btn ghost", textContent: "Add another", onclick: () => set(S.CREATE) })], start: () => set(S.CREATE) },
  { id: "sign", name: "Sign", mode: T.SIGNATURE, title: "Add a signature", opts: () => [el("button", { className: "btn ghost", textContent: "Add another", onclick: () => set(S.CREATE) })], start: () => set(S.CREATE) },
];
for (const t of TOOLS) {
  const b = t.button = el("button", { className: "ib", title: t.title, innerHTML: `${icon(t.id)}<span>${t.name}</span>` });
  b.setAttribute("aria-pressed", "false");
  b.onclick = () => tool(viewer.annotationEditorMode === t.mode ? null : t, true);
  $("tools").append(b);
}
/** Picks a tool (null = reading). `fresh` = by a click on it: it starts with the last colour and size. */
async function tool(t, fresh = false) {
  if (!pdf || busy) return;
  // Files with no right to change them open without the editor.
  if (viewer.annotationEditorMode < T.NONE) return toast("This document does not allow changes");
  const mode = t ? t.mode : T.NONE;
  if (viewer.annotationEditorMode !== mode) {
    const there = new Promise(done => { eventBus.on("annotationeditormodechanged", done, { once: true }); setTimeout(done, 1500); });
    viewer.annotationEditorMode = { mode };
    await there;
  }
  if (t && fresh && viewer.annotationEditorMode === t.mode) t.start();
}
eventBus.on("annotationeditormodechanged", ({ mode }) => {
  pending = false;
  state();
  const t = TOOLS.find(x => x.mode === mode);
  for (const x of TOOLS) { x.button.classList.toggle("on", x === t); x.button.setAttribute("aria-pressed", x === t); }
  $("opts").hidden = !t;
  if (t) $("opts").replaceChildren(...t.opts());
});
// Double click on something already in the document, and the small button next to selected text.
eventBus.on("switchannotationeditormode", e => { viewer.annotationEditorMode = e; });
eventBus.on("showannotationeditorui", ({ mode }) => { const t = TOOLS.find(x => x.mode === mode); if (t) tool(t); });

// ---------------------------------------------------------------- signatures

const SVG = "http://www.w3.org/2000/svg";
const shape = (o, areContours) => {
  const s = document.createElementNS(SVG, "svg"), p = document.createElementNS(SVG, "path");
  s.setAttribute("class", "s");
  s.setAttribute("viewBox", o.viewBox);
  p.setAttribute("d", o.toSVGPath());
  p.setAttribute("class", areContours ? "fill" : "ink");
  if (!areContours) { p.setAttribute("vector-effect", "non-scaling-stroke"); p.setAttribute("stroke-width", "2"); }
  s.append(p);
  return s;
};
/** Signatures kept on this device, never in incognito (that storage ends with the window). */
const signatures = () => store.get("signatures", []);
async function signatureFor({ uiManager, editor }) {
  const old = [];
  for (const s of signatures()) {
    const d = await P.SignatureExtractor.decompressSignature(s.data).catch(() => null);
    if (d) old.push({ id: s.id, d });
  }
  const made = d => P.SignatureExtractor.processDrawnLines({ lines: { curves: d.outlines.map(points => ({ points })), thickness: d.thickness, width: d.width, height: d.height }, pageWidth: 1000, pageHeight: 1000, rotation: 0, innerMargin: 0, mustSmooth: false, areContours: d.areContours });
  let result = null;
  const ok = await dialog((d, end) => {
    d.append(el("h2", { textContent: "Signature" }));
    if (old.length) {
      const box = el("div", { className: "sigs" });
      for (const s of old) {
        const use = el("button", { className: "use", title: "Use this signature", onclick: () => { result = { again: s.d }; end("yes"); } }, shape(made(s.d).outline, s.d.areContours));
        const rm = el("button", { className: "rm", title: "Forget this signature", innerHTML: icon("x"), onclick: () => { store.set("signatures", signatures().filter(x => x.id !== s.id)); rm.parentElement.remove(); } });
        box.append(el("div", {}, use, rm));
      }
      d.append(box);
    }
    const seg = el("div", { className: "seg" }), pad = el("div", { className: "pad" });
    const add = el("button", { className: "btn", textContent: "Add", disabled: true, onclick: () => { result = { data: take() }; end("yes"); } });
    const clear = el("button", { className: "btn ghost", textContent: "Clear", onclick: () => kinds[kind]() });
    const save = el("input", { type: "checkbox", checked: INFO.private !== true });
    let take = () => null, kind = "Draw";
    const kinds = {
      Draw() {
        const s = document.createElementNS(SVG, "svg"), curves = [];
        pad.replaceChildren(el("div", { className: "line" }), el("div", { className: "ph", textContent: "Draw your signature" }), s);
        let cur = null, path = null;
        s.onpointerdown = e => {
          if (e.button || cur) return;
          s.setPointerCapture(e.pointerId);
          pad.querySelector(".ph")?.remove();
          cur = [e.offsetX, e.offsetY];
          path = document.createElementNS(SVG, "path");
          path.setAttribute("class", "ink");
          path.setAttribute("stroke-width", "3");
          s.append(path);
        };
        s.onpointermove = e => {
          if (!cur) return;
          for (const c of e.getCoalescedEvents?.() ?? [e]) if (Math.hypot(c.offsetX - cur.at(-2), c.offsetY - cur.at(-1)) > 2) cur.push(c.offsetX, c.offsetY);
          path.setAttribute("d", "M" + cur.join(" "));
        };
        s.onpointerup = s.onpointercancel = () => {
          if (cur?.length > 2) { curves.push({ points: cur }); add.disabled = false; } else path?.remove();
          cur = null;
        };
        take = () => { const r = s.getBoundingClientRect(); return editor.getDrawnSignature({ curves, width: r.width, height: r.height, thickness: 3 }); };
      },
      Type() {
        const f = el("input", { placeholder: "Your name", spellcheck: false, oninput: () => { add.disabled = !f.value.trim(); } });
        pad.replaceChildren(f);
        f.focus();
        take = () => editor.getFromText(f.value.trim(), getComputedStyle(f));
      },
      Picture() {
        const b = el("button", { className: "btn ghost", textContent: "Choose a picture…", onclick: async () => {
          const [f] = await pickFiles("image/png,image/jpeg,image/webp");
          const img = f && await uiManager.imageManager.getFromFile(f).catch(() => null), got = img && editor.getFromImage(img.bitmap);
          if (!got) return f && toast("No signature found in this picture");
          pad.replaceChildren(shape(got.outline, got.areContours));
          take = () => got;
          add.disabled = false;
        } });
        pad.replaceChildren(b);
      },
    };
    const go = k => { kind = k; add.disabled = true; [...seg.children].forEach(b => b.setAttribute("aria-pressed", b.textContent === k)); kinds[k](); };
    for (const k of Object.keys(kinds)) seg.append(el("button", { textContent: k, onclick: () => go(k) }));
    d.append(seg, pad, el("div", { className: "row" }, el("label", {}, save, "Keep for next time"), clear, el("button", { className: "btn ghost", textContent: "Cancel", onclick: () => end("") }), add));
    setTimeout(() => go("Draw"));
    d.keep = () => save.checked;
  });
  const wanted = $("dlg").keep?.();
  if (ok !== "yes" || !result) return editor.remove();
  const data = result.again ? made(result.again) : result.data;
  if (!data) { toast("That signature could not be used"); return editor.remove(); }
  if (result.data && wanted) {
    const c = await P.SignatureExtractor.compressSignature({ outlines: data.newCurves, areContours: data.areContours, thickness: data.thickness, width: data.width, height: data.height }).catch(() => null);
    if (c) store.set("signatures", [...signatures(), { id: Date.now(), data: c }].slice(-6));
  }
  editor.addSignature(data, 40, "", null);
}

// ---------------------------------------------------------------- page, zoom, view

let pillTimer = 0;
function pageShown() {
  if (!viewer.pagesCount) return;
  if (document.activeElement !== $("page")) $("page").value = viewer.currentPageNumber;
  $("pill").textContent = `${viewer.currentPageNumber} / ${viewer.pagesCount}`;
  if (phone.matches) {
    $("pill").classList.add("on");
    clearTimeout(pillTimer);
    pillTimer = setTimeout(() => $("pill").classList.remove("on"), 1400);
  }
  marks();
  if (!$("panel").hidden) $("thumbs").children[viewer.currentPageNumber - 1]?.scrollIntoView({ block: "nearest" });
}
eventBus.on("pagechanging", pageShown);
$("page").onfocus = e => e.target.select();
$("page").onchange = e => {
  const n = parseInt(e.target.value, 10);
  if (n >= 1 && n <= viewer.pagesCount) viewer.currentPageNumber = n;
  e.target.value = viewer.currentPageNumber;
};
$("page").onkeydown = e => { if (e.key === "Enter") container.focus(); };
const zoomBy = (f, origin) => viewer.updateScale({ drawingDelay: 300, scaleFactor: f, origin });
const zoomTo = v => { viewer.currentScaleValue = v; };
eventBus.on("scalechanging", ({ scale }) => { $("zoom").textContent = `${Math.round(scale * 100)}%`; });
$("zin").onclick = () => zoomBy(1.15);
$("zout").onclick = () => zoomBy(1 / 1.15);
$("zoom").onclick = e => menu(e.currentTarget, [
  ["width", "Page width", () => zoomTo("page-width"), viewer.currentScaleValue === "page-width"], ["fit", "Whole page", () => zoomTo("page-fit"), viewer.currentScaleValue === "page-fit"], null,
  ...[.5, .75, 1, 1.25, 1.5, 2, 3].map(z => ["", `${z * 100}%`, () => zoomTo(String(z))]),
]);
function refit() {
  const v = viewer.currentScaleValue;
  if (pdf && ["auto", "page-width", "page-fit"].includes(v)) viewer.currentScaleValue = v;
}
addEventListener("resize", refit);
container.addEventListener("wheel", e => {
  if (!e.ctrlKey && !e.metaKey) return;
  e.preventDefault();
  zoomBy(Math.exp(-Math.max(-60, Math.min(60, e.deltaY)) / 300), [e.clientX, e.clientY]);
}, { passive: false });
function night(on) { document.body.classList.toggle("night", on); store.set("night", on); }
night(store.get("night", false));
const spread = two => { viewer.spreadMode = two ? V.SpreadMode.ODD : V.SpreadMode.NONE; store.set("two", two); };

// Pinch to zoom around the fingers; a double tap toggles page width and 2.5x. Not while a tool is in use.
let pinch = null, lastTap = 0;
const dist = t => Math.hypot(t[0].clientX - t[1].clientX, t[0].clientY - t[1].clientY);
const mid = t => [(t[0].clientX + t[1].clientX) / 2, (t[0].clientY + t[1].clientY) / 2];
container.addEventListener("touchstart", e => { if (e.touches.length === 2) { pinch = { d: dist(e.touches) }; e.preventDefault(); } }, { passive: false });
container.addEventListener("touchmove", e => {
  if (!pinch || e.touches.length !== 2) return;
  e.preventDefault();
  const d = dist(e.touches), f = d / pinch.d;
  if (Math.abs(f - 1) < .02) return;
  pinch.d = d;
  zoomBy(f, mid(e.touches));
}, { passive: false });
container.addEventListener("touchend", e => {
  if (e.touches.length < 2) pinch = null;
  if (e.touches.length || e.changedTouches.length !== 1 || viewer.annotationEditorMode > T.NONE) return;
  const now = Date.now(), t = e.changedTouches[0];
  if (now - lastTap >= 300) return void (lastTap = now);
  lastTap = 0;
  if (["page-width", "page-fit", "auto"].includes(viewer.currentScaleValue)) zoomBy(2.5, [t.clientX, t.clientY]); else zoomTo("page-width");
});

// Links: pages inside the document scroll; web links open in a Ferrow tab.
document.addEventListener("click", e => {
  const a = e.target.closest?.("a[href]");
  if (!a) return;
  const href = a.getAttribute("href") || "";
  if (href.startsWith("#") || !/^(https?|mailto|tel):/i.test(a.href) || a.href.split("#")[0] === location.href.split("#")[0]) return;
  e.preventDefault();
  e.stopPropagation();
  openLink(a.href);
}, true);
/** On the phone a link closes the viewer. */
async function openLink(url) { if (!app.close || await keepFirst()) app.open(url); }

// ---------------------------------------------------------------- menus

let menuFrom = null;
/** Lines: [icon, text, action, checked, shortcut] or null for a line between. */
function menu(from, lines) {
  const m = $("menu"), again = !m.hidden && menuFrom === from;
  closeMenu();
  if (again) return;
  menuFrom = from;
  m.replaceChildren(...lines.filter(l => l === null || Array.isArray(l)).map(l => {
    if (!l) return el("hr");
    const b = el("button", { innerHTML: (l[0] ? icon(l[0]) : '<svg class="i"></svg>') + "<span></span>", onclick: () => { closeMenu(); l[2](); } });
    b.querySelector("span").textContent = l[1];
    b.setAttribute("role", l[3] === undefined ? "menuitem" : "menuitemcheckbox");
    if (l[3] !== undefined) b.setAttribute("aria-checked", !!l[3]);
    if (l[4] && !phone.matches) b.append(el("kbd", { textContent: keys(l[4]) }));
    return b;
  }));
  m.hidden = false;
  const r = from.getBoundingClientRect(), w = m.offsetWidth, h = m.offsetHeight;
  m.style.left = `${Math.max(8, Math.min(innerWidth - w - 8, r.left + r.width / 2 > innerWidth / 2 ? r.right - w : r.left))}px`;
  m.style.top = `${r.bottom + 6 + h > innerHeight ? Math.max(8, r.top - h - 6) : r.bottom + 6}px`;
}
function closeMenu() { $("menu").hidden = true; menuFrom = null; }
addEventListener("pointerdown", e => { if (!$("menu").hidden && !e.target.closest("#menu") && !menuFrom?.contains(e.target)) closeMenu(); }, true);
addEventListener("blur", closeMenu);
$("more").onclick = e => pdf && menu(e.currentTarget, [
  app.canSave && ["save", "Save as…", () => saveAs("saveAs"), undefined, "Ctrl+Shift+S"],
  app.download && ["get", "Download", app.download],
  ["print", "Print…", print, undefined, "Ctrl+P"],
  app.folder && app.file && ["folder", "Show in folder", app.folder], null,
  ["rotr", "Turn all pages", () => turnPages(all(pdf.numPages), 90)],
  ["add", "Add pages at the end…", async () => addFiles(await pickFiles("application/pdf,image/png,image/jpeg,image/webp"), pdf.numPages - 1)], null,
  ["two", "Two pages side by side", () => spread(viewer.spreadMode === V.SpreadMode.NONE), viewer.spreadMode !== V.SpreadMode.NONE],
  ["night", "Dark pages", () => night(!document.body.classList.contains("night")), document.body.classList.contains("night")], null,
  ["info", "Document properties", properties],
]);
async function properties() {
  const { info = {} } = await pdf.getMetadata().catch(() => ({})), { length } = await pdf.getDownloadInfo();
  const v = (await pdf.getPage(viewer.currentPageNumber)).getViewport({ scale: 1 }), mm = x => Math.round(x / 72 * 25.4);
  const day = s => { const d = P.PDFDateString.toDateObject(s); return d ? d.toLocaleString() : ""; };
  const rows = [["File", fileName], ["Title", info.Title], ["Author", info.Author], ["Subject", info.Subject], ["Created", day(info.CreationDate)], ["Changed", day(info.ModDate)], ["Made with", info.Creator || info.Producer],
    ["Size", length > 1e6 ? `${(length / 1048576).toFixed(1)} MB` : `${Math.ceil(length / 1024)} KB`], ["Pages", pdf.numPages], ["Page size", `${mm(v.width)} × ${mm(v.height)} mm`], ["PDF version", info.PDFFormatVersion]];
  dialog((d, end) => d.append(el("h2", { textContent: "Document properties" }), el("dl", {}, ...rows.filter(r => r[1]).flatMap(r => [el("dt", { textContent: r[0] }), el("dd", { textContent: r[1] })])),
    el("div", { className: "row" }, el("button", { className: "btn", textContent: "Close", onclick: () => end("") }))));
}

// ---------------------------------------------------------------- search

function find(type, previous) {
  eventBus.dispatch("find", {
    source: null, type, query: $("q").value, caseSensitive: $("case").getAttribute("aria-pressed") === "true", entireWord: $("word").getAttribute("aria-pressed") === "true",
    highlightAll: true, findPrevious: !!previous, matchDiacritics: false,
  });
}
function openFind() {
  $("findbar").hidden = false;
  const text = String(getSelection()).trim();
  if (text && text.length < 80 && !text.includes("\n")) { $("q").value = text; find("", false); }
  $("q").focus();
  $("q").select();
}
function closeFind() {
  $("findbar").hidden = true;
  $("count").textContent = "";
  eventBus.dispatch("findbarclose", { source: null });
  container.focus();
}
$("search").onclick = () => $("findbar").hidden ? openFind() : closeFind();
$("findclose").onclick = closeFind;
$("q").oninput = () => find("", false);
$("q").onkeydown = e => { if (e.key === "Enter") { e.preventDefault(); find("again", e.shiftKey); } };
$("next").onclick = () => find("again", false);
$("prev").onclick = () => find("again", true);
for (const id of ["case", "word"]) $(id).onclick = e => { e.target.setAttribute("aria-pressed", e.target.getAttribute("aria-pressed") !== "true"); find(id === "case" ? "casesensitivitychange" : "entirewordchange", false); };
function counted({ matchesCount: m }) { $("count").textContent = $("q").value ? (m?.total ? `${m.current} / ${m.total}` : "None") : ""; }
eventBus.on("updatefindmatchescount", counted);
eventBus.on("updatefindcontrolstate", counted);

// ---------------------------------------------------------------- printing: pictures of the pages

/** Android prints without drawings, texts, highlights and pictures (its PDF engine skips those marks): pages that have
 *  some go to paper as pictures, all others stay as they are. */
async function bytesForPaper() {
  const bytes = await bytesNow();
  const { doc, own } = await open({ data: bytes.slice() }).done;
  try {
    const marked = [], drawn = [], canvas = el("canvas"), scale = 200 / 72;
    for (let i = 1; i <= doc.numPages; i++) {
      const page = await doc.getPage(i);
      if (!(await page.getAnnotations({ intent: "print" })).some(a => !["Widget", "Link", "Popup"].includes(a.subtype))) continue;
      progress(i / (doc.numPages + 1));
      const one = page.getViewport({ scale: 1 }), viewport = page.getViewport({ scale: Math.min(scale, 4000 / Math.max(one.width, one.height)) });
      canvas.width = Math.floor(viewport.width);
      canvas.height = Math.floor(viewport.height);
      await page.render({ canvas, viewport, intent: "print" }).promise;
      const blob = await new Promise(done => canvas.toBlob(done, "image/jpeg", .93));
      marked.push(i - 1);
      drawn.push({ w: one.width.toFixed(2), h: one.height.toFixed(2), jpg: { w: canvas.width, h: canvas.height, bytes: new Uint8Array(await blob.arrayBuffer()) } });
    }
    progress(1);
    if (!marked.length) return bytes;
    const pictures = plainPdf(drawn), rest = all(doc.numPages).filter(p => !marked.includes(p));
    if (!rest.length) return pictures;
    return await doc.extractPages([{ document: null, includePages: rest, pageIndices: rest }, { document: pictures, pageIndices: marked }]) || bytes;
  } finally { close(doc, own); }
}
const print = () => work(async () => {
  if (app.printFile) return app.printFile(await bytesForPaper());
  await settle();
  const box = $("printbox"), n = pdf.numPages, storage = pdf.annotationStorage.print, sheet = new CSSStyleSheet();
  clearPrint();
  const first = (await pdf.getPage(1)).getViewport({ scale: 1 });
  sheet.replaceSync(`@page{size:${first.width}pt ${first.height}pt;margin:0}`);
  document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
  const canvas = el("canvas"), scale = (n > 60 ? 110 : 150) / 72;
  for (let i = 1; i <= n; i++) {
    progress(i / (n + 1));
    if (n > 8 && i % 4 === 1) toast(`Preparing page ${i} of ${n}`, 4000);
    const page = await pdf.getPage(i), viewport = page.getViewport({ scale });
    canvas.width = Math.floor(viewport.width);
    canvas.height = Math.floor(viewport.height);
    await page.render({ canvas, viewport, intent: "print", annotationMode: P.AnnotationMode.ENABLE_STORAGE, printAnnotationStorage: storage }).promise;
    const img = el("img", { src: URL.createObjectURL(await new Promise(done => canvas.toBlob(done))) });
    await img.decode();
    box.append(el("div", {}, img));
  }
  clearPrint.sheet = sheet;
  $("toast").classList.remove("show");
  progress(1);
  app.print();
});
function clearPrint() {
  for (const i of $("printbox").querySelectorAll("img")) URL.revokeObjectURL(i.src);
  $("printbox").replaceChildren();
  document.adoptedStyleSheets = document.adoptedStyleSheets.filter(s => s !== clearPrint.sheet);
}
addEventListener("afterprint", () => setTimeout(clearPrint, 500));
$("print").onclick = print;

// ---------------------------------------------------------------- keys and start

$("undo").onclick = undo;
$("redo").onclick = redo;
$("save").onclick = save;
$("close").onclick = () => window.ferrowBack() || app.close?.();
addEventListener("keydown", e => {
  const c = mac ? e.metaKey : e.ctrlKey, k = e.key.toLowerCase(), t = e.target;
  const done = f => { e.preventDefault(); e.stopImmediatePropagation(); f(); };
  if ($("dlg").open) return;
  if (c && !e.altKey) {
    if (k === "s") return done(() => e.shiftKey ? saveAs("saveAs") : save());
    if (k === "p" && !e.shiftKey) return done(print);
    if (k === "f" && !e.shiftKey) return done(openFind);
    if (k === "g") return done(() => find("again", e.shiftKey));
    if (k === "=" || k === "+") return done(() => zoomBy(1.15));
    if (k === "-") return done(() => zoomBy(1 / 1.15));
    if (k === "0") return done(() => zoomTo("auto"));
    if (typing(t)) return;
    if (k === "z") return done(e.shiftKey ? redo : undo);
    if (k === "y") return done(redo);
  } else if (e.key === "F3") done(() => find("again", e.shiftKey));
  else if (e.key === "Escape") {
    if (!$("menu").hidden) done(closeMenu);
    else if (!$("findbar").hidden) done(closeFind);
    else if (viewer.annotationEditorMode > T.NONE && !typing(t) && !document.querySelector(".selectedEditor")) done(() => tool(null));
  }
}, true);

/** What the app's own menu asks for (Mac menu bar, desktop/src/pdf.rs). */
/** The document's text for an AI agent (desktop/src/agent.rs): asked again until `ready`. Reads only as many pages as `want` characters need. */
let asText = null;
function textNow(want) {
  if (!pdf) return { ready: false };
  if (asText?.pdf !== pdf) asText = { pdf, text: "", page: 0, busy: false };
  const t = asText;
  if (!t.busy && t.page < pdf.numPages && t.text.length < want) {
    t.busy = true;
    (async () => {
      while (t.page < t.pdf.numPages && t.text.length < want) {
        const page = await t.pdf.getPage(t.page + 1), c = await page.getTextContent();
        t.text += `--- page ${++t.page} ---\n` + c.items.map(i => (i.str ?? "") + (i.hasEOL ? "\n" : "")).join("").trim() + "\n\n";
      }
    })().catch(() => { t.page = Infinity; }).finally(() => { t.busy = false; });
  }
  return { ready: !t.busy, text: t.text.slice(0, want), pages: pdf.numPages, name: INFO.name };
}

window.ferrowPdf = {
  leaving: false, print, save, text: textNow, undo, redo, find: openFind, find_next: () => find("again", false), find_prev: () => find("again", true),
  zoom_in: () => zoomBy(1.15), zoom_out: () => zoomBy(1 / 1.15), zoom_reset: () => zoomTo("auto"),
  // For tests (scripts/pdf_page_test.py).
  state: () => ({ pages: pdf?.numPages ?? 0, changed: changed(), busy, mode: viewer.annotationEditorMode, worker: !!worker }), bytes: bytesNow, turn: turnPages, move: movePages, del: deletePages, add: addFiles, blank: addBlank, viewer,
};
// Windows: the mouse's "back" button and the like. Ferrow's own buttons ask before (desktop/src/pdf.rs).
if (!app.close) addEventListener("beforeunload", e => { checkMarks(); if (changed() && !window.ferrowPdf.leaving) e.preventDefault(); });

/** Android's back key: closes what is open over the page. True when something was. */
window.ferrowBack = () => {
  if ($("dlg").open) return $("dlg").close(""), true;
  if (!$("menu").hidden) return closeMenu(), true;
  if (selected.size) return selected.clear(), marks(), true;
  if (!$("panel").hidden && phone.matches) return panel(false), true;
  if (!$("findbar").hidden) return closeFind(), true;
  if (viewer.annotationEditorMode > T.NONE) return tool(null), true;
  checkMarks();
  if (changed() && app.close) {
    keepFirst().then(ok => ok && app.close());
    return true;
  }
  return false;
};
/** Asks about changes that are not saved. Resolves to true when the document may go. */
async function keepFirst() {
  checkMarks();
  if (!changed()) return true;
  const v = await dialog((d, end) => d.append(el("h2", { textContent: "Save your changes?" }), el("div", { textContent: fileName }), el("div", { className: "row" },
      el("button", { className: "btn ghost", textContent: "Cancel", onclick: () => end("") }), el("button", { className: "btn ghost", textContent: "Discard", onclick: () => end("no") }), el("button", { className: "btn", textContent: "Save", onclick: () => end("yes") }))));
  return v === "no" || (v === "yes" && !!await save());
}

const first = open({ url: app.doc });
first.task.onProgress = ({ loaded, total }) => { if (total > 0) progress(loaded / total * .95); };
try {
  const got = await first.done;
  progress(1);
  // Where the reader was in this document, by its fingerprint.
  const id = got.doc.fingerprints[0], places = store.get("places", []), old = places.find(p => p.id === id);
  if (store.get("two", false)) viewer.spreadMode = V.SpreadMode.ODD;
  if (!phone.matches && innerWidth > 1000 && store.get("panel", got.doc.numPages > 1)) panel(true);
  await show(got, old && { page: old.page, scale: old.scale });
  container.focus();
  let t = 0;
  eventBus.on("updateviewarea", () => {
    clearTimeout(t);
    t = setTimeout(() => store.set("places", [{ id, page: viewer.currentPageNumber, scale: viewer.currentScaleValue }, ...store.get("places", []).filter(p => p.id !== id)].slice(0, 200)), 600);
  });
} catch (e) {
  progress(1);
  message(el("b", { textContent: INFO.gone ? "This file is no longer there." : "This PDF could not be opened." }), el("div", { textContent: INFO.gone ? "It was moved, renamed or deleted." : String(e?.message || e) }),
    ...(app.download ? [el("button", { className: "btn", textContent: "Download it", onclick: app.download })] : []));
}
