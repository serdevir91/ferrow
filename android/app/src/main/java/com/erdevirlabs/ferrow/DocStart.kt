package com.erdevirlabs.ferrow

import android.os.Build
import android.util.Log
import android.webkit.WebView
import org.chromium.support_lib_boundary.ScriptHandlerBoundaryInterface
import org.chromium.support_lib_boundary.WebSettingsBoundaryInterface
import org.chromium.support_lib_boundary.WebViewProviderBoundaryInterface
import org.chromium.support_lib_boundary.WebViewProviderFactoryBoundaryInterface
import org.chromium.support_lib_boundary.WebkitToCompatConverterBoundaryInterface
import java.lang.reflect.InvocationHandler
import java.lang.reflect.Proxy

/**
 * Scripts that run in every frame of a page before the page's own scripts, and the client hints. The system WebView can do this, but offers it
 * only through the boundary that androidx.webkit uses; this is the same call without the library. [add] gives false
 * where it is missing (Android 8, very old WebViews): Ferrow then injects after the page has started, as before.
 */
object DocStart {
    private val factory: WebViewProviderFactoryBoundaryInterface? by lazy {
        if (Build.VERSION.SDK_INT < 28) return@lazy null
        try {
            val m = Class.forName("org.chromium.support_lib_glue.SupportLibReflectionUtil", false, WebView.getWebViewClassLoader())
                .getDeclaredMethod("createWebViewProviderFactory")
            cast<WebViewProviderFactoryBoundaryInterface>(m.invoke(null) as InvocationHandler)
        } catch (e: Throwable) { Log.w("Ferrow", "no document start scripts: $e"); null }
    }

    val supported: Boolean by lazy {
        try { factory?.getSupportedFeatures()?.any { it.startsWith("DOCUMENT_START_SCRIPT") } == true } catch (e: Throwable) { false }
    }

    private inline fun <reified T> cast(h: InvocationHandler): T =
        Proxy.newProxyInstance(DocStart::class.java.classLoader, arrayOf(T::class.java), h) as T

    /** A script that [addScript] added. */
    class Added(private val h: ScriptHandlerBoundaryInterface) {
        /** Stops with the next load. Main thread. */
        fun remove() { try { h.remove() } catch (e: Throwable) { Log.w("Ferrow", "document start script stays: $e") } }
    }

    /** Runs [js] at the start of every document and frame of [view] from its next load on; null when refused. Main thread. */
    fun addScript(view: WebView, js: String): Added? {
        if (!supported) return null
        return try {
            Added(cast(cast<WebViewProviderBoundaryInterface>(factory!!.createWebView(view)).addDocumentStartJavaScript(js, arrayOf("*"))))
        } catch (e: Throwable) { Log.w("Ferrow", "document start script refused: $e"); null }
    }

    fun add(view: WebView, js: String): Boolean = addScript(view, js) != null

    private val canHint: Boolean by lazy {
        try { factory?.getSupportedFeatures()?.any { it.startsWith("USER_AGENT_METADATA") } == true } catch (e: Throwable) { false }
    }
    /** What this phone's web engine says about itself when nobody changed it. */
    private var phoneHints: Map<String, Any?>? = null

    /** Client hints (Sec-CH-UA..., navigator.userAgentData) of [view]: its own ones through [change], or its own again (null). Main thread. */
    fun clientHints(view: WebView, change: ((Map<String, Any?>) -> Map<String, Any?>)?) {
        if (change == null && phoneHints == null) return // never changed in any view
        if (!canHint) return
        try {
            val s = cast<WebSettingsBoundaryInterface>(cast<WebkitToCompatConverterBoundaryInterface>(factory!!.getWebkitToCompatConverter()).convertSettings(view.settings))
            val own = phoneHints ?: s.getUserAgentMetadataMap().also { phoneHints = it }
            s.setUserAgentMetadataFromMap(change?.invoke(own) ?: own)
        } catch (e: Throwable) { Log.w("Ferrow", "client hints refused: $e") }
    }
}
