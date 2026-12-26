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
 * Browser side of the password manager and of saved cards and addresses ([Forms]): the page scripts that notice logins
 * and forms, the save prompts and the fill bar. The page only ever SENDS data through `__ferrowPw`; any frame can call it, so a call only counts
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
    private val formStore by lazy { Forms.get(act) }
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
    /** What the bar offers for the field in use: a field can be part of a login and of an address. */
    private var logins: List<Passwords.Login> = emptyList()
    private var offerNew = false
    private var forms: List<Forms.Shown> = emptyList()
    /** The field lost the focus: the next one starts with an empty bar. */
    private var left = true
    /** Forms the user did not want to save, until the app ends. */
    private val declined = HashSet<String>()
    /** A login that was sent but not yet accepted by the site; in memory only. */
    private class Typed(val origin: String, val user: String, val pass: String, val at: Long)
    private val typed = WeakHashMap<WebView, Typed>()
    private val hideTask = Runnable { dismissBar() }

    fun attach(view: WebView) {
        view.addJavascriptInterface(Bridge(view), "__ferrowPw")
    }

    fun inject(view: WebView, url: String) {
        val forms = prefs.saveCards || prefs.saveAddresses
        if (Passwords.origin(url) == null || !prefs.savePasswords && !forms) return
        val n = nonces.getOrPut(view) { ByteArray(16).also { java.security.SecureRandom().nextBytes(it) }.joinToString("") { "%02x".format(it) } }
        val js = (if (prefs.savePasswords) CAPTURE_JS.replace("__NONCE__", n) else "") +
            (if (forms) Forms.captureJs("try{window.__ferrowPw.form('$n',JSON.stringify(o))}catch(e){}") else "")
        view.evaluateJavascript("$js;location.origin") { r ->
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
        fun settled(nonce: String?, accepted: Boolean) { main.post { if (mine(view, nonce)) onSettled(view, accepted) } }

        @JavascriptInterface
        fun focus(nonce: String?, newPassword: Boolean, name: String?) {
            val n = (name ?: "").trim().take(256)
            main.post { if (mine(view, nonce)) onFocus(view, newPassword, n) }
        }

        @JavascriptInterface
        fun blur(nonce: String?) { main.post { if (mine(view, nonce)) onLeft() } }

        /** Messages of the forms script (`ferrow_core::forms`): used, left or sent. */
        @JavascriptInterface
        fun form(nonce: String?, json: String?) {
            if (json == null || json.length > 20_000) return
            main.post {
                if (!mine(view, nonce)) return@post
                val o = try { JSONObject(json) } catch (e: Exception) { return@post }
                val kind = o.optString("ext")
                when (o.optString("k")) {
                    "left" -> onLeft()
                    "used" -> if (wants(kind)) onFormFocus(view, kind)
                    "sent" -> if (wants(kind)) onFormSent(view, kind, o.optString("data"))
                }
            }
        }
    }

    private fun wants(kind: String) = kind == Forms.CARD && prefs.saveCards || kind == Forms.ADDRESS && prefs.saveAddresses

    private fun onLeft() {
        left = true
        main.removeCallbacks(hideTask)
        main.postDelayed(hideTask, 350)
    }

    // ------------------------------------------------------------------ save

    private fun onSubmit(view: WebView, user: String, pass: String) {
        if (incognito || !prefs.savePasswords || pass.isEmpty() || act.isFinishing) return
        // The page the script runs in and the WebView's current URL must agree (no stale origin after a navigation).
        val origin = Passwords.origin(view.url) ?: return
        if (pageOrigin[view] != origin) return
        val host = Prefs.host(origin)
        if (host.isEmpty() || host in prefs.neverSaveSites) return
        typed[view] = Typed(origin, user, pass, SystemClock.elapsedRealtime())
    }

    /** The site refused the page after a login (HTTP error, no connection): nothing worth saving. */
    fun loadFailed(view: WebView) { typed.remove(view) }

    /** The page closed its own window: a sign-in window that is done. */
    fun closed(view: WebView) = onSettled(view, true)

    /**
     * The page script saw how a login ended. Only an accepted one is offered for saving: asking right when the form is
     * sent also offered to save (or to update to) a mistyped password.
     */
    private fun onSettled(view: WebView, accepted: Boolean) {
        val t = typed.remove(view) ?: return
        if (!accepted || !prefs.savePasswords || act.isFinishing || SystemClock.elapsedRealtime() - t.at > SETTLE_MS) return
        if (sheet?.dialog?.isShowing == true) return
        val (origin, user, pass) = Triple(t.origin, t.user, t.pass)
        Passwords.io.execute {
            val list = try { store.on(origin) } catch (e: Exception) { return@execute }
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
        sh.note("Saved passwords are encrypted on this device.")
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

    /** A complete card or address form was sent. Asked a moment later, while the shop shows its next step. */
    private fun onFormSent(view: WebView, kind: String, data: String) {
        if (incognito || act.isFinishing) return
        val origin = Passwords.origin(view.url) ?: return
        if (pageOrigin[view] != origin || Prefs.host(origin) in prefs.neverSaveSites) return
        val fields = try { JSONObject(data) } catch (e: Exception) { return }
        if ("$kind$data" in declined) return
        Passwords.io.execute {
            val (q, t) = try { formStore.question(kind, fields) to Forms.title(kind, fields) } catch (e: Exception) { return@execute }
            if (q.ask != "known") main.postDelayed({
                if (!act.isFinishing && sheet?.dialog?.isShowing != true) askSaveForm(kind, data, fields, q, t)
            }, 1200)
        }
    }

    private fun askSaveForm(kind: String, data: String, fields: JSONObject, q: Forms.Question, text: Pair<String, String>) {
        val card = kind == Forms.CARD
        val noun = if (card) "card" else "address"
        val update = q.ask == "update"
        val sh = Sheet(ui)
        sheet = sh
        sh.title(if (update) "Update $noun?" else "Save $noun?", if (card) "To pay faster next time" else "To fill in forms faster next time", if (card) R.drawable.ic_card else R.drawable.ic_perm_location)
        sh.body.addView(LinearLayout(act).apply {
            orientation = LinearLayout.VERTICAL
            background = ui.round(pal.pill, 10)
            setPadding(ui.dp(14), ui.dp(11), ui.dp(14), ui.dp(11))
            addView(ui.text(text.first, 15.5f, bold = true).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
            if (text.second.isNotEmpty()) addView(ui.text(text.second, 13f, pal.dim).apply { maxLines = 2; ellipsize = TextUtils.TruncateAt.END })
        }, LinearLayout.LayoutParams(-1, -2))
        sh.note(if (card) "Encrypted on this device. The security code (CVC) is never saved." else "Encrypted on this device.")
        sh.guardTouches()
        sh.button(if (update) "Update $noun" else "Save $noun", primary = true) {
            sh.dismiss()
            Passwords.io.execute {
                val err = try { formStore.save(kind, q.id.ifEmpty { null }, Forms.Form.fields(fields), merge = true) } catch (e: Exception) { "Not saved" }
                main.post { if (!act.isFinishing) Notice.show(act, ui, err ?: if (card) "Card saved" else "Address saved") }
            }
        }
        sh.button("Not now") { declined.add("$kind$data"); sh.dismiss() }
        sh.button(if (card) "Never save cards" else "Never save addresses") {
            if (card) prefs.saveCards = false else prefs.saveAddresses = false
            sh.dismiss()
        }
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

    private fun onFocus(view: WebView, newPassword: Boolean, name: String) {
        if (prefs.savePasswords) onField(view) { origin ->
            val list = try { store.forOrigin(origin, name) } catch (e: Exception) { emptyList() };
            { logins = list; offerNew = newPassword && !incognito }
        }
    }

    private fun onFormFocus(view: WebView, kind: String) = onField(view) {
        val list = try { formStore.list(kind) } catch (e: Exception) { emptyList() };
        { forms = list }
    }

    /** [load] runs off the main thread and returns what to change in the bar for the field that got the focus. */
    private fun onField(view: WebView, load: (String) -> () -> Unit) {
        main.removeCallbacks(hideTask)
        if (act.isFinishing || !view.isShown || SystemClock.uptimeMillis() < quietUntil) return
        if (left) { left = false; focusSeq++; logins = emptyList(); offerNew = false; forms = emptyList() }
        val seq = focusSeq
        PageView.realOrigin(view) { real ->
            val origin = Passwords.origin(real)
            if (origin == null || origin != Passwords.origin(view.url) || seq != focusSeq) return@realOrigin
            Passwords.io.execute {
                val set = load(origin)
                main.post { if (seq == focusSeq && !act.isFinishing) { set(); showBar(view, origin) } }
            }
        }
    }

    private fun showBar(view: WebView, origin: String) {
        val list = logins
        if (list.isEmpty() && !offerNew && forms.isEmpty()) { dismissBar(); return }
        val key = origin + "|" + offerNew + "|" + list.joinToString(",") { it.id.toString() } + "|" + forms.joinToString(",") { it.form.key + it.form.changed }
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
        forms.forEach { f ->
            val label = if (f.form.kind == Forms.CARD) "${f.title}  ·  ${f.detail.substringBefore("  ·  ")}" else f.title + "  ·  " + f.detail.take(28)
            chips.addView(chip(label.trimEnd(' ', '·')) { fillForm(view, origin, f) })
        }
        val icon = if (list.isNotEmpty() || offerNew) R.drawable.ic_pw_key else if (forms[0].form.kind == Forms.CARD) R.drawable.ic_card else R.drawable.ic_perm_location
        val content = ui.row().apply {
            background = ui.round(pal.card, 12, 1, ui.tint(pal.accent, 0x55))
            addView(ui.icon(icon, 40, 10, pal.accentText, "Passwords, cards and addresses") {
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

    /** A card asks for the screen lock first; an address does not. */
    private fun fillForm(view: WebView, origin: String, f: Forms.Shown) {
        dismissBar()
        if (Passwords.origin(view.url) != origin) return
        fun go() {
            if (act.isFinishing || Passwords.origin(view.url) != origin) return
            quietUntil = SystemClock.uptimeMillis() + 1500
            Passwords.io.execute {
                val js = try { formStore.markUsed(f.form); Forms.fillJs(origin, f.form) } catch (e: Exception) { return@execute }
                main.post {
                    view.evaluateJavascript(js) { r ->
                        if (act.isFinishing) return@evaluateJavascript
                        when (PageView.text(r)) {
                            "ok", "moved" -> {}
                            "insecure" -> Notice.show(act, ui, "Cards are only filled on pages with an encrypted connection")
                            else -> Notice.show(act, ui, "No fields to fill found on this page")
                        }
                    }
                }
            }
        }
        if (f.form.kind != Forms.CARD) { go(); return }
        quietUntil = SystemClock.uptimeMillis() + 60_000
        ScreenLock.ask(act, "Fill in ${f.title}") { ok -> quietUntil = 0; if (ok) go() }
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
        private const val SETTLE_MS = 120_000L
        private const val DOTS = "••••••••••"

        /** Helpers shared by the page script and the fill script; same code as desktop/src/pw_js.rs (no `$` in here: Kotlin template). */
        private const val HELPERS = """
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

        /** Page script: top frame only, once per document. Reports logins, whether they were accepted, and focus on login fields. */
        private const val CAPTURE_JS = """(function(N){
if (window.top!==window || window.__ferrowPwOn) return;
window.__ferrowPwOn=true;
var B=window.__ferrowPw; if(!B) return;
$HELPERS
function give(c){ try{ B.submit(N,c[0],c[1]); }catch(e){} }
function tell(ok){ try{ B.settled(N,!!ok); }catch(e){} }
function offer(neu,name){ try{ B.focus(N,!!neu,name); }catch(e){} }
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
// A field focused before this script ran (autofocus) never fires focusin again: a tap on it counts too.
document.addEventListener('pointerdown',function(e){ if(e.target===document.activeElement) field(e.target); },true);
field(document.activeElement);
document.addEventListener('focusout',function(e){ var t=e.target; if(t&&t.tagName==='INPUT') try{ B.blur(N); }catch(x){} },true);
settle(true);
})('__NONCE__');"""
    }
}
