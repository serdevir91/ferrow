package com.erdevirlabs.ferrow

import android.app.Activity
import android.net.http.SslError
import android.text.InputType
import android.view.View
import android.view.inputmethod.EditorInfo
import android.webkit.HttpAuthHandler
import android.webkit.SslErrorHandler
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.EditText
import android.widget.LinearLayout
import org.json.JSONObject
import java.io.ByteArrayInputStream
import java.security.SecureRandom
import java.util.concurrent.ConcurrentHashMap

/**
 * Trust in the connection of a page: the certificate question, the sign-in sheet of a server (HTTP authentication),
 * the one http retry of a typed address and the "HTTPS only" setting. Every exception lives in memory only.
 */
class PageTrust(private val act: Activity, private val ui: Ui, private val notice: (String) -> Unit) {
    @Volatile var httpsOnly = false
    /** Hosts the user opened over http from the warning page (HTTPS only), until the app ends. */
    private val httpAllowed: MutableSet<String> = ConcurrentHashMap.newKeySet()
    /** Hosts whose https did not answer, with the time; read on network threads. */
    private val httpsFailed = ConcurrentHashMap<String, Long>()
    /** Hosts opened in spite of a certificate problem, until every tab left them. */
    private val badCerts: MutableSet<String> = ConcurrentHashMap.newKeySet()
    /** Name of the warning page's own links; a page cannot guess it. */
    private val nonce = ByteArray(16).also { SecureRandom().nextBytes(it) }.joinToString("") { "%02x".format(it) }

    private fun host(url: String?) = WebRules.parse(url)?.host.orEmpty()
    private fun failed(host: String) = httpsFailed[host]?.let { System.currentTimeMillis() - it < FAILED_MS } == true

    /** False when the lock must not show: no https, or a certificate the user let through. */
    fun secure(url: String) = WebRules.isHttps(url) && host(url) !in badCerts
    fun badCertificate(url: String) = WebRules.isHttps(url) && host(url) in badCerts

    /** True while "HTTPS only" keeps the http address [url] from loading. */
    fun holds(url: String): Boolean {
        val a = WebRules.parse(url) ?: return false
        return httpsOnly && a.scheme == "http" && !WebRules.isLocal(a.host) && a.host !in httpAllowed
    }

    // ------------------------------------------------------------ https only, http retry

    /** Main-frame request (network thread): with "HTTPS only", a page that goes to https, or the warning page; else null. */
    fun intercept(tab: Tab, req: WebResourceRequest): WebResourceResponse? {
        val url = req.url.toString()
        tab.mainUrl = url
        val a = WebRules.parse(url) ?: return null
        if (!holds(url)) return null
        val twin = WebRules.httpsTwin(url)
        val html = if (twin != null && !failed(a.host) && req.method.equals("GET", true)) {
            tab.httpFrom = url
            "<!DOCTYPE html><meta name=\"referrer\" content=\"no-referrer\"><script nonce=\"$nonce\">location.replace(${JSONObject.quote(twin)})</script>"
        } else warningPage(a.host)
        return WebResourceResponse("text/html", "utf-8", 200, "OK",
            mapOf("Cache-Control" to "no-store", "Content-Security-Policy" to "default-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-$nonce'"),
            ByteArrayInputStream(html.toByteArray()))
    }

    private fun warningPage(host: String): String {
        fun css(c: Int) = "#%06x".format(c and 0xFFFFFF)
        val p = ui.pal
        val name = host.replace("&", "&amp;").replace("<", "&lt;")
        return """<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Not secure</title>
<style>body{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;background:${css(p.bg)};color:${css(p.fg)};font:16px/1.5 sans-serif}
main{max-width:420px;padding:24px}h1{font-size:22px;line-height:1.3;margin:0 0 12px}p{color:${css(p.dim)};margin:0 0 24px;overflow-wrap:anywhere}
a{display:block;text-align:center;text-decoration:none;font-weight:600;border-radius:10px;padding:13px;margin-top:12px;background:${css(p.pill)};color:${css(p.fg)}}
a.first{background:${css(p.accent)};color:${css(p.onAccent)}}</style></head><body><main><h1>This site has no secure connection</h1>
<p>$name can only be opened over http. Others on the network can read and change what you see and type there.</p>
<a class="first" href="$SCHEME_BACK:$nonce">Go back</a><a href="$SCHEME_HTTP:$nonce">Continue with http</a></main></body></html>"""
    }

