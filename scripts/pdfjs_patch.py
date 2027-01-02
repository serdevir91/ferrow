#!/usr/bin/env python3
"""Puts Ferrow's two changes into pdf.js's worker.

1. `extractPages` can also turn pages.

pdf.js 6.5 rebuilds a document page by page (move, delete, add, extract) but has no way to turn a page. The change adds
`ferrowTurn` to a page info: {new page index: degrees}. Run again after every pdf.js update; it stops when the code it
expects is not there. Nothing happens when a change is already in.

2. A text added to a page, or typed into a form, is saved with a picture of itself (`/AP`) in any Latin, Greek or Cyrillic letters. pdf.js only
does that for Western European ones; with a Turkish letter in it, other programs showed the text damaged. The font,
`fonts/FerrowSans.ttf` (Arimo Regular, fewer characters, OFL), then goes into the file."""
import pathlib, re, sys

FILE = pathlib.Path(__file__).parent.parent / "android/app/src/main/assets/pdf/pdfjs/pdf.worker.min.mjs"
NOTE = "/* Changed by Ferrow: extractPages can turn pages (ferrowTurn), see scripts/pdfjs_patch.py */\n"
FONT_NOTE = "/* Changed by Ferrow: added texts and form fields keep all Latin, Greek and Cyrillic letters (ferrowFont), see scripts/pdfjs_patch.py */"
# Stands in for pdf.js's Helvetica where a text is turned into an appearance: {encodeString, charsToGlyphs, ref}.
FONT = FONT_NOTE + r"""
async function ferrowFont(value,helv,xref,changes){
if(value.split("\n").every(l=>helv.encodeString(l).length===1))return null;
const f=await(ferrowFont.file||=ferrowFont.load().catch(e=>{ferrowFont.file=null;return null}));
const gid=c=>c<32?f.cmap.get(32):f.cmap.get(c);
if(!f||[...value.normalize("NFC")].some(c=>gid(c.codePointAt(0))===undefined))return null;
let ref=(ferrowFont.refs||=new WeakMap).get(changes);
if(!ref){
const dict=o=>{const d=new Dict(xref);for(const k in o)typeof o[k]==="string"?d.setIfName(k,o[k]):d.set(k,o[k]);return d};
const put=data=>{const r=xref.getNewTemporaryRef();changes.put(r,{data});return r};
const hex=n=>n.toString(16).padStart(4,"0");
const pairs=[...new Map([...f.cmap].reverse().map(([c,g])=>[g,c]))],rows=[];
for(let i=0;i<pairs.length;i+=100){const part=pairs.slice(i,i+100);rows.push(part.length+" beginbfchar",...part.map(([g,c])=>"<"+hex(g)+"> <"+hex(c)+">"),"endbfchar")}
const uni="/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CMapName /FerrowSans def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n"+rows.join("\n")+"\nendcmap\nend\nend";
const desc=dict({Type:"FontDescriptor",FontName:"FERROW+FerrowSans",Flags:32,FontBBox:f.box,ItalicAngle:0,Ascent:f.ascent,Descent:f.descent,CapHeight:716,StemV:80,FontFile2:put(new StringStream(f.bytes,dict({Length1:f.bytes.length})))});
const info=new Dict(xref);info.set("Registry","Adobe");info.set("Ordering","Identity");info.set("Supplement",0);
const cid=dict({Type:"Font",Subtype:"CIDFontType2",BaseFont:"FERROW+FerrowSans",CIDSystemInfo:info,FontDescriptor:put(desc),DW:500,W:[0,f.widths],CIDToGIDMap:"Identity"});
ref=put(dict({Type:"Font",Subtype:"Type0",BaseFont:"FERROW+FerrowSans",Encoding:"Identity-H",DescendantFonts:[put(cid)],ToUnicode:put(new StringStream(uni,new Dict(xref)))}));
ferrowFont.refs.set(changes,ref)}
return{ref,ascent:f.ascent/1000,descent:f.descent/1000,getCharPositions:s=>Array.from({length:s.length/2},(_,i)=>[2*i,2*i+2]),encodeString:l=>[[...l.normalize("NFC")].map(c=>{const g=gid(c.codePointAt(0));return String.fromCharCode(g>>8,g&255)}).join("")],charsToGlyphs:s=>Array.from({length:s.length/2},(_,i)=>({width:f.widths[s.charCodeAt(2*i)<<8|s.charCodeAt(2*i+1)],unicode:s[2*i+1]===f.space[1]&&s[2*i]===f.space[0]?" ":""}))}}
function ferrowResources(old,ref,xref){
if(!ref)return old;
const all=new Dict(xref),fonts=new Dict(xref),had=old.get("Font");
for(const[k,v]of old.getRawEntries())all.set(k,v);
if(had instanceof Dict)for(const[k,v]of had.getRawEntries())fonts.set(k,v);
fonts.set("FerrowSans",ref);all.set("Font",fonts);return all}
ferrowFont.load=async()=>{
const r=await fetch(new URL("../fonts/FerrowSans.ttf",import.meta.url));if(!r.ok)throw new Error("no font");
const b=await r.arrayBuffer(),v=new DataView(b),at={};
for(let i=0;i<v.getUint16(4);i++){const o=12+16*i;at[String.fromCharCode(...new Uint8Array(b,o,4))]=v.getUint32(o+8)}
const k=1000/v.getUint16(at.head+18),box=[36,38,40,42].map(o=>Math.round(v.getInt16(at.head+o)*k)),n=v.getUint16(at.maxp+4),h=v.getUint16(at.hhea+34);
const widths=Array.from({length:n},(_,g)=>Math.round(v.getUint16(at.hmtx+4*Math.min(g,h-1))*k)),cmap=new Map;
for(let t=0;t<v.getUint16(at.cmap+2);t++){const o=at.cmap+v.getUint32(at.cmap+8+8*t);if(v.getUint16(o)!==4)continue;const x=v.getUint16(o+6);
for(let s=0;s<x;s+=2){const end=v.getUint16(o+14+s),start=v.getUint16(o+16+x+s),d=v.getUint16(o+16+2*x+s),p=o+16+3*x+s,q=v.getUint16(p);
for(let c=start;c<=end&&c<65535;c++){let g=q?v.getUint16(p+q+2*(c-start)):c;if(g||!q)g=g+d&65535;if(g)cmap.set(c,g)}}break}
const u=new Uint8Array(b);let bytes="";for(let i=0;i<u.length;i+=32768)bytes+=String.fromCharCode(...u.subarray(i,i+32768));
const sp=cmap.get(32);return{bytes,cmap,widths,space:String.fromCharCode(sp>>8,sp&255),box,ascent:Math.round(v.getInt16(at.hhea+4)*k),descent:Math.round(v.getInt16(at.hhea+6)*k)}};
"""


