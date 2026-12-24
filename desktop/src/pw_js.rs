//! Page scripts of the password manager (same logic as Android's `PasswordUi.kt`). The page script
//! only sends: which login field is used and what was typed into a submitted form. A saved password
//! reaches a page only through [`fill`], run by the shell after the user picked a login.

/// Finding the fields of a login form; shared by both scripts.
const HELPERS: &str = r#"
var seen=null;
function vis(e){if(!e||e.disabled||e.type==='hidden')return false;return e.getClientRects().length>0&&(e.offsetWidth>0||e.offsetHeight>0)}
function arr(l){return Array.prototype.slice.call(l)}
function scopeOf(el){return (el&&(el.form||(el.closest&&el.closest('form'))))||document}
function auto(i){return (i.getAttribute('autocomplete')||'').toLowerCase()}
function names(i){return ((i.name||'')+' '+(i.id||'')+' '+(i.getAttribute('placeholder')||'')+' '+(i.getAttribute('aria-label')||'')).toLowerCase()}
// Card codes and one-time codes are often type=password, but they are no passwords.
function code(i){var a=auto(i);if(/one-time|cc-/.test(a))return true;if(/password/.test(a))return false;
 return /cvv|cvc|card.?(verif|sec|code)|security.?code|(^|[^a-z])(csc|otp|totp|2fa|mfa)|one.?time|captcha|(sms|onay|do[g\u011f]rulama|g[u\u00fc]venlik).?(code|kod)/.test(names(i))}
// `seen`: password fields that a "show password" button turned into text fields are still password fields.
function pws(s){return arr((s||document).querySelectorAll('input')).filter(function(i){
 var y=i.type==='password'||(seen&&seen.has(i));if(!y||!vis(i)||code(i))return false;if(seen)seen.add(i);return true})}
function texty(i){var t=(i.getAttribute('type')||'text').toLowerCase();return (t==='text'||t==='email'||t==='tel')&&!(seen&&seen.has(i))}
function looksUser(i){var a=auto(i),n=names(i);if(a.indexOf('username')>=0)return true;
 if(code(i)||/(^|[^a-z])(search|query|arama|zip|iban)|post(a|al)?.?(code|kod)|newsletter|b[u\u00fc]lten|subscri|abone|coupon|kupon|promo/.test(n))return false;
 return a==='email'||(i.getAttribute('type')||'').toLowerCase()==='email'||/user|e-?mail|login|account|identifier|signin|kullan|posta/.test(n)}
// The name field that belongs to password field `pw`; without one only a field that looks like a login name.
function userIn(s,pw){var ins=arr((s||document).querySelectorAll('input')).filter(vis),x=pw?ins.indexOf(pw):ins.length,j;
 for(j=x-1;j>=0;j--)if(texty(ins[j])&&auto(ins[j]).indexOf('username')>=0)return ins[j];
 for(j=x-1;j>=0;j--)if(texty(ins[j])&&looksUser(ins[j]))return ins[j];
 if(!pw)return null;
 for(j=x-1;j>=0;j--)if(texty(ins[j])&&!code(ins[j]))return ins[j];
 for(j=x+1;j<ins.length;j++)if(texty(ins[j])&&auto(ins[j]).indexOf('username')>=0)return ins[j];
 return null}
"#;

/// Top frame only, once per document. Messages `{t:'pw', ...}`: `k:'submit', data:[user, password]`,
/// then `k:'settled', on: the login was accepted`; `k:'field', ext:'click' for a real click,
/// on: new-password field, data: the name already chosen for this password`.
const CAPTURE: &str = r#"
if(window.top!==window||window.__ferrowPwOn||!/^https?:$/.test(location.protocol))return;
Object.defineProperty(window,'__ferrowPwOn',{value:1});
function post(o){o.t='pw';if(window.ipc)window.ipc.postMessage(JSON.stringify(o))}
function give(c){post({k:'submit',data:JSON.stringify(c)})}
function tell(ok){post({k:'settled',on:ok})}
function offer(neu,name,click){post({k:'field',ext:click?'click':'',on:neu,data:name})}
seen=new WeakSet();
var KEY='__ferrowPwUser',act=0,timer=0,sent=false;
function stored(){try{return sessionStorage.getItem(KEY)||''}catch(e){return ''}}
function remember(s){var u=userIn(s,null);if(u&&u.value)try{sessionStorage.setItem(KEY,u.value)}catch(e){}}
function pick(s){var list=pws(s).filter(function(p){return p.value});if(!list.length)return null;
 var pw=list.length===3?list[1]:list[list.length-1],u=userIn(s,list[0]);
 return [(u&&u.value)||stored(),pw.value]}