    /** What a tap on the warning page asks for, or null when [url] is no link of that page. */
    fun warningLink(url: String): String? = when (url) {
        "$SCHEME_BACK:$nonce" -> SCHEME_BACK
        "$SCHEME_HTTP:$nonce" -> SCHEME_HTTP
        else -> null
    }

    fun allowHttp(url: String?) { host(url).takeIf { it.isNotEmpty() }?.let { httpAllowed.add(it) } }

    /**
     * Main-frame redirect to [url]: WebView does not offer redirects to [intercept], so an http target is loaded
     * again as a request of its own. True when that happened.
     */
    fun redirected(tab: Tab, view: WebView, url: String): Boolean {
        tab.mainUrl = url
        val a = WebRules.parse(url) ?: return false
        if (!holds(url)) return false
        // Sent back from https to http of the same host: it has no https of its own.
        if (host(tab.httpFrom) == a.host) httpsFailed[a.host] = System.currentTimeMillis()
        view.loadUrl(url)
        return true
    }

    /** A page failed to load; opens the http address when https could not connect and that is allowed (true). */
    fun loadFailed(tab: Tab, view: WebView, url: String, error: Int): Boolean {
        val h = host(url)
        if (!WebRules.isHttps(url) || h.isEmpty()) return false
        val noConnection = error == WebViewClient.ERROR_CONNECT || error == WebViewClient.ERROR_TIMEOUT
        val typed = tab.httpRetry
        tab.httpRetry = ""
        val upgraded = tab.httpFrom
        tab.httpFrom = ""
        val http = when {
            httpsOnly && host(upgraded) == h && (noConnection || error == WebViewClient.ERROR_FAILED_SSL_HANDSHAKE) -> upgraded
            httpsOnly && host(typed) == h && noConnection -> typed
            !httpsOnly && host(typed) == h && noConnection -> typed
            else -> return false
        }
        httpsFailed[h] = System.currentTimeMillis()
        if (!httpsOnly) notice("$h has no https. Opened over http, not secure")
        view.post { if (tab.view === view) view.loadUrl(http) }
        return true
    }

    /**
     * Steps back in the page history: skips the entries of a host whose https failed, because going back to one
     * fails again and comes straight back here. 0 = no page left.
     */
    fun backSteps(view: WebView): Int {
        val list = view.copyBackForwardList()
        val at = list.currentIndex
        val here = list.getItemAtIndex(at)?.url
        var i = at - 1
        while (i >= 0) {
            val u = list.getItemAtIndex(i).url
            if (WebRules.isHttps(u) && failed(host(u)) && host(u) == host(here)) i-- else break
        }
        return if (i < 0) 0 else at - i
    }

    // ------------------------------------------------------------ certificate

    /** Asks for the page itself; everything else with a broken certificate stays blocked. */
    fun certificate(tab: Tab, view: WebView, handler: SslErrorHandler, error: SslError, shown: Boolean, back: () -> Unit) {
        val h = host(error.url)
        if (h.isEmpty() || h != host(tab.mainUrl)) { handler.cancel(); return }
        // HTTPS only: the address was http and its https is no use; the http warning page takes over.
        if (httpsOnly && host(tab.httpFrom) == h) {
            handler.cancel()
            loadFailed(tab, view, error.url, WebViewClient.ERROR_FAILED_SSL_HANDSHAKE)
            return
        }
        ask(tab, shown) {
            if (tab.view !== view) return@ask null
            var go = false
            val sh = Sheet(ui)
            sh.title("Connection is not private", h, R.drawable.ic_warning, RED)
            sh.note(when (error.primaryError) {
                SslError.SSL_EXPIRED -> "The certificate of this site has expired."
                SslError.SSL_NOTYETVALID -> "The certificate of this site is not valid yet. Check the date on this device."
                SslError.SSL_IDMISMATCH -> "The certificate belongs to another site."
                SslError.SSL_DATE_INVALID -> "The certificate has a wrong date. Check the date on this device."
                SslError.SSL_UNTRUSTED -> "The certificate was not issued by an authority this device trusts."
                else -> "The certificate of this site is not valid."
            }, ui.pal.fg)
            sh.note("Someone could be pretending to be $h to read passwords, messages or card details. Continue only when you know why this happens.")
            sh.guardTouches()
            sh.button("Go back", primary = true) { sh.dismiss() }
            sh.button("Continue once") { go = true; sh.dismiss() }
            sh.onDismiss = {
                if (go) { badCerts.add(h); handler.proceed() } else { handler.cancel(); back() }
            }
            sh
        }
    }