def once(pattern, new, text):
    text, n = re.subn(pattern, new, text)
    if n != 1:
        sys.exit(f"pdfjs_patch: expected one match, found {n}: {pattern}")
    return text


def turning(s):
    # async extractPages(infos, storage, primary, handler, task) { this.#primaryDocument = primary; ...
    s = once(r"(async extractPages\((\w+),\w+,(\w+),\w+,\w+\)\{this\.#\w+=\3;)", r"\1this.ferrowTurn=\2.find(e=>e.ferrowTurn)?.ferrowTurn;", s)
    # async #makePageCopy(pageIndex) { const { page, documentData, ... } = this.oldPages[pageIndex]; ... pageDict.set("Rotate", rotate);
    m = re.search(r"async#\w+\((\w+)\)\{const\{page:\w+,documentData:\w+,annotations:\w+,pointingNamedDestinations:\w+,copyLevel:\w+\}=this\.oldPages\[\1\]", s)
    if not m:
        sys.exit("pdfjs_patch: the page copy function was not found")
    head, tail = s[: m.end()], s[m.end():]
    i = tail.index('.set("Rotate",')
    tail = tail[:i] + re.sub(r'^\.set\("Rotate",(\w+)\)', rf'.set("Rotate",(\1+(this.ferrowTurn?.[FERROWPAGE]||0))%360)', tail[i:], count=1)
    # The page number's short name is used again inside the function: keep it under a name of its own.
    head = head[: m.start()] + head[m.start():].replace("{const{page:", f"{{const FERROWPAGE={m[1]};const{{page:", 1)
    # The licence comment stays first.
    end = (head.index("*/") + 2) if head.lstrip().startswith("/*") else 0
    head = head[:end] + "\n" + NOTE + head[end:].lstrip("\n")
    return head + tail