// Was the login accepted? Yes once the password fields are gone for 2 s, on this page or the next one.
// No when the next page asks again, or the user goes on typing or leaves by a link.
function settle(next){clearInterval(timer);var n=0,clear=0;timer=setInterval(function(){
 clear=pws(document).length?0:clear+1;
 if(next&&!clear)end(false);else if(clear>=4)end(true);else if(++n>60)clearInterval(timer)},500)}
function end(ok){clearInterval(timer);sent=false;tell(ok)}
function submit(s){var c=pick(s);if(!c)return;sent=true;give(c);settle(false)}
function denied(){if(sent&&pws(document).length)end(false)}
document.addEventListener('submit',function(e){var f=e.target;if(pws(f).length)submit(f);else remember(f)},true);
document.addEventListener('click',function(e){var t=e.target;act=0;
 if(t&&t.tagName==='INPUT'&&texty(t)||t&&t.type==='password')return;
 var a=t&&t.closest?t.closest('a[href]'):null;
 if(a&&!/^(#|javascript:)/i.test(a.getAttribute('href'))){if(e.isTrusted)denied();return}
 act=Date.now();
 var b=t&&t.closest?t.closest('button,input[type=submit],input[type=button],input[type=image],[role=button]'):null;
 if(!b)return;var s=scopeOf(b);if(pws(s).some(function(p){return p.value}))submit(s);else remember(s)},true);
document.addEventListener('keydown',function(e){if(e.key!=='Enter')return;var t=e.target;if(!t||t.tagName!=='INPUT')return;
 act=Date.now();var s=scopeOf(t);if(pws(s).indexOf(t)>=0)submit(s);else remember(s)},true);
document.addEventListener('input',function(e){if(e.isTrusted&&e.target&&e.target.tagName==='INPUT')denied()},true);
// Logins sent by a script: only right after a click that is not a link away from the form.
window.addEventListener('pagehide',function(){if(Date.now()-act<10000)submit(document)},true);
// The name already chosen on this page or the step before it, so the password step offers only that login.
function known(pw){var u=userIn(scopeOf(pw),pw);if(u&&u.value)return u.value;
 var h=arr(document.querySelectorAll('input')).filter(function(i){return i.value&&i.type!=='password'&&(auto(i).indexOf('username')>=0||i.getAttribute('type')==='email')});
 return h.length?h[0].value:u?'':stored()}
function field(t,click){if(!t||t.tagName!=='INPUT')return;var p=pws(scopeOf(t)),isPw=p.indexOf(t)>=0;
 if(!isPw){if(t.type==='password'||!texty(t)||code(t))return;var u=p.length?userIn(scopeOf(t),p[0]):null;if(u!==t&&!looksUser(t))return}
 offer(isPw&&(auto(t)==='new-password'||p.length>=2),isPw?known(t).slice(0,256):'',click)}
document.addEventListener('focusin',function(e){field(e.target,false)},true);
document.addEventListener('click',function(e){var t=e.target;if(t&&t.tagName==='INPUT'&&e.isTrusted)field(t,true)},true);
function scan(){if(document.activeElement&&document.activeElement.tagName==='INPUT')field(document.activeElement,false);else field(pws(document)[0],false)}
if(document.readyState==='loading')document.addEventListener('DOMContentLoaded',scan);else scan();
if(document.readyState==='complete')settle(true);else window.addEventListener('load',function(){if(!sent)settle(true)});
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
