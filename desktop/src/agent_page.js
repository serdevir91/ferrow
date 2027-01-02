// Page side of the AI agent tools (`agent.rs`): runs in front of every tool script, so it only
// defines functions. A locator (`sp`) is one of
//   {ref}                    number from read_page / find (data-ferrow-ref)
//   {selector, nth}          CSS plus :has-text("x") :text("x") :text-is("x") :visible, text=x, text="x",
//                            text=/re/i, role=button[name="x"], nth=-1, and >> to look inside a match
//   {text, nth}              loose match on text, label or placeholder
//   {role, name, exact, nth} ARIA role (also implied by the tag) and accessible name
//   {chain: [step, ...]}     the Python client's locators, see __step; a first step {top: true} leaves frames
//                            out (like Playwright: only a step inside an <iframe> element looks into it)
// Every search covers the document, same-origin frames and open shadow roots.
// An agent touching a tab also switches its alert/confirm/prompt to auto-answer (agent_hook.js).
var H0=window.__ferrowHook||(window.__ferrowHook={log:[],net:[],dlg:[],n:0,mode:null,ev:{}});if(!H0.mode)H0.mode={accept:true,text:null};
var __top=false;
var __roots=function(){var out=[];(function walk(d){out.push(d);var all=d.querySelectorAll('*');for(var i=0;i<all.length;i++){var e=all[i];if(e.shadowRoot)walk(e.shadowRoot);if(!__top&&(e.tagName==='IFRAME'||e.tagName==='FRAME')){try{var cd=e.contentDocument;if(cd&&cd.documentElement)walk(cd)}catch(_){}}}})(document);return out;};
var __vis=function(e){var r=e.getBoundingClientRect();if(r.width<1||r.height<1)return false;var s=getComputedStyle(e);return s.visibility!=='hidden'&&s.display!=='none'&&s.opacity!=='0';};
// Visible as Playwright means it: a box and not visibility:hidden (opacity does not matter).
var __shown=function(e){var r=e.getBoundingClientRect();return r.width>0&&r.height>0&&getComputedStyle(e).visibility!=='hidden';};
// The window of what is at a point: {tag, ev} like __aim.
var __under=function(x,y){var e=__at(x,y);H0.el=e;H0.win=e?__view(e):window;return{x:x,y:y,tag:e&&e.tagName,ev:__hook(H0.win).ev};};
var __clean=function(t){return (t||'').replace(/\s+/g,' ').trim().slice(0,90);};
var __label=function(e){var l=e.getAttribute('aria-label');if(l)return l;var root=e.getRootNode?e.getRootNode():document,by=e.getAttribute('aria-labelledby');
 if(by){var t=by.split(' ').map(function(id){var x=root.getElementById?root.getElementById(id):null;return x?x.innerText:''}).join(' ');if(__clean(t))return t;}
 if(e.id&&root.querySelector){var lb=root.querySelector('label[for="'+CSS.escape(e.id)+'"]');if(lb&&__clean(lb.innerText))return lb.innerText;}
 if(e.closest('label')&&e.tagName!=='LABEL'){var p=__clean(e.closest('label').innerText);if(p)return p;}
 return e.innerText||e.getAttribute('placeholder')||e.getAttribute('title')||e.getAttribute('alt')||(e.querySelector('img[alt]')||{}).alt||e.getAttribute('name')||'';};
var __desc=function(e,n){var tag=e.tagName.toLowerCase(),role=e.getAttribute('role'),kind;
 if(tag==='a')kind='link';else if(tag==='input'){var ty=(e.type||'text').toLowerCase();kind=(ty==='submit'||ty==='button'||ty==='reset')?'button':(ty==='checkbox'||ty==='radio')?ty+(e.checked?' (checked)':''):'field '+ty;}
 else if(tag==='textarea')kind='field text';else if(tag==='select')kind='select';else if(e.isContentEditable)kind='field editable';else kind=role||tag;
 var s='['+n+'] '+kind+' "'+__clean(__label(e))+'"';
 if(tag==='input'||tag==='textarea'){if(e.value&&e.type!=='password'&&e.type!=='file')s+=' value="'+__clean(e.value)+'"';if(e.type==='file'&&e.files&&e.files.length)s+=' files: '+[].map.call(e.files,function(f){return f.name}).join(', ');}
 if(tag==='select'){s+=' value="'+__clean(e.selectedOptions[0]?e.selectedOptions[0].text:'')+'" options: '+[].slice.call(e.options,0,15).map(function(o){return __clean(o.text)}).join(' | ');}
 if(tag==='a'){var h=e.getAttribute('href')||'';if(h&&h.indexOf('javascript:')!==0)s+=' -> '+h.slice(0,120);}
 if(e.ownerDocument!==document)s+=' (in frame)';else if(e.getRootNode&&e.getRootNode()!==document)s+=' (in shadow)';
 if(e.disabled||e.getAttribute('aria-disabled')==='true')s+=' (disabled)';return s;};
var __norm=function(t){return String(t==null?'':t).replace(/[\s\u200b\u00ad]+/g,' ').trim();};
var __btn=function(e){return e.tagName==='INPUT'&&/^(button|submit|reset)$/i.test(e.type);};
// Text of an element as Playwright reads it: its text content, the value of a button field, open shadow roots.
var __txt=function(e){if(__btn(e))return __norm(e.value);if(/^(SCRIPT|STYLE|NOSCRIPT|TEMPLATE)$/.test(e.tagName))return '';
 var t=e.textContent;if(e.shadowRoot)t+=' '+e.shadowRoot.textContent;if(t&&e.querySelector&&e.querySelector('script,style')){var c=e.cloneNode(true);[].forEach.call(c.querySelectorAll('script,style,noscript'),function(x){x.remove()});t=c.textContent;}return __norm(t);};
// Text test from a string (part, any case; exact = whole text, same case) or {re, flags}.
var __test=function(m,exact){if(m&&typeof m==='object'){var re=new RegExp(m.re,(m.flags||'').replace(/[gy]/g,''));return function(t){return re.test(t)};}
 var w=__norm(m);if(exact)return function(t){return t===w};w=w.toLowerCase();return function(t){return t.toLowerCase().indexOf(w)>=0};};
// The smallest elements whose text passes `test`.
var __byText=function(root,test){var out=[];(function walk(p){var k=p.children||[],any=false;for(var i=0;i<k.length;i++){var e=k[i];if(/^(SCRIPT|STYLE|NOSCRIPT|TEMPLATE|HEAD|TITLE)$/.test(e.tagName))continue;
  var sub=walk(e);if(e.shadowRoot&&walk(e.shadowRoot))sub=true;if(!sub&&test(__txt(e))){out.push(e);sub=true;}if(sub)any=true;}return any;})(root);return out;};
// Searches inside `n`: itself plus the shadow roots and same-origin frames below it.
var __inside=function(n){if(n===document)return __roots();var out=[n];(function walk(x){if(x.shadowRoot){out.push(x.shadowRoot);sub(x.shadowRoot);}
  if(/^I?FRAME$/.test(x.tagName||'')){try{if(x.contentDocument){out.push(x.contentDocument);sub(x.contentDocument);}}catch(_){}}})(n);
 function sub(r){var a=r.querySelectorAll('*');for(var i=0;i<a.length;i++){var e=a[i];if(e.shadowRoot){out.push(e.shadowRoot);sub(e.shadowRoot);}
  if(!__top&&(e.tagName==='IFRAME'||e.tagName==='FRAME')){try{if(e.contentDocument&&e.contentDocument.documentElement){out.push(e.contentDocument);sub(e.contentDocument);}}catch(_){}}}}
 sub(n);return out;};
