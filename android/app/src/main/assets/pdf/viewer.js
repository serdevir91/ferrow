// Ferrow PDF viewer: pdf.js (Apache-2.0) page viewer with text layer, links and search.
// The document comes from https://ferrow.pdf/doc (PdfActivity streams it with the page's cookies).
const $ = id => document.getElementById(id);
const Q = new URLSearchParams(location.search);
const host = window.FerrowPdf;
const abs = p => new URL(p, location.href).href;

if (Q.get("light") === "1") document.body.classList.add("light");
for (const k of ["accent", "bar", "bg"]) if (Q.get(k)) document.documentElement.style.setProperty("--" + k, Q.get(k));
const fileName = Q.get("name") || "PDF";
$("title").textContent = fileName;
if (host && host.canDownload()) $("download").style.display = "";

function message(html) {
  const m = $("msg");
  m.innerHTML = html;
  m.classList.toggle("on", !!html);
}

const pdfjsLib = await import("./pdfjs/pdf.min.mjs");
globalThis.pdfjsLib = pdfjsLib;
const V = await import("./pdfjs/pdf_viewer.mjs");
pdfjsLib.GlobalWorkerOptions.workerSrc = abs("pdfjs/pdf.worker.min.mjs");

const container = $("viewerContainer");
const eventBus = new V.EventBus();
const linkService = new V.PDFLinkService({ eventBus });
const findController = new V.PDFFindController({ eventBus, linkService });
const viewer = new V.PDFViewer({
  container,
  viewer: $("viewer"),
  eventBus,
  linkService,
  findController,
  annotationMode: pdfjsLib.AnnotationMode.ENABLE_FORMS,
  imageResourcesPath: abs("pdfjs/images/"),
  // Sharp pages on phone screens without running out of memory.
  maxCanvasPixels: 16777216,
});
linkService.setViewer(viewer);

// Links: pages inside the document scroll; web links open in a Ferrow tab.
document.addEventListener("click", e => {
  const a = e.target.closest && e.target.closest("a[href]");
  if (!a) return;
  const href = a.getAttribute("href") || "";
  if (href.startsWith("#") || !/^(https?|mailto|tel):/i.test(a.href)) return;
  e.preventDefault();
  e.stopPropagation();
  if (host) host.open(a.href);
}, true);

// Page number pill: shown while scrolling, tap to go to a page.
let pillTimer = 0;
function showPill() {
  if (!viewer.pagesCount) return;
  $("pill").textContent = `${viewer.currentPageNumber} / ${viewer.pagesCount}`;
  $("pill").classList.add("on");
  clearTimeout(pillTimer);
  pillTimer = setTimeout(() => $("pill").classList.remove("on"), 1600);
}
eventBus.on("pagechanging", showPill);
$("pill").addEventListener("click", () => {
  $("goto").classList.add("on");
  const n = $("gotoNum");
  n.max = viewer.pagesCount;
  n.value = viewer.currentPageNumber;
  n.focus();
  n.select();
});
function goPage() {
  const n = parseInt($("gotoNum").value, 10);
  if (n >= 1 && n <= viewer.pagesCount) viewer.currentPageNumber = n;
  $("goto").classList.remove("on");
  $("gotoNum").blur();
}
$("gotoGo").onclick = goPage;
$("gotoNum").addEventListener("keydown", e => { if (e.key === "Enter") goPage(); });
container.addEventListener("pointerdown", () => $("goto").classList.remove("on"));

// Fit: page width, then whole page.
let mode = "page-width";
eventBus.on("pagesinit", () => { viewer.currentScaleValue = mode; showPill(); });
$("fit").onclick = () => {
  mode = viewer.currentScaleValue === "page-width" ? "page-fit" : "page-width";
  viewer.currentScaleValue = mode;
};
window.addEventListener("resize", () => {
  if (viewer.currentScaleValue === "page-width" || viewer.currentScaleValue === "page-fit") viewer.currentScaleValue = viewer.currentScaleValue;
});

