package org.chromium.support_lib_boundary

import android.webkit.WebSettings
import android.webkit.WebView
import java.lang.reflect.InvocationHandler

/**
 * The part of WebView's support-library boundary that Ferrow uses ([com.erdevirlabs.ferrow.DocStart]). WebView looks
 * these interfaces up by their full name on its own side, so package, names and signatures must stay as they are.
 */
interface WebViewProviderFactoryBoundaryInterface {
    fun createWebView(webview: WebView): InvocationHandler
    fun getSupportedFeatures(): Array<String>
    fun getWebkitToCompatConverter(): InvocationHandler
}

interface WebViewProviderBoundaryInterface {
    fun addDocumentStartJavaScript(script: String, allowedOriginRules: Array<String>): InvocationHandler
}

interface ScriptHandlerBoundaryInterface {
    fun remove()
}

interface WebkitToCompatConverterBoundaryInterface {
    fun convertSettings(webSettings: WebSettings): InvocationHandler
}

interface WebSettingsBoundaryInterface {
    fun setUserAgentMetadataFromMap(uaMetadata: Map<String, Any?>)
    fun getUserAgentMetadataMap(): Map<String, Any?>
}
