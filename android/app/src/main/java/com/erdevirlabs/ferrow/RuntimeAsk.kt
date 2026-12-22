package com.erdevirlabs.ferrow

import android.app.Activity
import android.content.pm.PackageManager

/** Android's own permission questions, one at a time, with the answer as a callback. The activity passes [result] on. */
class RuntimeAsk(private val act: Activity) {
    private var pending: (() -> Unit)? = null

    private fun has(name: String) = act.checkSelfPermission(name) == PackageManager.PERMISSION_GRANTED

    /** Asks for the missing ones of [names]; [any]: one granted permission is enough (exact or approximate location). */
    fun ask(names: List<String>, any: Boolean = false, done: (Boolean) -> Unit) {
        fun ok() = if (any) names.any { has(it) } else names.all { has(it) }
        if (names.isEmpty() || ok()) { done(true); return }
        if (pending != null) { done(false); return }
        pending = { done(ok()) }
        try { act.requestPermissions(names.toTypedArray(), CODE) } catch (e: Exception) { pending = null; done(false) }
    }

    /** From onRequestPermissionsResult; true when it was ours. */
    fun result(code: Int): Boolean {
        if (code != CODE) return false
        val p = pending
        pending = null
        p?.invoke()
        return true
    }

    private companion object { const val CODE = 7421 }
}
