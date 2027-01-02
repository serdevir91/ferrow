// Runs at document start in every page tab: keeps the last 300 console messages, script errors and
// fetch/XHR requests for console_logs/network_log, and answers alert/confirm/prompt itself once an
// AI agent has touched the tab (`mode` set by agent_page.js or handle_dialogs), so a dialog never blocks it.
(function(){if(window.__ferrowHook)return;var H={log:[],net:[],dlg:[],n:0,mode:null,ev:{}};
try{Object.defineProperty(window,'__ferrowHook',{value:H,enumerable:false})}catch(_){window.__ferrowHook=H}
// Requests on their way (H.open), and the text of answers once an agent works in the tab.
H.open=0;function keep(x,type,read){if(!H.mode||!/json|text|xml|javascript|urlencoded/i.test(type||'')||/event-stream/i.test(type))return;x.c=type;try{Promise.resolve(read()).then(function(t){x.b=String(t).slice(0,20000)},function(){})}catch(_){}}
function done(){if(H.open>0)H.open--}
// Trusted events, so a tool can tell whether its native input arrived.
['mousemove','mousedown','click','wheel','keydown','beforeinput'].forEach(function(k){addEventListener(k,function(e){if(e.isTrusted)H.ev[k]=(H.ev[k]||0)+1},{capture:true,passive:true})});
// WebKit forgets a file field that is not in the page while its file dialog is open: keep the last one.
var IP=HTMLInputElement.prototype,ic=IP.click;IP.click=function(){if(this.type==='file')H.file=this;return ic.apply(this,arguments)};
function push(a,x){x.i=++H.n;a.push(x);if(a.length>300)a.shift();}
function str(a){try{return typeof a==='string'?a:a instanceof Error?a.message:JSON.stringify(a)}catch(_){return String(a)}}
['log','info','warn','error','debug'].forEach(function(k){var o=console[k];if(!o)return;console[k]=function(){try{push(H.log,{k:k==='info'||k==='debug'?'log':k,m:[].map.call(arguments,str).join(' ').slice(0,2000)})}catch(_){}return o.apply(this,arguments)}});
addEventListener('error',function(e){if(e.message)push(H.log,{k:'error',m:e.message+(e.filename?' @ '+e.filename+':'+e.lineno:'')})},true);
addEventListener('unhandledrejection',function(e){push(H.log,{k:'error',m:'Unhandled rejection: '+str(e.reason)})});
var f=window.fetch;if(f)window.fetch=function(i,o){var u=typeof i==='string'?i:(i&&i.url)||String(i),m=((o&&o.method)||(i&&i.method)||'GET').toUpperCase(),s=Date.now();
 H.open++;return f.apply(this,arguments).then(function(r){done();var x={m:m,u:u,s:r.status,ms:Date.now()-s};push(H.net,x);if(+(r.headers.get('content-length')||0)<2e6)keep(x,r.headers.get('content-type'),function(){return r.clone().text()});return r},function(e){done();push(H.net,{m:m,u:u,s:0,e:str(e),ms:Date.now()-s});throw e})};
var X=XMLHttpRequest.prototype,op=X.open,sd=X.send;X.open=function(m,u){this.__fr={m:String(m).toUpperCase(),u:String(u)};return op.apply(this,arguments)};
X.send=function(){var x=this,s=Date.now();H.open++;x.addEventListener('loadend',function(){done();if(!x.__fr)return;var n={m:x.__fr.m,u:x.__fr.u,s:x.status,ms:Date.now()-s};push(H.net,n);if(!x.responseType||x.responseType==='text'||x.responseType==='json')keep(n,x.getResponseHeader('content-type'),function(){return x.responseType==='json'?JSON.stringify(x.response):x.responseText})},{once:true});return sd.apply(this,arguments)};
['alert','confirm','prompt'].forEach(function(k){var o=window[k];window[k]=function(msg,def){if(!H.mode)return o.apply(window,arguments);push(H.dlg,{k:k,m:String(msg===undefined?'':msg).slice(0,500)});
 if(k==='confirm')return H.mode.accept!==false;if(k==='prompt')return H.mode.accept===false?null:(H.mode.text!=null?H.mode.text:(def==null?'':String(def)));}});})();
