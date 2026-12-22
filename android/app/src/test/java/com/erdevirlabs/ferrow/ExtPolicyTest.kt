package com.erdevirlabs.ferrow

import org.json.JSONArray
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ExtPolicyTest {
    private val own = "https://abcdefghijklmnopabcdefghijklmnop.ferrow-ext/"
    private fun content(m: String, vararg a: Any, open: Boolean = false) = ExtPolicy.refuse(m, JSONArray(a.toList()), open, own)

    @Test fun contentScriptsGetMessagingAndStorageOnly() {
        for (m in listOf("send", "connect", "pmsg", "pclose", "resp", "frames", "report")) assertNull(m, content(m))
        for (m in listOf("storage.get", "storage.set", "storage.remove", "storage.clear", "storage.bytes")) {
            assertNull(content(m, "local")); assertNull(content(m, "sync"))
            assertNotNull(content(m, "session")); assertNull(content(m, "session", open = true))
            assertNotNull(content(m, "other", open = true))
        }
        for (m in listOf("tabs.query", "tabs.get", "tabs.current", "tabs.create", "tabs.update", "tabs.remove", "tabs.reload", "tabs.duplicate", "tabs.capture",
            "tabs.send", "tabs.connect", "scripting.run", "scripting.css", "dnr.update", "dnr.enabled", "alarms.create", "alarms.clearAll", "action.badge",
            "action.popup", "action.open", "notify", "runtime.options", "runtime.reload", "permissions.contains", "storage.access", "", "unknown")) assertNotNull(m, content(m, "local"))
    }

    @Test fun contentScriptsFetchOwnFilesOnly() {
        assertNull(content("fetch", own + "a.json"))
        assertNotNull(content("fetch", "https://bank.com/"))
        assertNotNull(content("fetch", own.removeSuffix("/") + ".evil.com/"))
    }

    @Test fun tabsOpenOnlyPages() {
        for (u in listOf("", "about:blank", "https://a.com/", "http://a.com/", own + "options.html")) assertTrue(u, ExtPolicy.mayOpen(u, own))
        for (u in listOf("javascript:alert(1)", "JavaScript:alert(1)", "file:///data/x", "content://x/y", "data:text/html,x", "intent://x", "about:srcdoc", "https://"))
            assertFalse(u, ExtPolicy.mayOpen(u, own))
    }
}