def texts(s):
    # const helv = await WidgetAnnotation._getFontData(evaluator, task, { fontName: "Helv", fontSize }, resources), ...
    m = re.search(r"static async createNewAppearanceStream\((\w+),(\w+),(\w+)\)\{const\{baseFontRef:", s)
    if not m:
        sys.exit("pdfjs_patch: the text appearance function was not found")
    annotation, xref, params = m.groups()
    head, tail = s[: m.start()], s[m.start():]
    font = re.search(r",(\w+)=new Dict\(\w+\);if\(\w+\)\1\.set\(\"Helv\"", tail)[1]
    call = re.search(r"const (\w+)=(await WidgetAnnotation\._getFontData\(\w+,\w+,\{fontName:\"Helv\",fontSize:\w+\},\w+\)),", tail)
    new = (f"let {call[1]}={call[2]};{{const ferrowF={params}.ferrowChanges&&await ferrowFont({annotation}.value,{call[1]},{xref},{params}.ferrowChanges);"
           f"if(ferrowF){{{call[1]}=ferrowF;{font}.set(\"Helv\",ferrowF.ref)}}}}const ")
    tail = tail[: call.start()] + new + tail[call.end():]
    s = once(r"(FreeTextAnnotation\.createNewAnnotation\(\w+,\w+,(\w+),\{)(evaluator:)", r"\1ferrowChanges:\2,\3", head + tail)
    # Form fields: async save(evaluator, task, annotationStorage, changes), then _getAppearance and the resources.
    s = once(r"\{(\w+)=(await this\._getAppearance\((\w+),(\w+),\w+,(\w+)\));(if\(null===\1&&void 0===\w+\)return\})\}?",
             lambda m: f"{{this.ferrowChanges=FERROWCHANGES;this.ferrowRef=null;{m[1]}={m[2]};{m[6]}", s)
    i = s.index("FERROWCHANGES")
    save = re.findall(r"async save\(\w+,\w+,\w+,(\w+)\)\{", s[:i])[-1]
    s = s.replace("FERROWCHANGES", save, 1)
    s = s[:i] + once(r"^(.{0,1500}?const \w+=)(this\._getSaveFieldResources\((\w+)\))", r"\1ferrowResources(\2,this.ferrowRef,\3)", s[i:])
    # if (encodingError && intent & SAVE) return { needAppearances: true }; if (encodingError && ...) {...} else {...}
    m = re.search(r"if\((\w+)&&\w+&\w+\)return\{needAppearances:!0\};", s)
    size = re.search(r"\[(\w+,\w+,\w+)\]=this\._computeFontSize\((\w+-2),(\w+-4),(\w+),(\w+),(\w+),(\w+-2)\)", s[m.end():])
    out, high, wide, value, font, count, most = size.groups()
    lines, encoded = re.search(r"for\(const \w+ of (\w+)\)\{const (\w+)=\w+\.encodeString", s[: m.start()][-300:])[1], re.search(r"(\w+)\.push\(\w+\.join\(\"\"\)\)\}$", s[: m.start()])[1]
    ev = re.search(r"await WidgetAnnotation\._getFontData\((\w+),\w+,this\.data\.defaultAppearanceData", s[: m.start()][-900:])[1]
    new = (m[0].replace("return{needAppearances:!0};", "{ferrowF=this.ferrowChanges&&await ferrowFont(" + lines + '.join("\\n"),' + f"{font},{ev}.xref,this.ferrowChanges);if(!ferrowF)return{{needAppearances:!0}}}}")
           + f"if(ferrowF){{{font}=ferrowF;this.ferrowRef=ferrowF.ref;for(let i=0;i<{lines}.length;i++){encoded}[i]={font}.encodeString({lines}[i])[0];"
           + "const old=this.data.defaultAppearanceData;this.data.defaultAppearanceData=Object.assign(Object.create(null),old,{fontName:\"FerrowSans\"});"
           + f"[{out}]=this._computeFontSize({high},{wide},-1==={count}?{encoded}[0]:{value},{font},{count},{most});this.data.defaultAppearanceData=old;"
           + f"{out.split(',')[0]}={out.split(',')[0]}.replace(/\\/\\S+(\\s+[-+.\\d]+\\s+Tf)/,\"/FerrowSans$1\")}}else ")
    s = s[: m.start()] + "let ferrowF=null;" + new + s[m.end():]
    i = s.index(NOTE) + len(NOTE)
    return s[:i] + FONT + s[i:]


s = FILE.read_text()
if NOTE not in s:
    s = turning(s)
    print("turning pages: changed")
if FONT_NOTE in s:
    i = s.index(FONT_NOTE)
    old = s[i: s.index("descent:Math.round(v.getInt16(at.hhea+6)*k)}};\n", i) + len("descent:Math.round(v.getInt16(at.hhea+6)*k)}};\n")]
    s = s.replace(old, FONT)
else:
    s = texts(s)
    print("letters in texts: changed")
FILE.write_text(s)
