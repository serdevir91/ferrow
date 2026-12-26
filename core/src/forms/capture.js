// Page script, top frame only: tells which kind of form a used field belongs to, and what was in a
// complete payment or address form when it was sent. `post` = the platform's way to the browser.
// The security code (CVC) is never read.
if(window.top!==window||window.__ferrowFormOn||!/^https?:$/.test(location.protocol))return;
Object.defineProperty(window,'__ferrowFormOn',{value:1});
var last='',act=0;
function val(l,t){var f=l.filter(function(x){return x.t===t&&x.e.value})[0];return f?f.e.value.trim().slice(0,300):''}
function shown(l,t){var f=l.filter(function(x){return x.t===t&&x.e.value})[0];if(!f)return '';
 if(f.e.tagName!=='SELECT')return f.e.value.trim().slice(0,300);var o=f.e.options[f.e.selectedIndex];return f.e.selectedIndex>=0&&o&&o.value?o.text.trim().slice(0,300):''}
function luhn(d){for(var s=0,i=0;i<d.length;i++){var x=+d[d.length-1-i];if(i%2){x*=2;if(x>9)x-=9}s+=x}return s%10===0}
function pickCard(l){var num=l.filter(function(f){return f.t==='number'}).map(function(f){return f.e.value}).join('').replace(/\D/g,'');
 if(num.length<12||num.length>19||!luhn(num))return null;
 var m=val(l,'month'),y=val(l,'year'),x=val(l,'exp');
 if(x){var p=/^(\d{4})-(\d\d?)$/.exec(x);if(p){y=p[1];m=p[2]}else{p=/^(\d\d?)\D+(\d{2}|\d{4})$/.exec(x)||/^(\d\d)(\d{2}|\d{4})$/.exec(x);if(p){m=p[1];y=p[2]}}}
 if(m&&!/^\d+$/.test(m)){var s=l.filter(function(f){return f.t==='month'})[0].e,o=s.selectedIndex;m=s.options?String(s.options.length===13?o:o+1):''}
 y=y.replace(/\D/g,'');m=m.replace(/\D/g,'');if(y.length===2)y='20'+y;
 if(!(+m>=1&&+m<=12)||y.length!==4)return null;
 if(l.some(function(f){return f.t==='csc'&&!f.e.value}))return null;
 return {number:num,month:String(+m),year:y,name:val(l,'ccname')||(val(l,'ccfirst')+' '+val(l,'cclast')).trim()}}
function pickAddress(l){var street=val(l,'street')||[val(l,'line1'),val(l,'line2'),val(l,'line3')].filter(Boolean).join('\n'),
 d={name:val(l,'name')||(val(l,'first')+' '+val(l,'last')).trim(),company:val(l,'company'),street:street,district:shown(l,'district'),city:shown(l,'city'),region:shown(l,'region'),
  postal:val(l,'postal'),country:countryCode(val(l,'country'))||countryCode(shown(l,'country')),phone:val(l,'phone'),email:val(l,'email')};
 return d.name&&d.street&&(d.city||d.postal)?d:null}
function sent(s){var l=fields(s),c,a;if(l.length<3)return;
 if(has(l,'number')&&(c=pickCard(l)))give('card',c);
 if((has(l,'street')||has(l,'line1'))&&(a=pickAddress(l)))give('address',a)}
function give(kind,d){var j=JSON.stringify(d);if(j===last)return;last=j;post({k:'sent',ext:kind,data:j})}
function used(e,click){var t=e&&e.tagName&&/^(INPUT|SELECT|TEXTAREA)$/.test(e.tagName)?type(e):'';if(!t)return;var k=kindOf(fields(scopeOf(e)),t);if(k)post({k:'used',ext:k,on:!!click})}
document.addEventListener('focusin',function(e){used(e.target,false)},true);
document.addEventListener('focusout',function(e){if(e.target&&/^(INPUT|SELECT|TEXTAREA)$/.test(e.target.tagName||''))post({k:'left'})},true);
document.addEventListener('click',function(e){var t=e.target;act=0;if(!t||!t.closest)return;
 if(/^(INPUT|SELECT|TEXTAREA)$/.test(t.tagName)&&!/^(submit|button|image)$/.test(t.type)){if(e.isTrusted)used(t,true);return}
 if(t.closest('a[href]')&&!/^(#|javascript:)/i.test(t.closest('a[href]').getAttribute('href')))return;
 act=Date.now();var b=t.closest('button,input[type=submit],input[type=button],input[type=image],[role=button]');if(b)sent(scopeOf(b))},true);
document.addEventListener('submit',function(e){sent(e.target)},true);
document.addEventListener('keydown',function(e){if(e.key==='Enter'&&e.target&&e.target.tagName==='INPUT'){act=Date.now();sent(scopeOf(e.target))}},true);
window.addEventListener('pagehide',function(){if(Date.now()-act<10000)sent(document)},true);
