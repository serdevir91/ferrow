// Finding and naming the fields of payment and address forms. Used by capture.js and fill.js.
function arr(l){return Array.prototype.slice.call(l)}
function scopeOf(el){return (el&&(el.form||(el.closest&&el.closest('form'))))||document}
// Something the user can see: an invisible field is never filled, a page could collect data with it.
function vis(e){if(!e||e.disabled||e.readOnly||e.type==='hidden')return false;var r=e.getBoundingClientRect();
 if(r.width<4||r.height<4||r.right+window.scrollX<=0||r.bottom+window.scrollY<=0)return false;
 for(var n=e,i=0;n&&n.nodeType===1&&i<12;n=n.parentElement,i++){var c=getComputedStyle(n);if(c.visibility==='hidden'&&n===e||c.display==='none'||+c.opacity<0.1&&!(n===e&&e.tagName==='SELECT'))return false}
 return true}
function plain(s){return (s||'').toLowerCase().replace(/\u0131/g,'i').normalize('NFD').replace(/[\u0300-\u036f]/g,'')}
function words(n){var t='';for(var c=n.firstChild;c;c=c.nextSibling)t+=c.nodeType===3?c.data:c.nodeType===1&&!/^(SELECT|TEXTAREA|SCRIPT|STYLE)$/.test(c.tagName)?' '+words(c):'';return t}
function label(e){var t='',l=e.labels;if(l)for(var i=0;i<l.length;i++)t+=' '+words(l[i]);
 var by=e.getAttribute('aria-labelledby');if(by)by.split(/\s+/).forEach(function(x){var n=document.getElementById(x);if(n)t+=' '+words(n)});
 return t.slice(0,120)}
var AUTO={'cc-number':'number','cc-name':'ccname','cc-given-name':'ccfirst','cc-family-name':'cclast','cc-exp':'exp','cc-exp-month':'month','cc-exp-year':'year','cc-csc':'csc',
 'name':'name','given-name':'first','family-name':'last','organization':'company','street-address':'street','address-line1':'line1','address-line2':'line2','address-line3':'line3',
 'address-level1':'region','address-level2':'city','address-level3':'district','postal-code':'postal','country':'country','country-name':'country','tel':'phone','tel-national':'phone','email':'email'};
var CARD={number:1,ccname:1,ccfirst:1,cclast:1,exp:1,month:1,year:1,csc:1};
var W=function(s){return new RegExp('(^|[^a-z])('+s+')([^a-z]|$)')};
// What an input is for: by its autocomplete value, else by its name, id, placeholder and label
// (English, Turkish and the usual German, French and Spanish words).
function type(e){var tag=e.tagName,ty=(e.getAttribute('type')||'text').toLowerCase();
 if(tag==='INPUT'&&!/^(text|tel|email|number|password|search|month)$/.test(ty))return '';
 var a=(e.getAttribute('autocomplete')||'').toLowerCase().trim().split(/\s+/).filter(function(x){return x!=='webauthn'}).pop()||'';
 if(AUTO[a])return AUTO[a];
 if(/one-time|password|username/.test(a))return '';
 var own=plain((e.name||'')+' '+(e.id||'')+' '+(e.getAttribute('placeholder')||'')+' '+(e.getAttribute('aria-label')||'')).replace(/_/g,' '),n=own+' '+plain(label(e));
 if(/captcha|coupon|kupon|promo|voucher|gift|hediye|loyalty|sadakat|search|arama|newsletter|bulten|iban|kullanici.?ad|user.?name|kimlik|identity|id.?card|passport|pasaport/.test(n)||ty==='search')return '';
 var card=/card|kart|kredi|(^|[^a-z])cc|carte|tarjeta|(^|[^a-z])pan([^a-z]|$)/.test(n);
 if(/cvv|cvc|(^|[^a-z])csc|security.?code|guvenlik.?(kod|no)|card.?verif|kartenpruf/.test(n))return 'csc';
 if(ty==='password')return '';
 if(card&&/num|(^|[^a-z])(no|nr)([^a-z]|$)|card.?no|kart.?no|nummer/.test(n)&&!/phone|telefon/.test(n))return 'number';
 var ex=/expir|(^|[^a-z])exp|son.?kullan|gecerlilik|valid.?(thru|until|to)|ablauf|gultig|caduc|vencim|(mm|ay).{0,3}\/.{0,3}(yy|aa|yil)/.test(n);
 if(ex||card){var mo=/month|monat|(^|[^a-z])(mm|ay|mes|mois)([^a-z]|$)|expmonth/.test(n),ye=/year|yil|jahr|(^|[^a-z])(yy|yyyy|aa|ano|annee)([^a-z]|$)/.test(n);
  if(mo&&!ye)return 'month';if(ye&&!mo)return 'year';if(ex)return 'exp'}
 if(card&&/name|holder|sahib|isim|inhaber|titular|titulaire|(^|[^a-z])ad/.test(n))return 'ccname';
 if(ty==='email'||/e-?mail|e-?posta/.test(n))return 'email';
 if(/phone|mobile|telefon|handy|(^|[^a-z])(gsm|cep|tel)([^a-z]|$)/.test(n))return 'phone';
 if(/(^|[^a-z])zip|post(al|a|leit)?.?(code|kod|zahl)|(^|[^a-z])plz|codigo.?postal|code.?postal/.test(n))return 'postal';
 if(/country|ulke|(^|[^a-z])(land|pais|pays)([^a-z]|$)/.test(n))return 'country';
 if(/district|county|(^|[^a-z])(ilce|semt)/.test(n))return 'district';
 if(/(^|[^a-z])(state|province|region|eyalet|bundesland|provincia)/.test(n))return 'region';
 if(/city|town|sehir|stadt|ciudad|(^|[^a-z])(il|ort|ville)([^a-z]|$)/.test(n))return 'city';
 if(/company|organi[sz]ation|firma|sirket|(^|[^a-z])unvan/.test(n))return 'company';
 if(/address.?(line)?.?2|adres.?(satiri)?.?2|apartment|(^|[^a-z])(apt|suite|unit|daire)/.test(n))return 'line2';
 if(/street|address|adres|strasse|(^|[^a-z])(calle|rue|mahalle|direccion)/.test(n)&&!/baslik|title|nickname/.test(n))return tag==='TEXTAREA'?'street':'line1';
 if(/full.?name|(^|[^a-z])(ad|adi|adiniz).{0,5}soyad|(^|[^a-z])isim.{0,5}soyisim|recipient|alici|nombre.?completo/.test(n))return 'name';
 if(/last.?name|surname|family.?name|(^|[^a-z])(lname|soyad|soyisim|nachname|apellido)/.test(n))return 'last';
 if(/first.?name|given.?name|(^|[^a-z])(fname|ad|adi|adiniz|isim|vorname|prenom)([^a-z]|$)/.test(n))return 'first';
 if(W('name|your name|nombre|nom').test(own)&&tag==='INPUT')return 'name';
 return ''}
