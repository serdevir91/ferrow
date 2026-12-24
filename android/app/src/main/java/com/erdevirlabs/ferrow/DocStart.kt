package com.erdevirlabs.ferrow

import android.os.Build
import android.util.Log
import android.webkit.WebView
import org.chromium.support_lib_boundary.WebViewProviderBoundaryInterface
import org.chromium.support_lib_boundary.WebViewProviderFactoryBoundaryInterface
import java.lang.reflect.InvocationHandler
import java.lang.reflect.Proxy

/**
 * Scripts that run in every frame of a page before the page's own scripts. The system WebView can do this, but offers it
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

    /** Runs [js] at the start of every document and frame of [view] from its next load on. Main thread. */
    fun add(view: WebView, js: String): Boolean {
        if (!supported) return false
        return try {
            cast<WebViewProviderBoundaryInterface>(factory!!.createWebView(view)).addDocumentStartJavaScript(js, arrayOf("*"))
            true
        } catch (e: Throwable) { Log.w("Ferrow", "document start script refused: $e"); false }
    }
}
