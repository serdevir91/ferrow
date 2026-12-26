// Fills one card or address the user picked. `o` = the origin it was picked for, `k` = kind, `d` = fields.
// Checks the page again before it touches a field; a card only goes to a page with an encrypted connection.
if(window.top!==window||location.origin!==o)return 'moved';
if(window.__ferrowTouched)return 'touched';
if(k==='card'&&!window.isSecureContext&&!/^(localhost|127\.0\.0\.1|\[::1\])$/.test(location.hostname))return 'insecure';
function set(e,v){try{e.focus()}catch(x){}
 var p=e.tagName==='TEXTAREA'?HTMLTextAreaElement:e.tagName==='SELECT'?HTMLSelectElement:HTMLInputElement;
 Object.getOwnPropertyDescriptor(p.prototype,'value').set.call(e,v);
 e.dispatchEvent(new Event('input',{bubbles:true}));e.dispatchEvent(new Event('change',{bubbles:true}));try{e.blur()}catch(x){}}
// The option whose value or text is one of `want` (plain text); the closest one that starts like it otherwise.
function choose(e,want){var os=arr(e.options),w=want.map(function(x){return plain(String(x)).trim()}).filter(Boolean),i,j;
 for(j=0;j<w.length;j++)for(i=0;i<os.length;i++)if(plain(os[i].value).trim()===w[j]||plain(os[i].text).trim()===w[j]){set(e,os[i].value);return true}
 for(j=0;j<w.length;j++)if(w[j].length>2)for(i=0;i<os.length;i++)if(os[i].value&&plain(os[i].text).trim().indexOf(w[j])===0){set(e,os[i].value);return true}
 return false}
function put(f,v,want){if(f.e.tagName==='SELECT')return choose(f.e,want||[v]);if(!v)return false;set(f.e,v);return true}
var a=document.activeElement,s=scopeOf(a&&/^(INPUT|SELECT|TEXTAREA)$/.test(a.tagName)?a:null),l=fields(s);
function fits(l){return l.some(function(f){return k==='card'?f.t==='number':/^(street|line1|postal|city)$/.test(f.t)})}
if(!fits(l)&&s!==document)l=fields(document);
if(!fits(l))return 'none';
try{Object.defineProperty(window,'__ferrowFilled',{value:1})}catch(x){}
var n=0,ok=function(x){if(x)n++};
function split(name){var p=(name||'').trim().split(/\s+/);return p.length>1?[p.slice(0,-1).join(' '),p[p.length-1]]:[p[0],'']}
if(k==='card'){
 var mm=('0'+d.month).slice(-2),yy=d.year.slice(-2),nums=l.filter(function(f){return f.t==='number'}),nm=split(d.name);
 if(nums.length>1){var at=0;nums.forEach(function(f){var c=f.e.maxLength>0&&f.e.maxLength<12?f.e.maxLength:4;ok(put(f,d.number.slice(at,at+c)));at+=c})}
 else ok(put(nums[0],nums[0].e.maxLength>0&&nums[0].e.maxLength<=d.number.length+2||nums[0].e.type==='number'?d.number:d.number.replace(/(.{4})(?=.)/g,'$1 ')));
 l.forEach(function(f){var e=f.e,mx=e.maxLength;
  if(f.t==='ccname')ok(put(f,d.name));else if(f.t==='ccfirst')ok(put(f,nm[0]));else if(f.t==='cclast')ok(put(f,nm[1]));
  else if(f.t==='month'){var mn=['en',document.documentElement.lang,'tr'].map(function(x){try{return new Date(2020,d.month-1,5).toLocaleString(x||'en',{month:'long'})}catch(y){return ''}});ok(put(f,mm,[mm,d.month].concat(mn,mn.map(function(x){return x.slice(0,3)}))))}
  else if(f.t==='year')ok(put(f,mx===2||/^(yy|aa)$/i.test((e.placeholder||'').trim())?yy:d.year,[d.year,yy]));
  else if(f.t==='exp')ok(put(f,e.type==='month'?d.year+'-'+mm:mx===4?mm+yy:mm+(/ \/ /.test(e.placeholder||'')?' / ':'/')+(mx===7&&!/\b(yy|aa)\b/i.test(e.placeholder||'')||/yyyy|aaaa|yyy/i.test(e.placeholder||'')?d.year:yy)))})
}else{
 var parts=(d.street||'').split('\n').map(function(x){return x.trim()}).filter(Boolean),w=split(d.name),two=has(l,'line2'),
  region=d.region||(has(l,'city')&&has(l,'region')?d.city:''),city=!d.region&&has(l,'region')&&d.district&&!has(l,'district')?d.district:d.city;
 l.forEach(function(f){var v={name:d.name,first:w[0],last:w[1],company:d.company,street:parts.join(f.e.tagName==='TEXTAREA'?'\n':', '),line1:two?parts[0]:parts.join(', '),
   line2:has(l,'line3')?parts[1]:parts.slice(1).join(', '),line3:parts.slice(2).join(', '),district:d.district,city:city,region:region,postal:d.postal,phone:d.phone,email:d.email}[f.t];
  if(f.t==='country')ok(put(f,d.country&&countryNames(d.country)[0]?new Intl.DisplayNames([document.documentElement.lang||'en'],{type:'region'}).of(d.country):'',d.country?[d.country].concat(countryNames(d.country)):[]));
  else if(v)ok(put(f,v))})}
return n?'ok':'none';