// Pinch to zoom around the fingers; double tap toggles page width and 2.5x.
let pinch = null;
const dist = t => Math.hypot(t[0].clientX - t[1].clientX, t[0].clientY - t[1].clientY);
const mid = t => [(t[0].clientX + t[1].clientX) / 2, (t[0].clientY + t[1].clientY) / 2];
container.addEventListener("touchstart", e => {
  if (e.touches.length === 2) { pinch = { d: dist(e.touches) }; e.preventDefault(); }
}, { passive: false });
container.addEventListener("touchmove", e => {
  if (!pinch || e.touches.length !== 2) return;
  e.preventDefault();
  const d = dist(e.touches);
  const f = d / pinch.d;
  if (Math.abs(f - 1) < 0.02) return;
  pinch.d = d;
  viewer.updateScale({ drawingDelay: 300, scaleFactor: f, origin: mid(e.touches) });
}, { passive: false });
container.addEventListener("touchend", e => { if (e.touches.length < 2) pinch = null; });
let lastTap = 0;
container.addEventListener("touchend", e => {
  if (e.touches.length || e.changedTouches.length !== 1) return;
  const now = Date.now();
  const t = e.changedTouches[0];
  if (now - lastTap < 300) {
    lastTap = 0;
    if (viewer.currentScaleValue === "page-width" || viewer.currentScaleValue === "page-fit") {
      viewer.updateScale({ scaleFactor: 2.5, origin: [t.clientX, t.clientY] });
    } else {
      viewer.currentScaleValue = mode;
    }
  } else lastTap = now;
});

// Search.
function find(type, previous) {
  eventBus.dispatch("find", {
    source: null, type, query: $("q").value, caseSensitive: false, entireWord: false,
    highlightAll: true, findPrevious: !!previous, matchDiacritics: false,
  });
}
function openFind() {
  document.body.classList.add("finding");
  $("q").focus();
  $("q").select();
}
function closeFind() {
  document.body.classList.remove("finding");
  $("q").blur();
  $("q").value = "";
  $("count").textContent = "";
  find("", false);
}
$("search").onclick = openFind;
$("findclose").onclick = closeFind;
$("q").addEventListener("input", () => find("", false));
$("q").addEventListener("keydown", e => { if (e.key === "Enter") { find("again", e.shiftKey); $("q").blur(); } });
$("next").onclick = () => find("again", false);
$("prev").onclick = () => find("again", true);
function counted({ matchesCount }) {
  if (!$("q").value) { $("count").textContent = ""; return; }
  const m = matchesCount || { current: 0, total: 0 };
  $("count").textContent = m.total ? `${m.current}/${m.total}` : "0/0";
}
eventBus.on("updatefindmatchescount", counted);
eventBus.on("updatefindcontrolstate", counted);

$("close").onclick = () => host && host.close();
$("download").onclick = () => host && host.download();

/** Back key: closes the page box or the search first. Returns true when it did. */
window.ferrowBack = () => {
  if ($("goto").classList.contains("on")) { $("goto").classList.remove("on"); return true; }
  if (document.body.classList.contains("finding")) { closeFind(); return true; }
  return false;
};

// Load.
const task = pdfjsLib.getDocument({
  url: abs("doc"),
  cMapUrl: abs("pdfjs/cmaps/"),
  cMapPacked: true,
  standardFontDataUrl: abs("pdfjs/standard_fonts/"),
  wasmUrl: abs("pdfjs/wasm/"),
  iccUrl: abs("pdfjs/iccs/"),
  disableRange: true,
  isEvalSupported: false,
  // pdf.js's OffscreenCanvas path leaves pages half drawn in Android WebView above ~1x scale
  // (tracemonkey page 2: everything after the figure missing). The plain canvas path draws them whole.
  isOffscreenCanvasSupported: false,
  enableXfa: true,
});
task.onProgress = ({ loaded, total }) => {
  if (total > 0) $("progress").style.width = `${Math.min(100, (loaded / total) * 100)}%`;
};
task.onPassword = (update, reason) => {
  const wrong = reason === pdfjsLib.PasswordResponses.INCORRECT_PASSWORD;
  message(`<div>${wrong ? "Wrong password. Try again." : "This PDF is protected with a password."}</div>
    <input id="pw" type="password" placeholder="Password" autocomplete="off">
    <button class="btn" id="pwok">Open</button>`);
  const pw = $("pw");
  const go = () => { message(""); update(pw.value); };
  $("pwok").onclick = go;
  pw.addEventListener("keydown", e => { if (e.key === "Enter") go(); });
  pw.focus();
};
try {
  const pdf = await task.promise;
  $("progress").style.width = "100%";
  setTimeout(() => { $("progress").style.opacity = "0"; }, 300);
  viewer.setDocument(pdf);
  linkService.setDocument(pdf, null);
  try {
    const { info } = await pdf.getMetadata();
    const t = (info && info.Title || "").trim();
    if (t && !/^untitled$/i.test(t)) $("title").textContent = t;
  } catch (e) {}
} catch (e) {
  $("progress").style.width = "0";
  const dl = host && host.canDownload();
  message(`<div>This PDF could not be opened.</div><div style="font-size:13px">${String(e && e.message || e).replace(/[<>&]/g, "")}</div>
    ${dl ? '<button class="btn" id="dlinstead">Download it</button>' : ""}
    <button class="btn ghost" id="back">Close</button>`);
  if (dl) $("dlinstead").onclick = () => host.download();
  $("back").onclick = () => host && host.close();
}
