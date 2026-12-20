//! Page scripts of the password manager (same logic as Android's `PasswordUi.kt`). The page script
//! only sends: which login field is used and what was typed into a submitted form. A saved password
//! reaches a page only through [`fill`], run by the shell after the user picked a login.

/// Finding the fields of a login form; shared by both scripts.
const HELPERS: &str = r#"
function vis(e){if(!e||e.disabled||e.type==='hidden')return false;return e.getClientRects().length>0&&(e.offsetWidth>0||e.offsetHeight>0)}
function arr(l){return Array.prototype.slice.call(l)}
function scopeOf(el){return (el&&(el.form||(el.closest&&el.closest('form'))))||document}
function pws(s){return arr((s||document).querySelectorAll('input[type=password]')).filter(vis)}
function texty(i){var t=(i.getAttribute('type')||'text').toLowerCase();return t==='text'||t==='email'||t==='tel'}
function auto(i){return (i.getAttribute('autocomplete')||'').toLowerCase()}
function looksUser(i){var a=auto(i);if(a.indexOf('username')>=0||a==='email')return true;
 if((i.getAttribute('type')||'').toLowerCase()==='email')return true;
 var n=((i.name||'')+' '+(i.id||'')+' '+(i.getAttribute('placeholder')||'')+' '+(i.getAttribute('aria-label')||'')).toLowerCase();
 return /user|e-?mail|login|account|identifier|signin|kullan|posta/.test(n)}
function userIn(s,pw){var ins=arr((s||document).querySelectorAll('input')).filter(vis);
 for(var i=0;i<ins.length;i++){var a=auto(ins[i]);if(texty(ins[i])&&(a.indexOf('username')>=0||a==='email'))return ins[i]}
 var idx=pw?ins.indexOf(pw):ins.length;for(var j=idx-1;j>=0;j--)if(texty(ins[j]))return ins[j];return null}
"#;

/// Top frame only, once per document. Messages: `{t:'pw', k:'submit', data:[user, password]}` and
/// `{t:'pw', k:'field', ext:'click' for a real click, on: new-password field}`.
const CAPTURE: &str = r#"
if(window.top!==window||window.__ferrowPwOn||!/^https?:$/.test(location.protocol))return;
Object.defineProperty(window,'__ferrowPwOn',{value:1});
var KEY='__ferrowPwUser',last='';
function post(o){o.t='pw';if(window.ipc)window.ipc.postMessage(JSON.stringify(o))}
function remember(s){var u=userIn(s,null);if(u&&u.value)try{sessionStorage.setItem(KEY,u.value)}catch(e){}}
function pick(s){var list=pws(s).filter(function(p){return p.value});if(!list.length)return null;
 var pw=list.length===3?list[1]:list[list.length-1],u=userIn(s,list[0]),user=u&&u.value?u.value:'';
 if(!user)try{user=sessionStorage.getItem(KEY)||''}catch(e){}
 return [user,pw.value]}
function submit(s){var c=pick(s);if(!c)return;var k=c[0]+'\n'+c[1];if(k===last)return;last=k;post({k:'submit',data:JSON.stringify(c)})}
document.addEventListener('submit',function(e){var f=e.target;if(pws(f).length)submit(f);else remember(f)},true);
document.addEventListener('click',function(e){var t=e.target;
 if(t&&t.tagName==='INPUT'&&e.isTrusted)field(t,true);
 var b=t&&t.closest?t.closest('button,input[type=submit],input[type=button],input[type=image],[role=button]'):null;
 if(!b)return;var s=scopeOf(b);if(pws(s).some(function(p){return p.value}))submit(s);else if(s!==document)remember(s)},true);
document.addEventListener('keydown',function(e){if(e.key!=='Enter')return;var t=e.target;if(!t||t.tagName!=='INPUT')return;
 var s=scopeOf(t);if(t.type==='password')submit(s);else remember(s)},true);
window.addEventListener('pagehide',function(){submit(document)},true);
function field(t,click){if(!t||t.tagName!=='INPUT')return;var isPw=t.type==='password',p=pws(scopeOf(t));
 if(!isPw){if(!texty(t))return;var u=p.length?userIn(scopeOf(t),p[0]):null;if(u!==t&&!looksUser(t))return}
 post({k:'field',ext:click?'click':'',on:isPw&&(auto(t)==='new-password'||p.length>=2)})}
document.addEventListener('focusin',function(e){field(e.target,false)},true);
function scan(){if(document.activeElement&&document.activeElement.tagName==='INPUT')field(document.activeElement,false);else field(pws(document)[0],false)}
if(document.readyState==='loading')document.addEventListener('DOMContentLoaded',scan);else scan();
"#;

/// `origin`, user, password, generated. Looks at the page's origin and frame again before it
/// touches a field, and refuses a document in which an AI agent ran its own code.
const FILL: &str = r#"
if(window.top!==window||location.origin!==o)return 'moved';
if(window.__ferrowTouched)return 'touched';
function set(el,v){if(!el)return;try{el.focus()}catch(e){}
 Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(el,v);
 el.dispatchEvent(new Event('input',{bubbles:true}));el.dispatchEvent(new Event('change',{bubbles:true}))}
var a=document.activeElement;if(a&&a.tagName!=='INPUT')a=null;
var s=scopeOf(a),list=pws(s);if(!list.length&&s!==document){s=document;list=pws(s)}
try{Object.defineProperty(window,'__ferrowFilled',{value:1})}catch(e){}
if(gen){var t=list.filter(function(x){return auto(x)!=='current-password'});if(list.length===3)t=[list[1],list[2]];
 t=t.length?t:list;t.forEach(function(x){set(x,p)});return t.length?'ok':'none'}
var pw=(a&&a.type==='password')?a:list[0];
if(pw){var uf=userIn(s,pw);if(uf&&u)set(uf,u);set(pw,p);return 'ok'}
if(a&&u&&texty(a)){set(a,u);return 'user'}
return 'none';
"#;

/// Runs first in an agent's `evaluate`: the document is marked for good (not writable, not deletable).
pub const TOUCHED: &str = "try{Object.defineProperty(window,'__ferrowTouched',{value:1})}catch(_){}\n";

pub fn capture() -> String {
    format!("(function(){{{HELPERS}{CAPTURE}}})();")
}

/// Answers `ok`, `user` (two-step login: only the name), `none`, `moved` or `touched`.
pub fn fill(origin: &str, user: &str, pass: &str, generated: bool) -> zeroize::Zeroizing<String> {
    let q = |s: &str| serde_json::Value::from(s).to_string();
    zeroize::Zeroizing::new(format!("(function(o,u,p,gen){{{HELPERS}{FILL}}})({},{},{},{generated})", q(origin), q(user), q(pass)))
}
