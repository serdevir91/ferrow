package com.erdevirlabs.ferrow

import org.json.JSONArray

/** What an extension context may ask for. No Android classes: tested in ExtPolicyTest. */
object ExtPolicy {
    /** Calls a content script may make. Everything else belongs to the background and the extension's own pages, as in Chrome. */
    private val CONTENT = setOf("storage.get", "storage.bytes", "storage.set", "storage.remove", "storage.clear",
        "send", "connect", "pmsg", "pclose", "resp", "frames", "fetch", "report")

    /**
     * Why call [method] with arguments [a] is refused for a content script, or null when it may run. [sessionOpen] = the
     * extension opened `storage.session` to content scripts; [own] = the extension's origin, the only one it may fetch.
     */
    fun refuse(method: String, a: JSONArray, sessionOpen: Boolean, own: String): String? = when {
        method !in CONTENT -> "Not allowed in a content script."
        method.startsWith("storage.") && a.optString(0) !in setOf("local", "sync") && !(a.optString(0) == "session" && sessionOpen) ->
            "Access to storage is not allowed from this context."
        method == "fetch" && !a.optString(0).startsWith(own) -> "Failed to fetch"
        else -> null
    }

    /** Addresses `tabs.create` and `tabs.update` accept: web pages, an empty page and the extension's own pages. */
    fun mayOpen(url: String, own: String): Boolean = url.isEmpty() || url == "about:blank" || url.startsWith(own) || WebRules.isWeb(url)
}
