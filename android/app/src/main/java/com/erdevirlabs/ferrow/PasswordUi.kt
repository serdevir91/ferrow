package com.erdevirlabs.ferrow

import android.app.Activity
import android.content.Intent
import android.graphics.Color
import android.graphics.drawable.ColorDrawable
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.text.InputType
import android.text.TextUtils
import android.view.Gravity
import android.view.View
import android.webkit.JavascriptInterface
import android.webkit.WebView
import android.widget.EditText
import android.widget.HorizontalScrollView
import android.widget.LinearLayout
import android.widget.PopupWindow
import android.widget.TextView
import org.json.JSONObject
import java.util.WeakHashMap

/**
 * Browser side of the password manager: the page script that notices logins, the save prompt and
 * the fill bar. The page only ever SENDS data through `__ferrowPw`; any frame can call it, so a call only counts
 * with the random code of the current page, which only the script in the top frame gets ([pageStarted]). Saved
 * passwords go into the page only through evaluateJavascript in the top frame, by a script that first checks
 * the origin it runs in: the WebView's URL can already be the next page while the old one is still there.
 *
 * Wiring: [attach] once per WebView, [inject] in onPageFinished, [hide] on tab switch / page start.
 */
class PasswordUi(private val act: Activity, private val ui: Ui, private val incognito: Boolean, private val prefs: Prefs) {
    private val pal = ui.pal
    private val main = Handler(Looper.getMainLooper())
    private val store by lazy { Passwords.get(act) }
    /** Origin of the page the script was injected into, as that page's own `location` says. */
    private val pageOrigin = WeakHashMap<WebView, String>()
    /** The code the top frame's script of the current page sends along (never given to frames). */
    private val nonces = WeakHashMap<WebView, String>()
    private var bar: PopupWindow? = null
    private var barView: WebView? = null
    private var barKey = ""
    private val relayout = View.OnLayoutChangeListener { v, _, _, _, _, _, _, _, _ -> place(v as WebView) }
    private var sheet: Sheet? = null
    private var quietUntil = 0L
    private var focusSeq = 0
    private val hideTask = Runnable { dismissBar() }

    fun attach(view: WebView) {
        view.addJavascriptInterface(Bridge(view), "__ferrowPw")
    }

    fun inject(view: WebView, url: String) {
        if (Passwords.origin(url) == null || !prefs.savePasswords) return
        val n = nonces.getOrPut(view) { ByteArray(16).also { java.security.SecureRandom().nextBytes(it) }.joinToString("") { "%02x".format(it) } }
        view.evaluateJavascript(CAPTURE_JS.replace("__NONCE__", n) + ";location.origin") { r ->
            if (nonces[view] == n) Passwords.origin(PageView.text(r))?.let { pageOrigin[view] = it }
        }
    }

    /** A new page: the old page's code is worth nothing any more. */
    fun pageStarted(view: WebView) { nonces.remove(view); pageOrigin.remove(view) }

    private fun mine(view: WebView, nonce: String?) = nonce != null && nonces[view] == nonce

    fun hide() {
        main.removeCallbacks(hideTask)
        dismissBar()
    }

    private inner class Bridge(private val view: WebView) {
        @JavascriptInterface
        fun submit(nonce: String?, user: String?, pass: String?) {
            val u = (user ?: "").trim().take(256)
            val p = (pass ?: "").take(512)
            main.post { if (mine(view, nonce)) onSubmit(view, u, p) }
        }

        @JavascriptInterface
        fun focus(nonce: String?, newPassword: Boolean) { main.post { if (mine(view, nonce)) onFocus(view, newPassword) } }

        @JavascriptInterface
        fun blur(nonce: String?) {
            main.post { if (!mine(view, nonce)) return@post; main.removeCallbacks(hideTask); main.postDelayed(hideTask, 350) }
        }
    }

    // ------------------------------------------------------------------ save

    private fun onSubmit(view: WebView, user: String, pass: String) {
        if (incognito || !prefs.savePasswords || pass.isEmpty() || act.isFinishing) return
        // The page the script runs in and the WebView's current URL must agree (no stale origin after a navigation).
        val origin = Passwords.origin(view.url) ?: return
        if (pageOrigin[view] != origin) return
        val host = Prefs.host(origin)
        if (host.isEmpty() || host in prefs.neverSaveSites) return
        if (sheet?.dialog?.isShowing == true) return
        Passwords.io.execute {
            val list = try { store.forOrigin(origin).filter { it.origin == origin } } catch (e: Exception) { return@execute }
            val same = list.firstOrNull { it.username == user }
            if (same != null && same.password == pass) { store.markUsed(same.id); return@execute }
            if (user.isEmpty() && list.any { it.password == pass }) return@execute
            main.post { if (!act.isFinishing && sheet?.dialog?.isShowing != true) askSave(origin, user, pass, same != null) }
        }
    }