    /** A page started or a tab closed: exceptions of hosts no tab shows any more end ([open] = addresses of all tabs). */
    fun left(open: List<String>, view: WebView?) {
        if (badCerts.isEmpty()) return
        val here = open.map { host(it) }.toSet()
        // clearSslPreferences forgets all hosts at once, so it waits until the last one was left.
        if (badCerts.none { it in here }) { badCerts.clear(); view?.clearSslPreferences() }
    }

    // ------------------------------------------------------------ server sign-in

    /** Sign-in sheet of a server; only for the page's own host. */
    fun signIn(tab: Tab, view: WebView, handler: HttpAuthHandler, server: String, shown: Boolean) {
        if (!server.equals(host(tab.mainUrl), true)) { handler.cancel(); return }
        ask(tab, shown) {
            if (tab.view !== view) return@ask null
            var sent = false
            val sh = Sheet(ui)
            sh.title("Sign in", server, if (WebRules.isHttps(tab.mainUrl)) R.drawable.ic_lock else R.drawable.ic_warning)
            if (!secure(tab.mainUrl)) sh.note("This connection is not secure. Others on the network can read the password.", RED)
            val user = field("User name", InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS)
            val pass = field("Password", InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD)
            fun send() { sent = true; handler.proceed(user.text.toString(), pass.text.toString()); sh.dismiss() }
            pass.imeOptions = pass.imeOptions or EditorInfo.IME_ACTION_GO
            pass.setOnEditorActionListener { _, _, _ -> if (!sent) send(); true }
            for (f in listOf(user, pass)) sh.body.addView(f, LinearLayout.LayoutParams(-1, ui.dp(48)).apply { topMargin = ui.dp(10) })
            sh.guardTouches()
            sh.button("Sign in", primary = true) { if (!sent) send() }
            sh.button("Cancel") { sh.dismiss() }
            sh.onDismiss = { if (!sent) handler.cancel() }
            sh
        }
    }

    private fun field(label: String, type: Int) = EditText(NoAutofill(act)).apply {
        hint = label
        // Android would file the password under Ferrow itself, not under the site, and offer it for every other site.
        importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO
        contentDescription = label
        inputType = type
        setSingleLine()
        setHintTextColor(ui.pal.dim)
        setTextColor(ui.pal.fg)
        textSize = 15f
        background = ui.round(ui.pal.pill, 10)
        setPadding(ui.dp(14), 0, ui.dp(14), 0)
        imeOptions = EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
    }

    /** Asks at once for the tab on screen; for another tab when it is shown (see [shown]). */
    private fun ask(tab: Tab, shown: Boolean, question: () -> Sheet?) { if (shown && !act.isFinishing) put(tab, question) else tab.question = question }

    private class Asked(val tab: Tab, val question: () -> Sheet?, val sheet: Sheet)
    private var asked: Asked? = null

    private fun put(tab: Tab, question: () -> Sheet?) {
        asked?.sheet?.drop() // the same tab went on to another page: WebView gave up on the old question
        asked = null
        val sh = question() ?: return
        val mine = Asked(tab, question, sh)
        asked = mine
        val answer = sh.onDismiss
        sh.onDismiss = { if (asked === mine) asked = null; answer?.invoke() }
        sh.show()
    }

    /** [tab] is on the screen now: a question of another tab must not cover it and waits; its own waiting question comes. */
    fun shown(tab: Tab) {
        asked?.takeIf { it.tab !== tab }?.let { asked = null; it.sheet.drop(); it.tab.question = it.question }
        val q = tab.question ?: return
        tab.question = null
        put(tab, q)
    }

    companion object {
        const val SCHEME_BACK = "ferrow-back"
        const val SCHEME_HTTP = "ferrow-http"
        private const val FAILED_MS = 10 * 60_000L
        private const val RED = 0xFFFF4D5E.toInt()
    }
}