function fields(s){return arr((s||document).querySelectorAll('input,select,textarea')).filter(vis).map(function(e){return {e:e,t:type(e)}}).filter(function(f){return f.t})}
function has(l,t){return l.some(function(f){return f.t===t})}
// 'card', 'address' or '' for the form the field belongs to.
function kindOf(l,t){if(!t)return '';if(CARD[t])return has(l,'number')?'card':'';
 var d={};l.forEach(function(f){if(!CARD[f.t])d[f.t]=1});
 return Object.keys(d).length>=3&&(d.street||d.line1||d.postal||d.city)?'address':''}
var CODES='AD AE AF AG AI AL AM AO AQ AR AS AT AU AW AX AZ BA BB BD BE BF BG BH BI BJ BL BM BN BO BQ BR BS BT BV BW BY BZ CA CC CD CF CG CH CI CK CL CM CN CO CR CU CV CW CX CY CZ DE DJ DK DM DO DZ EC EE EG EH ER ES ET FI FJ FK FM FO FR GA GB GD GE GF GG GH GI GL GM GN GP GQ GR GS GT GU GW GY HK HM HN HR HT HU ID IE IL IM IN IO IQ IR IS IT JE JM JO JP KE KG KH KI KM KN KP KR KW KY KZ LA LB LC LI LK LR LS LT LU LV LY MA MC MD ME MF MG MH MK ML MM MN MO MP MQ MR MS MT MU MV MW MX MY MZ NA NC NE NF NG NI NL NO NP NR NU NZ OM PA PE PF PG PH PK PL PM PN PR PS PT PW PY QA RE RO RS RU RW SA SB SC SD SE SG SH SI SJ SK SL SM SN SO SR SS ST SV SX SY SZ TC TD TF TG TH TJ TK TL TM TN TO TR TT TV TW TZ UA UG UM US UY UZ VA VC VE VG VI VN VU WF WS XK YE YT ZA ZM ZW'.split(' ');
// Names of a country in English, the page's language, the user's language and its own.
function countryNames(c){var o=[];['en',document.documentElement.lang,navigator.language,'tr','de','fr','es'].forEach(function(l){try{if(l)o.push(plain(new Intl.DisplayNames([l],{type:'region'}).of(c)))}catch(x){}});
 if(c==='US')o.push('usa','united states of america');if(c==='GB')o.push('uk','great britain');if(c==='TR')o.push('turkey','turkiye');return o}
function countryCode(v){var p=plain(v).trim();if(!p)return '';if(/^[a-z]{2}$/.test(p)&&CODES.indexOf(p.toUpperCase())>=0)return p.toUpperCase();
 for(var i=0;i<CODES.length;i++)if(countryNames(CODES[i]).indexOf(p)>=0)return CODES[i];return ''}
