package com.erdevirlabs.ferrow

import android.app.Activity
import android.app.role.RoleManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.SystemClock
import android.provider.Settings

/**
 * Default browser: Android's browser role (API 29+, system dialog) or the default apps screen.
 * Ferrow asks once on start ([offer]); Settings has a button ([request]).
 */
object DefaultBrowser {
    const val REQ_ROLE = 41
    private var askedAt = 0L

    fun isDefault(ctx: Context): Boolean {
        if (Build.VERSION.SDK_INT >= 29) {
            val rm = ctx.getSystemService(RoleManager::class.java)
            if (rm != null && rm.isRoleAvailable(RoleManager.ROLE_BROWSER)) return rm.isRoleHeld(RoleManager.ROLE_BROWSER)
        }
        val r = ctx.packageManager.resolveActivity(Intent(Intent.ACTION_VIEW, Uri.parse("https://example.com")), PackageManager.MATCH_DEFAULT_ONLY)
        return r?.activityInfo?.packageName == ctx.packageName
    }

    /** System "Set Ferrow as default browser?" dialog; the default apps screen where that dialog does not exist. */
    fun request(a: Activity) {
        if (Build.VERSION.SDK_INT >= 29) {
            val rm = a.getSystemService(RoleManager::class.java)
            if (rm != null && rm.isRoleAvailable(RoleManager.ROLE_BROWSER)) {
                askedAt = SystemClock.uptimeMillis()
                @Suppress("DEPRECATION") a.startActivityForResult(rm.createRequestRoleIntent(RoleManager.ROLE_BROWSER), REQ_ROLE)
                return
            }
        }
        openSettings(a)
    }

    /**
     * Result of [request]. Android answers "no" at once, without a dialog, after the user said no twice:
     * then the default apps screen opens, where the user can still pick Ferrow.
     */
    fun onResult(a: Activity, requestCode: Int): Boolean {
        if (requestCode != REQ_ROLE) return false
        if (!isDefault(a) && SystemClock.uptimeMillis() - askedAt < 600) openSettings(a)
        return true
    }

    private fun openSettings(a: Activity) {
        for (action in listOf(Settings.ACTION_MANAGE_DEFAULT_APPS_SETTINGS, Settings.ACTION_SETTINGS)) {
            try { a.startActivity(Intent(action)); return } catch (e: Exception) {}
        }
    }

    /** Asks once (first start) whether Ferrow should become the default browser. */
    fun offer(a: Activity, ui: Ui, p: Prefs) {
        if (p.defaultAsked) return
        p.defaultAsked = true
        if (isDefault(a)) return
        val sh = Sheet(ui)
        sh.title("Make Ferrow your default browser?", null, R.drawable.ic_globe)
        sh.note("Links from other apps then open in Ferrow, with ad blocking. You can change this any time in Settings.")
        sh.button("Make default", primary = true) { sh.dismiss(); request(a) }
        sh.button("Not now") { sh.dismiss() }
        sh.show()
    }
}