var __uniq=function(a){var s=new Set(),o=[];a.forEach(function(e){if(!s.has(e)){s.add(e);o.push(e)}});return o;};
var __sort=function(a){return __uniq(a).sort(function(x,y){if(x.getRootNode()!==y.getRootNode())return 0;return x.compareDocumentPosition(y)&4?-1:1;});};
var __close=function(s,i){var d=0,q='';for(;i<s.length;i++){var c=s[i];if(c==='\\'){i++;continue}if(q){if(c===q)q='';continue}if(c==='"'||c==="'")q=c;else if(c==='('||c==='[')d++;else if(c===')'||c===']'){d--;if(!d)return i;}}throw new Error('Unclosed bracket in selector');};
var __unq=function(s){s=s.trim();var m=/^(["'])([\s\S]*)\1(?:\s*i)?$/.exec(s);return m?m[2].replace(/\\(.)/g,'$1'):s;};
var __splitTop=function(s,sep){var out=[],cur='',q='',d=0;for(var i=0;i<s.length;i++){var c=s[i];if(c==='\\'){cur+=c+(s[++i]||'');continue}if(q){if(c===q)q='';cur+=c;continue}
 if(c==='"'||c==="'")q=c;else if(c==='('||c==='[')d++;else if(c===')'||c===']')d--;if(!d&&s.substr(i,sep.length)===sep){out.push(cur);cur='';i+=sep.length-1;continue}cur+=c;}out.push(cur);return out;};
// One CSS selector (no top-level comma) with the extra pseudo classes, inside `scope`.
var __css1=function(scope,sel){var parts=[],cur='',q='',i=0,m;while(i<sel.length){var c=sel[i];if(c==='\\'){cur+=c+(sel[i+1]||'');i+=2;continue}if(q){if(c===q)q='';cur+=c;i++;continue}if(c==='"'||c==="'"){q=c;cur+=c;i++;continue}
  if(c==='['){var e=__close(sel,i);cur+=sel.slice(i,e+1);i=e+1;continue}
  if(c===':'&&(m=/^:(has-text|text-is|text|visible)(?![\w-])/.exec(sel.slice(i)))){i+=m[0].length;var arg='';if(m[1]!=='visible'){var z=__close(sel,i);arg=sel.slice(i+1,z);i=z+1;}parts.push(cur,{k:m[1],a:__unq(arg)});cur='';continue;}
  if(c==='('){var z2=__close(sel,i);cur+=sel.slice(i,z2+1);i=z2+1;continue}cur+=c;i++;}
 parts.push(cur);var set=null;
 for(var p=0;p<parts.length;p++){var x=parts[p];if(typeof x==='string'){
   if(set===null){var s=x.trim();if(!s||/[>+~]$/.test(s))s+=' *';set=__uniq([].concat.apply([],__inside(scope).map(function(r){return [].slice.call(r.querySelectorAll(r.nodeType===1&&/^[>+~]/.test(s)?':scope '+s:s))})));}
   else if(x){var same=/^[^\s>+~]*/.exec(x)[0],rest=x.slice(same.length);if(same)set=set.filter(function(e){return e.matches(same)});
    if(rest.trim()){if(/[>+~\s]$/.test(rest))rest+=' *';if(/^\s*[+~]/.test(rest))throw new Error('+ and ~ are not supported after :has-text, :text or :visible');set=__sort([].concat.apply([],set.map(function(e){return [].slice.call(e.querySelectorAll(':scope'+rest))})));}}
  }else if(x.k==='visible')set=set.filter(function(e){return __shown(e)});
  else if(x.k==='has-text')set=set.filter((function(t){return function(e){return t(__txt(e))}})(__test(x.a)));
  else set=set.filter((function(t){return function(e){return t(__txt(e))&&![].some.call(e.children,function(k){return t(__txt(k))})}})(__test(x.a,x.k==='text-is')));}
 return set;};
var __css=function(scope,sel){var alts=__splitTop(sel,',');if(alts.length===1)return __css1(scope,sel);return __sort([].concat.apply([],alts.map(function(s){return __css1(scope,s)})));};
var __ROLES={button:'button,input[type=button],input[type=submit],input[type=reset],input[type=image],summary',link:'a[href],area[href]',textbox:'textarea,input:not([type]),input[type=text],input[type=email],input[type=tel],input[type=url]',searchbox:'input[type=search]',
 checkbox:'input[type=checkbox]',radio:'input[type=radio]',slider:'input[type=range]',spinbutton:'input[type=number]',combobox:'select:not([multiple]),input[list]',listbox:'select[multiple]',option:'option',heading:'h1,h2,h3,h4,h5,h6',img:'img,svg[aria-label]',list:'ul,ol,menu',listitem:'li',
 navigation:'nav',main:'main',dialog:'dialog',row:'tr',cell:'td',columnheader:'th',table:'table',article:'article',form:'form',progressbar:'progress',banner:'header',contentinfo:'footer',complementary:'aside',region:'section[aria-label]',separator:'hr',paragraph:'p'};
var __hid=function(e){for(var p=e;p;p=p.parentElement||(p.getRootNode&&p.getRootNode().host)){if(p.getAttribute&&p.getAttribute('aria-hidden')==='true')return true;}if(e.tagName==='OPTION')return false;var s=getComputedStyle(e);return s.visibility==='hidden'||s.display==='none'||!e.getClientRects().length&&s.display!=='contents';};
var __ids=function(e,at){var v=e.getAttribute(at),r=e.getRootNode();return v&&r.getElementById?__norm(v.split(/\s+/).map(function(id){var x=r.getElementById(id);return x?(x.getAttribute('aria-label')||__txt(x)):''}).join(' ')):'';};
var __labels=function(e){var out=[];if(e.labels)[].forEach.call(e.labels,function(l){out.push(__txt(l))});return out.filter(Boolean);};
var __name=function(e){var t=__ids(e,'aria-labelledby')||__norm(e.getAttribute('aria-label'));if(t)return t;t=__labels(e).join(' ');if(t)return t;if(__btn(e))return __norm(e.value)||(e.type==='submit'?'Submit':e.type==='reset'?'Reset':'');if(e.getAttribute('alt'))return __norm(e.alt);
 if(!/^(INPUT|TEXTAREA|SELECT)$/.test(e.tagName)){t=__txt(e);[].forEach.call(e.querySelectorAll('img[alt],[aria-label]'),function(x){var n=__norm(x.getAttribute('aria-label')||x.getAttribute('alt'));if(n&&t.indexOf(n)<0)t=__norm(t+' '+n)});if(t)return t;}return __norm(e.getAttribute('title')||e.getAttribute('placeholder'));};
var __role=function(scope,st){var tag=__ROLES[st.role],sel='[role~="'+CSS.escape(st.role)+'"]'+(tag?','+tag:''),t=st.name!=null?__test(st.name,st.exact):null;
 return __css(scope,sel).filter(function(e){var r=__norm(e.getAttribute('role')).split(' ')[0];if(r&&r!==st.role)return false;if(__hid(e))return false;return !t||t(__name(e));});};
var __attr=function(scope,at,m,exact){var t=__test(m,exact);return __css(scope,'['+at+']').filter(function(e){return t(__norm(e.getAttribute(at)))});};
var __lab=function(scope,m,exact){var t=__test(m,exact);return __css(scope,'input:not([type=hidden]),textarea,select,button,meter,output,progress,[contenteditable],[aria-label],[aria-labelledby]').filter(function(e){return __labels(e).concat([__norm(e.getAttribute('aria-label')),__ids(e,'aria-labelledby')]).some(function(x){return x&&t(x)});});};
// One selector string: engines joined with >>.
var __sel=function(set,s){__splitTop(s,'>>').forEach(function(part){part=part.trim();var m;if(!part)return;
  if((m=/^nth=(-?\d+)$/.exec(part))){var n=+m[1];if(n<0)n+=set.length;set=set[n]?[set[n]]:[];return;}
  if((m=/^visible=(true|false)$/.exec(part))){set=set.filter(function(e){return __shown(e)===(m[1]==='true')});return;}
  var f;if((m=/^text=([\s\S]*)$/.exec(part))||/^["']/.test(part)){var v=m?m[1].trim():part,re=/^\/([\s\S]+)\/([a-z]*)$/.exec(v),qd=/^(["'])[\s\S]*\1$/.test(v),t=re?__test({re:re[1],flags:re[2]}):__test(__unq(v),qd);f=function(r){return [].concat.apply([],__inside(r).map(function(x){return __byText(x,t)}))};}
  else if((m=/^role=([\w-]+)([\s\S]*)$/.exec(part))){var nm=/\[name=("(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|\/[\s\S]+?\/[a-z]*|[^\]]+)(\s+i)?\]/.exec(m[2]),st={role:m[1]};if(nm){var rr=/^\/([\s\S]+)\/([a-z]*)$/.exec(nm[1]);st.name=rr?{re:rr[1],flags:rr[2]}:__unq(nm[1]);st.exact=/^["']/.test(nm[1])&&!nm[2];}f=function(r){return __role(r,st)};}
  else if((m=/^(placeholder|alt|title|data-testid)=([\s\S]*)$/.exec(part)))f=function(r){return __attr(r,m[1],__unq(m[2]),/^["']/.test(m[2]))};
  else if((m=/^(xpath=|(?=\/\/|\.\.))([\s\S]*)$/.exec(part)))f=function(r){var x=m[2],o=[],d=r.ownerDocument||r;if(r.nodeType===1&&x[0]==='/')x='.'+x;var it=d.evaluate(x,r,null,7,null);for(var i=0;i<it.snapshotLength;i++)o.push(it.snapshotItem(i));return o;};
  else {var css=part.replace(/^css=/,'');f=function(r){return __css(r,css)};}
  set=set[0]===document&&set.length===1?f(document):__sort([].concat.apply([],set.map(f)));});return set;};
// One step of a Python locator chain: narrows or searches inside the current set.
var __step=function(set,st){var top=set.length===1&&set[0]===document,find=function(f){return top?f(document):__sort([].concat.apply([],set.map(f)))};
 if(st.top){__top=true;return set;}
 if(st.sel!=null)return __sel(set,st.sel);
 if(st.role!=null)return find(function(r){return __role(r,st)});
 if(st.text!=null){var t=__test(st.text,st.exact);return find(function(r){return [].concat.apply([],__inside(r).map(function(x){return __byText(x,t)}))});}
 if(st.label!=null)return find(function(r){return __lab(r,st.label,st.exact)});
 if(st.attr!=null)return find(function(r){return __attr(r,st.attr,st.value,st.exact)});
 if(st.has_text!=null){var h=__test(st.has_text);set=set.filter(function(e){return h(__txt(e))});}
 if(st.has_not_text!=null){var hn=__test(st.has_not_text);set=set.filter(function(e){return !hn(__txt(e))});}
 if(st.has)set=set.filter(function(e){return __chain([e],st.has).length>0});
 if(st.has_not)set=set.filter(function(e){return !__chain([e],st.has_not).length});
 if(st.visible!=null)set=set.filter(function(e){return __shown(e)===st.visible});
 if(st.or)set=__sort(set.concat(__chain([document],st.or)));
 if(st.and){var o=__chain([document],st.and);set=set.filter(function(e){return o.indexOf(e)>=0});}
 if(st.nth!=null){var i=st.nth<0?set.length+st.nth:st.nth;set=i>=0&&i<set.length?[set[i]]:[];}
 return set;};
var __chain=function(set,steps){for(var i=0;i<steps.length;i++)set=__step(set,steps[i]);return set[0]===document?[]:set;};
// All elements of a locator (an array, or {error}); visible ones first choice for the loose forms.
var __match=function(sp){var rs,i,hits=[];
 if(sp.ref!=null){rs=__roots();for(i=0;i<rs.length;i++){var e=rs[i].querySelectorAll('[data-ferrow-ref="'+sp.ref+'"]');for(var k=0;k<e.length;k++)if(!H0.nums||H0.nums.get(e[k])===+sp.ref)return [e[k]];}return[];}
 try{if(sp.chain)return __chain([document],sp.chain);
  if(sp.role)return __role(document,sp);
  if(sp.selector)hits=__sel([document],sp.selector);}catch(x){return{error:'Bad locator: '+x.message}}
 rs=__roots();if(!sp.selector&&sp.text){var t=String(sp.text).replace(/\s+/g,' ').trim().toLowerCase(),exact=[],part=[];
  for(i=0;i<rs.length;i++){var els=rs[i].querySelectorAll('a,button,input,textarea,select,summary,label,option,[role],[onclick],[tabindex],[contenteditable],[placeholder],[aria-label],li,span,div,p,h1,h2,h3,h4,h5,td,th,img[alt]');
   for(var j=0;j<els.length;j++){var x=els[j],c=['aria-label','','value','placeholder','alt','title'].map(function(k){return k==='value'?x.value:k?x.getAttribute(k):x.innerText});
    // One text per element, the first of these; who looks for a field (sp.form) finds a filled one by its placeholder too.
    c=sp.form&&/^(INPUT|TEXTAREA|SELECT)$/.test(x.tagName)&&!__btn(x)?c.concat(__ids(x,'aria-labelledby')):[c.filter(Boolean)[0]];
    c=c.map(function(s){return String(s||'').replace(/\s+/g,' ').trim().toLowerCase()}).filter(Boolean);
    if(c.indexOf(t)>=0)exact.push(x);else if(c.some(function(s){return s.indexOf(t)>=0&&s.length<=t.length*3+40}))part.push(x);}}
  hits=exact.length?exact:part;hits=hits.filter(function(a){return !hits.some(function(b){return b!==a&&a.contains(b)})});}
 var v=hits.filter(__vis);return v.length?v:hits;};
var __what=function(sp){if(sp.ref!=null)return '['+sp.ref+']';if(sp.chain)return sp.desc||JSON.stringify(sp.chain);if(sp.role)return 'role '+sp.role+(sp.name!=null?' "'+(sp.name.re||sp.name)+'"':'');return sp.selector?'selector "'+sp.selector+'"':'text "'+sp.text+'"';};
var __pick=function(sp){var hits=__match(sp);if(hits.error)return hits;var n=sp.nth||0;if(n<0)n+=hits.length;
 if(sp.strict&&sp.nth==null&&hits.length>1)return{error:__what(sp)+' matches '+hits.length+' elements: '+hits.slice(0,3).map(function(e){return __desc(e,'?').slice(4)}).join('; ')+'. Use first, nth or a narrower locator.',strict:1};
 if(!hits[n])return{error:sp.ref!=null?'No element ['+sp.ref+'] on the page: call read_page or find again.':'No element matches '+__what(sp)+(sp.nth?' (nth '+sp.nth+')':'')+'.',none:1};return hits[n];};
var __max=function(){var m=0;__roots().forEach(function(r){var a=r.querySelectorAll('[data-ferrow-ref]');for(var i=0;i<a.length;i++){var v=+a[i].getAttribute('data-ferrow-ref');if(v>m)m=v;}});return m;};
var __up=function(e){return e.parentElement||(e.getRootNode&&e.getRootNode().host)||null;};
// The event counters of a window (agent_hook.js runs in the top frame only).
var __hook=function(w){var h=w.__ferrowHook;if(h&&h.ev)return h;h=h||{};h.ev={};w.__ferrowHook=h;['mousemove','mousedown','click','wheel','keydown','beforeinput'].forEach(function(k){w.addEventListener(k,function(e){if(e.isTrusted)h.ev[k]=(h.ev[k]||0)+1},{capture:true,passive:true})});return h;};
var __view=function(e){return e.ownerDocument.defaultView||window;};
// Offset of the element's frame in the top frame's viewport.
var __off=function(e){var x=0,y=0,w=__view(e);while(w&&w!==window){var f;try{f=w.frameElement}catch(_){break}if(!f)break;var b=f.getBoundingClientRect(),s=getComputedStyle(f);x+=b.left+f.clientLeft+(parseFloat(s.paddingLeft)||0);y+=b.top+f.clientTop+(parseFloat(s.paddingTop)||0);w=f.ownerDocument.defaultView;}return{x:x,y:y};};
// The deepest element at a top-frame point.
var __at=function(x,y){var d=document,e=d.elementFromPoint(x,y);while(e){if(e.tagName==='IFRAME'||e.tagName==='FRAME'){var cd=null;try{cd=e.contentDocument}catch(_){}if(!cd)break;var b=e.getBoundingClientRect(),s=getComputedStyle(e);x-=b.left+e.clientLeft+(parseFloat(s.paddingLeft)||0);y-=b.top+e.clientTop+(parseFloat(s.paddingTop)||0);var n=cd.elementFromPoint(x,y);if(!n)break;e=n;}
  else if(e.shadowRoot){var m=e.shadowRoot.elementFromPoint(x,y);if(!m||m===e)break;e=m;}else break;}return e;};
var __ok=function(e,hit){for(var p=hit;p;p=__up(p))if(p===e)return true;var l=hit&&hit.closest&&hit.closest('label');return !!(l&&l.control===e);};
var __off_=function(e){return !!(e.disabled||(e.closest&&(e.closest('fieldset:disabled')||e.closest('[aria-disabled="true"]'))));};
// Looks where a mouse action on the element would land: {s:'ok',x,y} or {s:'none'|'hidden'|'disabled'|
// 'moving'|'covered', m: why}. Scrolls it into view when needed; `n` = how often it was asked.
var __aim=function(sp,n,force){var e=__pick(sp);if(e.error){if(e.none)return{s:'none',m:e.error};return e;}
 var w=__view(e),h=__hook(w);H0.el=e;H0.win=w;
 var t=e;if(!__shown(e)&&e.labels&&e.labels.length&&__shown(e.labels[0]))t=e.labels[0];
 if(!__shown(t))return{s:'hidden',m:'The element is not visible.'};
 if(__off_(e)&&!force)return{s:'disabled',m:'The element is disabled.'};
 var o=__off(t),b=t.getBoundingClientRect(),inv=b.top>=0&&b.left>=0&&b.bottom<=w.innerHeight&&b.right<=w.innerWidth&&b.top+o.y>=0&&b.bottom+o.y<=innerHeight&&b.right+o.x<=innerWidth;
 if((!inv&&!n)||H0.cov){t.scrollIntoView({block:['center','end','start'][(H0.cov||0)%3],inline:'nearest',behavior:'instant'});o=__off(t);b=t.getBoundingClientRect();}
 var rs=[].slice.call(t.getClientRects()).filter(function(r){return r.width>=1&&r.height>=1});if(rs.length>1)b=rs.sort(function(p,q){return q.width*q.height-p.width*p.height})[0];
 var k=[b.left+o.x,b.top+o.y,b.width,b.height].map(Math.round).join();if(H0.rect!==k){H0.rect=k;H0.cov=0;return{s:'moving',m:'The element is still moving.'};}
 var L=Math.max(b.left+o.x,0),T=Math.max(b.top+o.y,0),R=Math.min(b.right+o.x,innerWidth),B=Math.min(b.bottom+o.y,innerHeight);
 if(R-L<1||B-T<1){H0.cov=(H0.cov||0)+1;return{s:'covered',m:'The element is outside of the visible page.'};}
 var pts=[[.5,.5],[.5,.25],[.5,.75],[.2,.5],[.8,.5]],hit=null;for(var i=0;i<pts.length;i++){var x=L+(R-L)*pts[i][0],y=T+(B-T)*pts[i][1],g=__at(x,y);if(__ok(t,g)||__ok(e,g)||force){H0.cov=0;H0.rect='';return{s:'ok',x:x,y:y,tag:e.tagName,drag:!!(e.closest&&e.closest('[draggable=true],a[href],img:not([draggable=false])')),file:__file(e),ev:h.ev};}if(!i)hit=g;}
 H0.cov=(H0.cov||0)+1;return{s:'covered',m:'Another element covers it: '+(hit?__desc(hit,'?').slice(4):'?')};};
var __file=function(e){return e.tagName==='INPUT'&&e.type==='file';};
// Trusted events of kind `k` seen so far in the window of the last element; null = that page is gone.
var __seen=function(k){try{var h=H0.win&&H0.win.__ferrowHook;return h&&h.ev?(h.ev[k]||0):null}catch(_){return null}};
var __focus=function(){var e=document.activeElement||document.body;while(e){if(e.tagName==='IFRAME'||e.tagName==='FRAME'){var d=null;try{d=e.contentDocument}catch(_){}if(!d)return e;e=d.activeElement||d.body;}else if(e.shadowRoot&&e.shadowRoot.activeElement)e=e.shadowRoot.activeElement;else break;}return e;};
var __click=function(dbl){var e=H0.el;if(!e||!e.isConnected)return{error:"The element is gone."};
e.scrollIntoView({block:'center',inline:'center'});var w=e.ownerDocument.defaultView||window,b=e.getBoundingClientRect(),x=b.left+b.width/2,y=b.top+b.height/2;
var o={bubbles:true,cancelable:true,composed:true,view:w,clientX:x,clientY:y,button:0,buttons:1,detail:1};
try{e.focus({preventScroll:true})}catch(_){}
function once(d){o.detail=d;try{e.dispatchEvent(new w.PointerEvent('pointerdown',Object.assign({pointerType:'mouse',isPrimary:true},o)))}catch(_){}
e.dispatchEvent(new w.MouseEvent('mousedown',o));
try{e.dispatchEvent(new w.PointerEvent('pointerup',Object.assign({pointerType:'mouse',isPrimary:true},o,{buttons:0})))}catch(_){}
e.dispatchEvent(new w.MouseEvent('mouseup',Object.assign({},o,{buttons:0})));
if(e.click)e.click();else e.dispatchEvent(new w.MouseEvent('click',Object.assign({},o,{buttons:0})));}
once(1);if(dbl){once(2);e.dispatchEvent(new w.MouseEvent('dblclick',Object.assign({},o,{buttons:0,detail:2})));}return 1;};
var __hover=function(){var e=H0.el;if(!e||!e.isConnected)return{error:"The element is gone."};e.scrollIntoView({block:'center'});
var w=e.ownerDocument.defaultView||window,b=e.getBoundingClientRect(),o={bubbles:true,cancelable:true,composed:true,view:w,clientX:b.left+b.width/2,clientY:b.top+b.height/2};
['pointerover','pointerenter','mouseover','mouseenter','pointermove','mousemove'].forEach(function(k){try{e.dispatchEvent(k.indexOf('pointer')===0?new w.PointerEvent(k,Object.assign({pointerType:'mouse',isPrimary:true},o,{bubbles:k.indexOf('enter')<0})):new w.MouseEvent(k,Object.assign({},o,{bubbles:k.indexOf('enter')<0})))}catch(_){}});return 1;};
// The field a `type` call means: the element, its label's control or the field inside it.
var __field=function(sp){var e=__pick(sp);if(e.error)return e;if(e.tagName==='LABEL'&&e.control)e=e.control;
 if(!('value' in e&&/^(INPUT|TEXTAREA|SELECT)$/.test(e.tagName))&&!e.isContentEditable){var i=e.querySelector&&e.querySelector('input:not([type=hidden]),textarea,select,[contenteditable=""],[contenteditable=true],[contenteditable=plaintext-only]');if(i)e=i;}
 return e;};
// Before a key press: counts from the focused window; -1 = focus is in a frame of another site.
var __keys=function(){var e=__focus();if(/^I?FRAME$/.test(e.tagName))return -1;H0.win=__view(e);__hook(H0.win);return __seen('keydown')||0;};
// Gets a field ready for native text: focus, old text selected (or caret at the end).
var __ready=function(sp,append,n){var e=__field(sp);if(e.error)return e.none?{s:'none',m:e.error}:e;var w=__view(e),h=__hook(w);H0.el=e;H0.win=w;
 if(!__shown(e))return{s:'hidden',m:'The field is not visible.'};if(__off_(e))return{s:'disabled',m:'The field is disabled.'};if(e.readOnly)return{s:'disabled',m:'The field is read-only.'};
 var ty=(e.type||'').toLowerCase(),kind=e.tagName==='SELECT'?'select':e.tagName==='INPUT'&&/^(date|time|datetime-local|month|week|color|range)$/.test(ty)?'set':e.isContentEditable?'edit':e.tagName==='TEXTAREA'||e.tagName==='INPUT'&&!/^(checkbox|radio|file|button|submit|reset|image|hidden)$/.test(ty)?'text':'';
 if(!kind)return{error:'That element is not a text field.'};if(kind==='select'||kind==='set')return{s:'ok',k:kind};
 if(!n)e.scrollIntoView({block:'center',inline:'nearest',behavior:'instant'});if(__focus()!==e)e.focus({preventScroll:true});var empty;
 if(kind==='edit'){var s=w.getSelection(),r=e.ownerDocument.createRange();r.selectNodeContents(e);if(append)r.collapse(false);s.removeAllRanges();s.addRange(r);empty=!__norm(e.textContent);}
 else{empty=!e.value;if(append){try{e.setSelectionRange(e.value.length,e.value.length)}catch(_){w.getSelection().modify('move','forward','lineboundary')}}else e.select();}
 return{s:'ok',k:kind,empty:empty,ev:h.ev};};
var __type=function(sp,text,append,submit){var e=__pick(sp);if(e.error)return e;
var w=e.ownerDocument.defaultView||window;
if(e.tagName==='LABEL'&&e.control)e=e.control;
if(!('value' in e)&&!e.isContentEditable){var inner=e.querySelector&&e.querySelector('input:not([type=hidden]),textarea,select,[contenteditable=""],[contenteditable=true]');if(inner)e=inner;}
e.scrollIntoView({block:'center'});try{e.focus()}catch(_){}
if(e.tagName==='SELECT'){var t=text.trim().toLowerCase(),hit=null;for(var i=0;i<e.options.length;i++){var o=e.options[i];if(o.text.trim().toLowerCase()===t||o.value.toLowerCase()===t){hit=o;break}}
 if(!hit)return{error:'No option "'+text+'"'};e.value=hit.value;e.dispatchEvent(new w.Event('input',{bubbles:true}));e.dispatchEvent(new w.Event('change',{bubbles:true}));}
else if(e.isContentEditable){if(!append){var s=w.getSelection(),rg=e.ownerDocument.createRange();rg.selectNodeContents(e);s.removeAllRanges();s.addRange(rg);}e.ownerDocument.execCommand('insertText',false,text);}
else if('value' in e){var p=e.tagName==='TEXTAREA'?w.HTMLTextAreaElement.prototype:w.HTMLInputElement.prototype,d=Object.getOwnPropertyDescriptor(p,'value');
 var v=append?e.value+text:text;if(d&&d.set)d.set.call(e,v);else e.value=v;
 e.dispatchEvent(new w.InputEvent('input',{bubbles:true,inputType:'insertText',data:text}));e.dispatchEvent(new w.Event('change',{bubbles:true}));}
else return{error:'That element is not a text field'};
if(submit){var k={key:'Enter',code:'Enter',keyCode:13,which:13,bubbles:true,cancelable:true};var go=e.dispatchEvent(new w.KeyboardEvent('keydown',k));e.dispatchEvent(new w.KeyboardEvent('keypress',k));e.dispatchEvent(new w.KeyboardEvent('keyup',k));
 if(go&&e.form){if(e.form.requestSubmit)e.form.requestSubmit();else e.form.submit();}}
return 1;};
// Picks options of a <select> by label, value or index; returns the chosen labels.
var __select=function(sp,want){var e=__field(sp);if(e.error)return e;if(e.tagName!=='SELECT')return{error:'That element is not a <select>: click it and then click the option.'};if(__off_(e))return{error:'The select box is disabled.'};
 var o=[].slice.call(e.options),hit=[];for(var i=0;i<want.length;i++){var q=want[i],k=typeof q==='number'?o[q]:o.filter(function(x){return q.value!=null?x.value===q.value:__norm(x.label||x.text)===__norm(q.label!=null?q.label:q)})[0];
  if(!k&&typeof q==='string')k=o.filter(function(x){return x.value===q})[0]||o.filter(function(x){return __norm(x.text).toLowerCase()===__norm(q).toLowerCase()})[0];
  if(!k)return{error:'No option '+JSON.stringify(q)+'. Options: '+o.slice(0,30).map(function(x){return __clean(x.text)}).join(' | ')};hit.push(k);}
 var w=__view(e);if(e.multiple)o.forEach(function(x){x.selected=hit.indexOf(x)>=0});else if(hit[0])hit[0].selected=true;
 e.dispatchEvent(new w.Event('input',{bubbles:true,composed:true}));e.dispatchEvent(new w.Event('change',{bubbles:true}));return hit.map(function(x){return __norm(x.text)});};
// State of a check box, radio button or switch (null = neither).
var __checked=function(e){if(e.tagName==='LABEL'&&e.control)e=e.control;if(e.tagName==='INPUT'&&/^(checkbox|radio)$/.test(e.type))return e.checked;var a=e.getAttribute('aria-checked')||(e.getAttribute('role')==='switch'?e.getAttribute('aria-pressed'):null);return a==null?null:a==='true';};
var __info=function(sp){var all=__match(sp);if(all.error)return all;var r={count:all.length,found:false};if(sp.strict&&sp.nth==null&&all.length>1)return __pick(sp);var n=sp.nth||0,e=all[n<0?all.length+n:n];if(!e)return r;
 var b=e.getBoundingClientRect(),o=__off(e),f='value' in e&&/^(INPUT|TEXTAREA|SELECT)$/.test(e.tagName);
 return{count:all.length,found:true,tag:e.tagName.toLowerCase(),x:b.left+o.x,y:b.top+o.y,width:b.width,height:b.height,visible:__shown(e),enabled:!__off_(e),editable:f?!e.readOnly&&!__off_(e):e.isContentEditable,checked:__checked(e),
  text:__clean(e.innerText||__txt(e)),value:f&&e.type!=='password'?e.value:null};};
var __locs=function(sp){var a=__match(sp);if(a.error)return a;return a.length;};
// Drag and drop of a page's own draggable element: the browser would start a system drag with the real mouse.
var __dnd=function(a,b){var s=__pick(a);if(s.error)return s;var t=b.x!=null?__at(b.x,b.y):__pick(b);if(!t)return{error:'Nothing at the drop point.'};if(t.error)return t;s=s.closest('[draggable=true],a[href],img')||s;
 function fire(e,k,dt){var w=__view(e),r=e.getBoundingClientRect();return e.dispatchEvent(new w.DragEvent(k,{bubbles:true,cancelable:k!=='dragend'&&k!=='dragleave',composed:true,dataTransfer:dt,clientX:r.left+r.width/2,clientY:r.top+r.height/2}));}
 var dt=new (__view(s).DataTransfer)();if(!fire(s,'dragstart',dt))return{error:'The page refused the drag.'};fire(t,'dragenter',dt);var ok=!fire(t,'dragover',dt);if(ok)fire(t,'drop',dt);fire(s,'dragend',dt);return ok?1:{error:'The page does not accept a drop there.'};};
// Finds the file field an element stands for: itself, its label's, the one beside a button; none = a drop zone.
var __upfind=function(sp){var e=__pick(sp);if(e.error)return e.none?{s:'none',m:e.error}:e;
var inp=null;if(e.tagName==='INPUT'&&e.type==='file')inp=e;
else{if(e.tagName==='LABEL'&&e.control&&e.control.type==='file')inp=e.control;
 if(!inp)inp=e.querySelector&&e.querySelector('input[type=file]');
 var btn=/^(BUTTON|LABEL|A)$/.test(e.tagName)||/^(button|link)$/.test(e.getAttribute('role')||'')||(e.tagName==='INPUT'&&/^(button|submit)$/.test(e.type));
 for(var p=e.parentElement;btn&&!inp&&p;p=p.parentElement){var c=p.querySelectorAll('input[type=file]');if(c.length===1)inp=c[0];if(c.length>1)break;}
 if(btn&&!inp){var all=[];__roots().forEach(function(r){all=all.concat([].slice.call(r.querySelectorAll('input[type=file]')))});if(all.length===1)inp=all[0];}}
H0.el=e;H0.inp=inp;H0.put=0;if(inp)inp.addEventListener('change',function(){H0.put=1},{once:true,capture:true});return{s:'ok',input:!!inp,multiple:!!(inp&&inp.multiple),n:inp?inp.files.length:0};};
var __upfill=function(files){var e=H0.el,inp=H0.inp;
var w=(inp||e).ownerDocument.defaultView||window,dt=new w.DataTransfer();
files.forEach(function(f){var parts=(window.__ferrowUp||{})[f.k]||[],bin=[];for(var i=0;i<parts.length;i++){var s=atob(parts[i]),u=new Uint8Array(s.length);for(var j=0;j<s.length;j++)u[j]=s.charCodeAt(j);bin.push(u);}
 dt.items.add(new w.File(bin,f.name,{type:f.type,lastModified:Date.now()}));});
delete window.__ferrowUp;
if(inp){inp.files=dt.files;inp.dispatchEvent(new w.Event('input',{bubbles:true}));inp.dispatchEvent(new w.Event('change',{bubbles:true}));return 'input';}
var b=e.getBoundingClientRect(),o={bubbles:true,cancelable:true,composed:true,dataTransfer:dt,clientX:b.left+b.width/2,clientY:b.top+b.height/2};
['dragenter','dragover','drop'].forEach(function(k){e.dispatchEvent(new w.DragEvent(k,o))});return 'drop';};
// Number of an element for the other tools: kept as long as the element lives.
var __num=function(e){var c=H0.nums||(H0.nums=new WeakMap()),n=c.get(e);if(!n){H0.top=Math.max(H0.top||0,H0.nums0?0:__max())+1;H0.nums0=1;n=H0.top;c.set(e,n);}
 if(e.getAttribute('data-ferrow-ref')!==String(n))e.setAttribute('data-ferrow-ref',n);return n;};
var __KIND={A:'link',BUTTON:'button',SUMMARY:'button',SELECT:'select',TEXTAREA:'field'};
var __ACT=/^(button|link|tab|menuitem|menuitemcheckbox|menuitemradio|checkbox|radio|switch|option|combobox|textbox|searchbox|slider|spinbutton|treeitem)$/;
// What an element is to a user: '' = nothing to act on.
var __kind=function(e,st,up){var t=e.tagName,r=(e.getAttribute('role')||'').toLowerCase();
 if(t==='INPUT'){var y=e.type;return y==='hidden'?'':/^(submit|button|reset|image)$/.test(y)?'button':/^(checkbox|radio|file|range|color)$/.test(y)?y:y==='text'?'field':y+' field';}
 if(e.isContentEditable&&!(e.parentElement&&e.parentElement.isContentEditable))return 'editor';
 if(__ACT.test(r))return r==='textbox'||r==='searchbox'?'field':r;
 if(t==='A'&&!e.hasAttribute('href')&&!e.hasAttribute('onclick')&&st.cursor!=='pointer')return '';
 if(__KIND[t])return __KIND[t];
 if(e.hasAttribute('onclick')||(st.cursor==='pointer'&&up!=='pointer'&&t!=='LABEL'&&!e.isContentEditable))return 'clickable';
 return '';};
var __short=function(t,n){t=__norm(t);return t.length>n?t.slice(0,n-1)+'…':t;};
// A name also for icon buttons: label, text, picture, tooltip, then the address or a telling class.
var __called=function(e,kind){var t=__short(__name(e)||'',160);if(t)return t;if(/field|select|editor|checkbox|radio|file|range|slider|combobox|spin/.test(kind))t=e.getAttribute('placeholder')||e.getAttribute('title')||__label(e)||e.getAttribute('name')||e.id;
 else{var p=e.querySelector('img[alt]:not([alt=""]),[aria-label],[title],svg title');t=e.innerText||e.getAttribute('title')||(p&&(p.getAttribute('alt')||p.getAttribute('aria-label')||p.getAttribute('title')||p.textContent))||'';
  if(!__norm(t)){var u=e.getAttribute('href'),c=(e.id+' '+(typeof e.className==='string'?e.className:'')+' '+((e.querySelector('[class*=icon],use,i')||{getAttribute:function(){return ''}}).getAttribute('class')||''));
   if(u&&u.charAt(0)!=='#'&&!/^javascript:/i.test(u))t='to '+u.replace(/^https?:\/\/[^/]+(?=\/.)/,'').slice(0,60);else{c=c.match(/(close|menu|search|next|prev|play|pause|edit|delete|remove|add|share|like|settings|copy|download|upload|send|back|more|expand|collapse|user|account|cart|home|filter|sort|info|help|vote|star)/i);if(c)t='icon '+c[1].toLowerCase();}}}
 return __short(t,160);};
var __state=function(e,kind){var s='';if(e.disabled||e.getAttribute('aria-disabled')==='true')s+=' (disabled)';
 if(kind==='checkbox'||kind==='radio'||kind==='switch'||kind==='menuitemcheckbox'||kind==='menuitemradio'){var c=__checked(e);s+=c?' (checked)':' (unchecked)';}
 else if(e.getAttribute('aria-pressed')==='true')s+=' (pressed)';
 if(e.getAttribute('aria-selected')==='true'||(/^(link|tab)$/.test(kind)&&e.getAttribute('aria-current')&&e.getAttribute('aria-current')!=='false'))s+=' (selected)';
 var x=e.tagName==='SUMMARY'?String(!!(e.parentElement&&e.parentElement.open)):e.getAttribute('aria-expanded');if(x==='true')s+=' (open)';else if(x==='false')s+=' (closed)';
 if(e.required||e.getAttribute('aria-required')==='true')s+=' (required)';if(e.getAttribute('aria-invalid')==='true')s+=' (invalid)';
 if(__focus()===e&&/field|editor|select|combobox/.test(kind))s+=' (focused)';return s;};
var __token=function(e,kind,o){var n=__num(e),name=__called(e,kind),s='['+n+' '+kind+(name?': '+name:'');
 if(e.tagName==='SELECT'){var all=[].slice.call(e.options);s+=' = "'+__short(e.selectedOptions[0]?[].map.call(e.selectedOptions,function(x){return x.text}).join(', '):'',80)+'" of '+all.slice(0,12).map(function(x){return __short(x.text,40)}).join(' | ')+(all.length>12?' | … '+(all.length-12)+' more':'');}
 else if(e.tagName==='INPUT'||e.tagName==='TEXTAREA'){if(e.type==='password')s+=e.value?' = (filled)':'';else if(e.type==='file')s+=e.files&&e.files.length?' = '+[].map.call(e.files,function(f){return f.name}).join(', '):'';
  else if(!/^(checkbox|radio|submit|button|reset|image)$/.test(e.type)&&e.value)s+=' = "'+__short(e.value,120)+'"';}
 else if(kind==='editor'&&__norm(e.innerText))s+=' = "'+__short(e.innerText,200)+'"';
 s+=__state(e,kind);if(o.links&&kind==='link'&&e.href)s+=' -> '+(e.origin===location.origin?e.pathname+e.search+e.hash:e.href).slice(0,200);return s+']';};
// The page as text in reading order, with what can be used in place: [12 button: Save]. Covers open
// shadow roots and same-origin frames. o = {root, show: all|elements|text, links, view (only what is on the screen), brief (long navigation and footer in one line)}.
var __outline=function(o){var lines=[],cur='',nodes=0,el=o.show==='elements',plain=o.show==='text',gone=false;
 var flush=function(){var t=cur.replace(/[ \t\u00a0]+/g,' ').trim();cur='';if(t&&t!=='-'&&!/^#+$/.test(t)&&!/^[|\s]+$/.test(t))lines.push(t);};
 var inView=function(r){return r.bottom>0&&r.top<innerHeight&&r.right>0&&r.left<innerWidth;};
 var kids=function(n){if(n.shadowRoot)return n.shadowRoot.childNodes;if(n.tagName==='SLOT'){var a=n.assignedNodes({flatten:true});if(a.length)return a;}return n.childNodes;};
 var acts=function(e){return !!e.querySelector('a[href],button,input:not([type=hidden]),select,textarea,[role=button],[role=link],[role=checkbox],[contenteditable=true]');};
 var walk=function(n,up,pre,off){if(++nodes>60000)return;
  if(n.nodeType===3){if(el||gone)return;var t=n.nodeValue;if(!t||!t.trim()){if(!pre&&t)cur+=' ';return;}
   if(o.view&&!pre){var g=n.ownerDocument.createRange();g.selectNodeContents(n);var b=g.getBoundingClientRect();if(!inView({top:b.top+off.y,bottom:b.bottom+off.y,left:b.left+off.x,right:b.right+off.x}))return;}
   if(pre){var q=t.split('\n');for(var k=0;k<q.length;k++){if(k){lines.push(cur);cur='';}cur+=q[k];}}else cur+=t.replace(/\s+/g,' ');return;}
  if(n.nodeType!==1)return;var tag=n.tagName.toUpperCase();
  if(/^(SCRIPT|STYLE|NOSCRIPT|TEMPLATE|HEAD|META|LINK|OBJECT|AUDIO|CANVAS|MATH)$/.test(tag))return;
  var w=n.ownerDocument.defaultView||window,st=w.getComputedStyle(n);if(st.display==='none')return;
  var file=tag==='INPUT'&&n.type==='file';
  if(n.getAttribute('aria-hidden')==='true'&&!file&&!n.contains(n.ownerDocument.activeElement))return;
  if(tag==='BR'){if(pre){lines.push(cur);cur='';}else flush();return;}
  if(tag==='IMG'){if(!el&&__norm(n.alt)&&__vis(n)&&(!o.view||inView(n.getBoundingClientRect())))cur+=' (image: '+__short(n.alt,120)+') ';return;}
  if(tag==='SVG'){var tt=n.querySelector('title');if(tt&&!el)cur+=' (image: '+__short(tt.textContent,80)+') ';return;}
  if(tag==='IFRAME'||tag==='FRAME'){var d=null;try{d=n.contentDocument}catch(_){}flush();var fr=n.getBoundingClientRect();if(!__vis(n))return;
   if(d&&d.body){lines.push('--- frame'+(n.title?': '+__short(n.title,60):'')+' ---');walk(d.body,'',false,{x:off.x+fr.left+n.clientLeft,y:off.y+fr.top+n.clientTop});flush();lines.push('--- end of frame ---');}
   else if(!el)lines.push('(frame of another site: '+__short((n.title?n.title+' ':'')+(n.src||''),120)+')');return;}
  var hidden=st.visibility==='hidden'||st.visibility==='collapse',kind=plain&&tag!=='A'?'':(hidden&&!file)?'':__kind(n,st,up);
  if(plain&&tag==='A'){kind='';var at=cur.length;walkKids(n,st,pre,off);var lt=__norm(cur.slice(at));if(o.links&&lt&&n.href&&!/^javascript:/.test(n.href))cur=cur.slice(0,at)+' ['+lt+']('+n.href.slice(0,300)+') ';return;}
  if(kind){var r=n.getBoundingClientRect(),seen=file||(r.width>=1&&r.height>=1);if(o.view&&seen&&!inView({top:r.top+off.y,bottom:r.bottom+off.y,left:r.left+off.x,right:r.right+off.x}))seen=false;
   if(seen&&!file&&r.width<2&&r.height<2&&n.labels&&n.labels.length&&__vis(n.labels[0]))return;
   if(seen){var nest=/^(clickable|option|treeitem|menuitem|link|button|tab)$/.test(kind)&&n.tagName!=='SELECT'&&(acts(n)||(kind==='clickable'&&(n.childElementCount>3||(n.textContent||'').length>160)));
    if(nest){cur+=(el&&cur?'\n':' ')+'['+__num(n)+' '+kind+__state(n,kind)+'] ';if(el)flush();}
    else{var tk=__token(n,kind,o)+(file&&!__vis(n)?' (hidden file input: use upload_file)':'');if(el){flush();cur=tk;flush();}else cur+=' '+tk+' ';return;}}
   else if(!r.width&&!n.childElementCount)return;}
  if(n.id==='__ferrow_marks')return;
  // A label that only names its field is part of the field's [..]; for a control that is drawn by its label, the label is the control.
  if(tag==='LABEL'&&n.control&&!plain){var ct=n.control,ck=__kind(ct,w.getComputedStyle(ct),''),inn=n.contains(ct),own=__norm(n.innerText),big=ct.getBoundingClientRect();
   if(ck&&ct.type!=='file'&&!n.querySelector('a[href],button')&&(!inn||n.querySelectorAll('input:not([type=hidden]),select,textarea').length<2)){
    if(big.width<2||big.height<2||w.getComputedStyle(ct).visibility==='hidden'||w.getComputedStyle(ct).display==='none'){if(/^(checkbox|radio)$/.test(ck)&&__vis(n)){cur+=' ['+__num(n)+' '+ck+(own?': '+__short(own,160):'')+__state(ct,ck)+'] ';return;}}
    else if(inn){walk(ct,st.cursor,pre,off);return;}
    else if(own&&own===__called(ct,ck)){if(block0(st))flush();return;}}}
  walkKids(n,st,pre,off);};
 var block0=function(st){return !/^(inline|contents)/.test(st.display);};
 var walkKids=function(n,st,pre,off){var tag=n.tagName.toUpperCase(),h=/^H[1-6]$/.test(tag)?+tag[1]:(n.getAttribute('role')==='heading'?+(n.getAttribute('aria-level')||2):0);
  var cell=tag==='TD'||tag==='TH',block=!cell&&!/^(inline|contents|ruby)/.test(st.display)||h||tag==='TR'||tag==='LI'||tag==='P';
  var land=el?'':tag==='DIALOG'||/^(dialog|alertdialog)$/.test(n.getAttribute('role')||'')?'dialog':tag==='NAV'?'navigation':tag==='MAIN'?'main':tag==='FOOTER'&&!n.closest('article,main')?'footer':'';
  if(o.brief&&(land==='navigation'||land==='footer')){var ls=[].filter.call(n.querySelectorAll('a[href],button'),__vis);if(ls.length>8){flush();lines.push('('+land+(n.getAttribute('aria-label')?' "'+__short(n.getAttribute('aria-label'),40)+'"':'')+': '+ls.length+' links and buttons, such as '+ls.slice(0,6).map(function(x){return __called(x,'link')}).filter(Boolean).join(', ')+')');return;}}
  if(block)flush();if(land&&!plain){var at=lines.length;lines.push('--- '+land+(n.getAttribute('aria-label')?': '+__short(n.getAttribute('aria-label'),60):'')+' ---');}
  if(h)cur='#'.repeat(Math.min(6,Math.max(1,h)))+' ';else if(tag==='LI')cur='- ';else if(cell&&__norm(cur))cur+=' | ';
  var code=!el&&!pre&&/^(PRE)$/.test(tag);if(code){lines.push('```');cur='';}
  var was=gone,c=kids(n);for(var i=0;i<c.length;i++){gone=st.visibility!=='visible';walk(c[i],st.cursor,pre||code,off);}gone=was;
  if(code){if(cur.trim())lines.push(cur);cur='';while(lines.length&&!lines[lines.length-1].trim())lines.pop();if(lines[lines.length-1]==='```')lines.pop();else lines.push('```');}
  if(block)flush();if(land&&!plain&&lines.length===at+1)lines.pop();};
 walk(o.root||document.body||document.documentElement,'',false,o.root?__off(o.root):{x:0,y:0});flush();
 // The same link twice in a row (picture and title) stays; empty and doubled text lines go.
 return lines.filter(function(l,i){return l!==lines[i-1]||l.charAt(0)==='['||l==='```'});};
var __snapshot=function(o){var root=null;if(o.at){root=__pick(o.at);if(root.error)return root;}
 var lines=__outline({root:root,show:o.show,links:o.links,view:o.view,brief:o.brief}),all=lines.join('\n'),from=Math.min(o.from||0,all.length),out=all.slice(from,from+o.max);
 if(from+out.length<all.length){var cut=out.lastIndexOf('\n');if(cut>o.max*0.5)out=out.slice(0,cut);}var end=from+out.length;
  var y=Math.round(scrollY),h=Math.max(0,document.documentElement.scrollHeight-innerHeight);
 return 'Address: '+location.href+'\nTitle: '+document.title+(h?'\nScrolled: '+y+' of '+h+' px':'')+(from?'\nFrom character '+from+':':'')+'\n\n'+(out||'(nothing to read: the page may still be loading, or it draws on a canvas: use screenshot)')+(end<all.length?'\n... '+(all.length-end)+' more characters: read_page with from='+end+', or a part of the page with selector.':'');};
// Is the page at rest? `moved` = something happened since __before.
var __rest=function(){var w=H0.watch;if(!w){w=H0.watch={at:performance.now(),moved:false};try{new MutationObserver(function(){w.at=performance.now();w.moved=true}).observe(document,{childList:true,characterData:true,subtree:true,attributes:true,attributeFilter:['class','style','hidden','open','value','checked','disabled','aria-expanded','aria-hidden','aria-checked','aria-selected']})}catch(_){}}
 return{r:document.readyState,since:performance.now()-w.at,moved:w.moved||(H0.open||0)>0,open:H0.open||0};};
// Names closest to what was not found.
var __near=function(want){var ws=String(want).toLowerCase().match(/[\p{L}\p{N}]{2,}/gu)||[];if(!ws.length)return '';var all=[];
 __roots().forEach(function(r){var e=r.querySelectorAll('a[href],button,input:not([type=hidden]),select,textarea,summary,[role],[onclick]');for(var i=0;i<e.length&&all.length<3000;i++)if(__vis(e[i])){var k=__kind(e[i],getComputedStyle(e[i]),'');if(!k)continue;
  var n=(__called(e[i],k)+' '+(e[i].placeholder||'')).toLowerCase(),c=0;var nw=n.match(/[\p{L}\p{N}]+/gu)||[];ws.forEach(function(w){if(nw.indexOf(w)>=0)c+=3;else if(nw.some(function(x){return x.length>2&&(x.indexOf(w)===0||w.indexOf(x)===0||(w.length>4&&x.slice(0,4)===w.slice(0,4)))}))c+=2;});if(c)all.push([c,e[i],k]);}});
 return all.sort(function(a,b){return b[0]-a[0]}).slice(0,5).map(function(x){return __token(x[1],x[2],{})}).join(' ');};
// Frames with the numbers of what can be used, for a screenshot.
var __marks=function(on){var old=document.getElementById('__ferrow_marks');if(old)old.remove();if(!on)return 0;
 var items=[];__outline({show:'elements',view:true});__roots().forEach(function(r){var e=r.querySelectorAll('[data-ferrow-ref]');for(var i=0;i<e.length;i++)if(__shown(e[i])&&H0.nums.get(e[i]))items.push(e[i]);});
 var box=document.createElement('div');box.id='__ferrow_marks';box.style.cssText='position:fixed;inset:0;z-index:2147483647;pointer-events:none;margin:0;padding:0;border:0;background:none;display:block';
 var col=['#d6225f','#0a66d6','#0b8043','#b35a00','#7a2bd1'];items.forEach(function(e){var b=e.getBoundingClientRect(),o=__off(e),x=b.left+o.x,y=b.top+o.y;if(x+b.width<0||y+b.height<0||x>innerWidth||y>innerHeight)return;var n=H0.nums.get(e),c=col[n%5];
  var f=document.createElement('div');f.style.cssText='position:absolute;box-sizing:border-box;border:1.5px solid '+c+';left:'+x+'px;top:'+y+'px;width:'+b.width+'px;height:'+b.height+'px';
  var t=document.createElement('span');t.textContent=n;t.style.cssText='position:absolute;left:'+Math.max(0,x-1)+'px;top:'+Math.max(0,y-(y>12&&b.height<30?12:0))+'px;background:'+c+';color:#fff;font:bold 11px/13px Arial,sans-serif;padding:0 3px;border-radius:2px';box.appendChild(f);box.appendChild(t);});
 document.documentElement.appendChild(box);return items.length;};
// What an action changed: __before keeps the page's lines, __after answers the new and gone ones.
var __before=function(){__rest();H0.watch.moved=false;H0.last=__outline({});H0.act=(H0.act||0)+1;return H0.act;};
var __after=function(act,max){if(H0.act!==act){H0.last=__outline({});var t=__outline({brief:true}).join('\n');return{page:true,text:t.length>max?t.slice(0,Math.max(t.lastIndexOf('\n',max),max*0.5|0))+'\n... '+(t.length-max)+' more characters: read_page':t};}
 var a=H0.last||[],b=__outline({}),had=new Map(),has=new Map();H0.last=b;a.forEach(function(l){had.set(l,(had.get(l)||0)+1)});b.forEach(function(l){has.set(l,(has.get(l)||0)+1)});
 var add=b.filter(function(l){var n=had.get(l)||0;if(n){had.set(l,n-1);return false}return l!=='```'}),gone=a.filter(function(l){var n=has.get(l)||0;if(n){has.set(l,n-1);return false}return l!=='```'});
 var clip=function(x,m){var o=[],n=0;for(var i=0;i<x.length&&n+x[i].length<=m;i++){o.push(x[i]);n+=x[i].length+1;}if(!o.length&&x.length)o.push(x[0].slice(0,m));return o.join('\n')+(x.length>o.length?'\n... '+(x.length-o.length)+' more lines':'');};
 return{add:add.length?clip(add,max):'',gone:gone.length?clip(gone,add.length?Math.min(400,max/4):Math.min(800,max/2)):''};};
var __find=function(sp,limit){var hits=__match(sp);if(hits.error)return hits;if(!hits.length)return 'Nothing matches.';
var out=[];for(var i=0;i<hits.length&&i<limit;i++){var e=hits[i],r=__num(e);out.push(__desc(e,r)+(__vis(e)?'':' (not visible)'));}
return out.join('\n')+(hits.length>limit?'\n... '+(hits.length-limit)+' more':'');};
var __key=function(key,m){var e=__focus();
var w=e.ownerDocument.defaultView||window,codes={Enter:13,Escape:27,Tab:9,Backspace:8,ArrowUp:38,ArrowDown:40,ArrowLeft:37,ArrowRight:39,PageUp:33,PageDown:34,Home:36,End:35,Delete:46,' ':32};
var kc=codes[key]||(key.length===1?key.toUpperCase().charCodeAt(0):0),k={key:key,code:key.length===1?'Key'+key.toUpperCase():key,keyCode:kc,which:kc,bubbles:true,cancelable:true,ctrlKey:m.ctrl,shiftKey:m.shift,altKey:m.alt,metaKey:m.meta};
var go=e.dispatchEvent(new w.KeyboardEvent('keydown',k)),mod=m.ctrl||m.meta;if((key.length===1&&!mod)||key==='Enter')e.dispatchEvent(new w.KeyboardEvent('keypress',k));e.dispatchEvent(new w.KeyboardEvent('keyup',k));
if(!go)return 1;var isF='value' in e&&e.tagName!=='SELECT'&&e.tagName!=='BUTTON',proto=e.tagName==='TEXTAREA'?w.HTMLTextAreaElement.prototype:w.HTMLInputElement.prototype;
function setv(v){var d=Object.getOwnPropertyDescriptor(proto,'value');d.set.call(e,v);e.dispatchEvent(new w.Event('input',{bubbles:true}));}
if(mod&&key.toLowerCase()==='a'){if(isF&&e.select)e.select();else e.ownerDocument.execCommand('selectAll');}
else if(mod){}
else if(key==='Enter'&&e.form&&e.tagName==='INPUT'){if(e.form.requestSubmit)e.form.requestSubmit();else e.form.submit();}
else if(key==='Tab'){var f=[].slice.call(e.ownerDocument.querySelectorAll('a[href],button,input,select,textarea,[tabindex]:not([tabindex="-1"])')).filter(function(x){return !x.disabled&&x.getClientRects().length});var i=f.indexOf(e);if(f.length)f[(i+(m.shift?f.length-1:1))%f.length].focus();}
else if((key==='Backspace'||key==='Delete')&&isF&&e.value){var a=e.selectionStart,b=e.selectionEnd;if(a!=null&&a!==b)setv(e.value.slice(0,a)+e.value.slice(b));else if(key==='Backspace')setv(e.value.slice(0,-1));}
else if((key==='Backspace'||key==='Delete')&&e.isContentEditable)e.ownerDocument.execCommand(key==='Backspace'?'delete':'forwardDelete');
else if(key.length===1&&isF)setv(e.value+key);
else if(key.length===1&&e.isContentEditable)e.ownerDocument.execCommand('insertText',false,key);
else if(key==='PageDown')scrollBy(0,innerHeight*0.8);else if(key==='PageUp')scrollBy(0,-innerHeight*0.8);else if(key==='Home'&&!isF)scrollTo(0,0);else if(key==='End'&&!isF)scrollTo(0,document.documentElement.scrollHeight);
return 1;};
// A script's answer; a promise is kept until `__take` asks for it.
var __give=function(v){if(v&&typeof v.then==='function'){var p=H0.p=H0.p||{},k='p'+(H0.pn=(H0.pn||0)+1);p[k]={};v.then(function(r){p[k]={d:1,v:r}},function(e){p[k]={d:1,e:String(e&&e.message||e)}});return{p:k};}return{v:v===undefined?null:v};};
var __take=function(k){var r=H0.p&&H0.p[k];if(!r)return{error:'The page changed while the script ran.'};if(!r.d)return{w:1};delete H0.p[k];if(r.e!=null)return{error:r.e};return{v:r.v===undefined?null:r.v};};