    private fun askSave(origin: String, user: String, pass: String, update: Boolean) {
        val sh = Sheet(ui)
        sheet = sh
        val host = Uri.parse(origin).host ?: origin
        sh.title(if (update) "Update password?" else "Save password?", host, R.drawable.ic_pw_key)
        sh.label("Username", 0)
        val userBox = field(user, "Username (optional)", false)
        sh.body.addView(userBox, LinearLayout.LayoutParams(-1, ui.dp(46)))
        sh.label("Password", 12)
        val pwText = ui.text(DOTS, 15f).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END }
        var shown = false
        val eye = ui.icon(R.drawable.ic_pw_show, 40, 9, pal.dim, "Show password") {}
        eye.setOnClickListener {
            shown = !shown
            pwText.text = if (shown) pass else DOTS
            eye.setImageResource(if (shown) R.drawable.ic_pw_hide else R.drawable.ic_pw_show)
        }
        sh.body.addView(ui.row().apply {
            background = ui.round(pal.pill, 10)
            setPadding(ui.dp(14), 0, ui.dp(4), 0)
            addView(pwText, LinearLayout.LayoutParams(0, -2, 1f))
            addView(eye)
        }, LinearLayout.LayoutParams(-1, ui.dp(46)))
        sh.note("Saved passwords are encrypted and stay on this device.")
        sh.guardTouches()
        sh.button(if (update) "Update password" else "Save", primary = true) {
            val u = userBox.text.toString().trim()
            Passwords.io.execute { store.save(origin, u, pass) }
            sh.dismiss()
            Notice.show(act, ui, if (update) "Password updated" else "Password saved")
        }
        if (!update) sh.button("Never for this site") {
            prefs.neverSaveSites = prefs.neverSaveSites + Prefs.host(origin)
            sh.dismiss()
        }
        sh.button("Not now") { sh.dismiss() }
        sh.show()
    }

    private fun field(value: String, hint: String, password: Boolean) = EditText(act).apply {
        setText(value)
        this.hint = hint
        setSingleLine()
        textSize = 15f
        setTextColor(pal.fg)
        setHintTextColor(pal.dim)
        background = ui.round(pal.pill, 10)
        setPadding(ui.dp(14), 0, ui.dp(14), 0)
        inputType = if (password) InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
            else InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS
    }

    // ------------------------------------------------------------------ fill

    private fun onFocus(view: WebView, newPassword: Boolean) {
        main.removeCallbacks(hideTask)
        if (!prefs.savePasswords || act.isFinishing || !view.isShown) return
        if (SystemClock.uptimeMillis() < quietUntil) return
        val seq = ++focusSeq
        PageView.realOrigin(view) { real ->
            val origin = Passwords.origin(real)
            if (origin == null || origin != Passwords.origin(view.url) || seq != focusSeq) return@realOrigin
            Passwords.io.execute {
                val list = try { store.forOrigin(origin) } catch (e: Exception) { emptyList() }
                main.post { if (seq == focusSeq && !act.isFinishing) showBar(view, origin, list, newPassword && !incognito) }
            }
        }
    }

    private fun showBar(view: WebView, origin: String, list: List<Passwords.Login>, offerNew: Boolean) {
        if (list.isEmpty() && !offerNew) { dismissBar(); return }
        val key = origin + "|" + offerNew + "|" + list.joinToString(",") { it.id.toString() }
        if (bar?.isShowing == true && barView === view && barKey == key) return
        dismissBar()
        val chips = LinearLayout(act).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(ui.dp(4), 0, ui.dp(4), 0)
        }
        if (offerNew) chips.addView(chip("Use strong password", accent = true) { generated(view, origin) })
        list.forEach { l ->
            val label = l.username.ifEmpty { "(no username)" } + if (l.origin != origin) "  ·  " + (Uri.parse(l.origin).host ?: "") else ""
            chips.addView(chip(label) { fill(view, origin, l) })
        }
        val content = ui.row().apply {
            background = ui.round(pal.card, 12, 1, ui.tint(pal.accent, 0x55))
            addView(ui.icon(R.drawable.ic_pw_key, 40, 10, pal.accentText, "Passwords") {
                dismissBar()
                act.startActivity(Intent(act, Profile.cls(PasswordsActivity::class.java)))
            })
            addView(HorizontalScrollView(act).apply {
                isHorizontalScrollBarEnabled = false
                addView(chips)
            }, LinearLayout.LayoutParams(0, -1, 1f))
            addView(ui.icon(R.drawable.ic_close, 40, 11, pal.dim, "Close") {
                quietUntil = SystemClock.uptimeMillis() + 30_000
                dismissBar()
            })
        }
        val pw = PopupWindow(content, view.width - ui.dp(16), ui.dp(BAR_H), false).apply {
            isOutsideTouchable = false
            isTouchable = true
            inputMethodMode = PopupWindow.INPUT_METHOD_NOT_NEEDED
            elevation = ui.dp(6).toFloat()
            setBackgroundDrawable(ColorDrawable(Color.TRANSPARENT))
        }
        bar = pw
        barView = view
        barKey = key
        val (x, y) = spot(view)
        try { pw.showAtLocation(view, Gravity.TOP or Gravity.START, x, y) } catch (e: Exception) { bar = null; barView = null; return }
        view.addOnLayoutChangeListener(relayout)
    }

    private fun chip(text: String, accent: Boolean = false, onClick: () -> Unit) =
        ui.text(text, 14f, if (accent) pal.onAccent else pal.fg, bold = accent).apply {
            setSingleLine()
            gravity = Gravity.CENTER
            setPadding(ui.dp(12), 0, ui.dp(12), 0)
            background = ui.ripple(ui.round(if (accent) pal.accent else pal.pill, 8), 8)
            setOnClickListener { onClick() }
            layoutParams = LinearLayout.LayoutParams(-2, ui.dp(34)).apply { marginEnd = ui.dp(6) }
        }

    private fun spot(view: WebView): Pair<Int, Int> {
        val loc = IntArray(2)
        view.getLocationInWindow(loc)
        return (loc[0] + ui.dp(8)) to (loc[1] + view.height - ui.dp(BAR_H + 8))
    }

    private fun place(view: WebView) {
        val pw = bar ?: return
        if (!pw.isShowing || barView !== view) return
        val (x, y) = spot(view)
        pw.update(x, y, view.width - ui.dp(16), ui.dp(BAR_H))
    }

    private fun dismissBar() {
        barView?.removeOnLayoutChangeListener(relayout)
        try { bar?.dismiss() } catch (e: Exception) {}
        bar = null
        barView = null
        barKey = ""
    }

    private fun fill(view: WebView, origin: String, login: Passwords.Login) {
        dismissBar()
        // The page may have navigated since the bar opened: fill only the origin it was shown for.
        if (Passwords.origin(view.url) != origin) return
        quietUntil = SystemClock.uptimeMillis() + 1500
        view.evaluateJavascript(fillJs(origin, login.username, login.password, false), null)
        Passwords.io.execute { try { store.markUsed(login.id) } catch (e: Exception) {} }
    }

    private fun generated(view: WebView, origin: String) {
        dismissBar()
        if (Passwords.origin(view.url) != origin) return
        quietUntil = SystemClock.uptimeMillis() + 1500
        view.evaluateJavascript(fillJs(origin, "", Passwords.generate(), true), null)
        Notice.show(act, ui, "Strong password filled. Ferrow offers to save it when you sign up.")
    }

    private fun fillJs(origin: String, user: String, pass: String, generated: Boolean) =
        "if(location.origin===${JSONObject.quote(origin)})(function(u,p,gen){$HELPERS$FILL_BODY})(${JSONObject.quote(user)},${JSONObject.quote(pass)},$generated);"

    companion object {
        private const val BAR_H = 52
        private const val DOTS = "••••••••••"

        /** Helpers shared by the page script and the fill script (no `$` in here: Kotlin template). */
        private const val HELPERS = """
function vis(e){ if(!e||e.disabled||e.type==='hidden') return false; return e.getClientRects().length>0 && (e.offsetWidth>0||e.offsetHeight>0); }
function arr(l){ return Array.prototype.slice.call(l); }
function scopeOf(el){ return (el && (el.form || (el.closest && el.closest('form')))) || document; }
function pws(s){ return arr((s||document).querySelectorAll('input[type=password]')).filter(vis); }
function texty(i){ var t=(i.getAttribute('type')||'text').toLowerCase(); return t==='text'||t==='email'||t==='tel'; }
function auto(i){ return (i.getAttribute('autocomplete')||'').toLowerCase(); }
function looksUser(i){ var a=auto(i); if(a.indexOf('username')>=0||a==='email') return true;
  if((i.getAttribute('type')||'').toLowerCase()==='email') return true;
  var n=((i.name||'')+' '+(i.id||'')+' '+(i.getAttribute('placeholder')||'')+' '+(i.getAttribute('aria-label')||'')).toLowerCase();
  return /user|e-?mail|login|account|identifier|signin|kullan|posta/.test(n); }
function userIn(s, pw){
  var ins = arr((s||document).querySelectorAll('input')).filter(vis);
  for (var i=0;i<ins.length;i++){ var a=auto(ins[i]); if (texty(ins[i]) && (a.indexOf('username')>=0 || a==='email')) return ins[i]; }
  var idx = pw ? ins.indexOf(pw) : ins.length;
  for (var j=idx-1;j>=0;j--) if (texty(ins[j])) return ins[j];
  return null;
}
"""

        private const val FILL_BODY = """
function set(el,v){ if(!el) return; try{ el.focus(); }catch(e){}
  var d=Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value'); d.set.call(el,v);
  el.dispatchEvent(new Event('input',{bubbles:true})); el.dispatchEvent(new Event('change',{bubbles:true})); }
var a=document.activeElement; if(a&&a.tagName!=='INPUT') a=null;
var s=scopeOf(a); var list=pws(s); if(!list.length&&s!==document){ s=document; list=pws(s); }
if(gen){ var t=list.filter(function(x){ return auto(x)!=='current-password'; }); if(list.length===3) t=[list[1],list[2]];
  (t.length?t:list).forEach(function(x){ set(x,p); }); return; }
var pw=(a&&a.type==='password')?a:list[0];
if(pw){ var uf=userIn(s,pw); if(uf&&u) set(uf,u); set(pw,p); }
else if(a&&u&&texty(a)) set(a,u);
"""

        /** Page script: top frame only, once per document. Reports logins and focus on login fields. */
        private const val CAPTURE_JS = """(function(N){
if (window.top!==window || window.__ferrowPwOn) return;
window.__ferrowPwOn=true;
var B=window.__ferrowPw; if(!B) return;
var KEY='__ferrowPwUser';
$HELPERS
function remember(s){ var u=userIn(s,null); if(u&&u.value) try{ sessionStorage.setItem(KEY,u.value); }catch(e){} }
function pick(s){
  var list=pws(s).filter(function(p){ return p.value; });
  if(!list.length) return null;
  var pw=list.length===3?list[1]:list[list.length-1];
  var u=userIn(s,list[0]); var user=u&&u.value?u.value:'';
  if(!user) try{ user=sessionStorage.getItem(KEY)||''; }catch(e){}
  return [user,pw.value];
}
var last='';
function send(s){ var c=pick(s); if(!c) return; var k=c[0]+'\n'+c[1]; if(k===last) return; last=k; try{ B.submit(N,c[0],c[1]); }catch(e){} }
document.addEventListener('submit',function(e){ var f=e.target; if(pws(f).length) send(f); else remember(f); },true);
document.addEventListener('click',function(e){
  var t=e.target, b=t&&t.closest?t.closest('button,input[type=submit],input[type=button],input[type=image],[role=button]'):null;
  if(!b) return; var s=scopeOf(b);
  if(pws(s).some(function(p){ return p.value; })) send(s); else if(s!==document) remember(s);
},true);
document.addEventListener('keydown',function(e){ if(e.key!=='Enter') return; var t=e.target; if(!t||t.tagName!=='INPUT') return;
  var s=scopeOf(t); if(t.type==='password') send(s); else remember(s); },true);
window.addEventListener('pagehide',function(){ send(document); },true);
function field(t){
  if(!t||t.tagName!=='INPUT') return;
  var isPw=t.type==='password'; var s=scopeOf(t); var p=pws(s);
  if(!isPw){ if(!texty(t)) return; var u=p.length?userIn(s,p[0]):null;
    if(u!==t && !looksUser(t)) return; }
  var neu=isPw && (auto(t)==='new-password' || p.length>=2);
  try{ B.focus(N,!!neu); }catch(x){}
}
document.addEventListener('focusin',function(e){ field(e.target); },true);
// A field focused before this script ran (autofocus) never fires focusin again: a tap on it counts too.
document.addEventListener('pointerdown',function(e){ if(e.target===document.activeElement) field(e.target); },true);
field(document.activeElement);
document.addEventListener('focusout',function(e){ var t=e.target; if(t&&t.tagName==='INPUT') try{ B.blur(N); }catch(x){} },true);
})('__NONCE__');"""
    }
}
