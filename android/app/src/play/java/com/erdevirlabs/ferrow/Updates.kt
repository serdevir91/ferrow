package com.erdevirlabs.ferrow

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.widget.Toast
import com.google.android.play.core.appupdate.AppUpdateInfo
import com.google.android.play.core.appupdate.AppUpdateManager
import com.google.android.play.core.appupdate.AppUpdateManagerFactory
import com.google.android.play.core.appupdate.AppUpdateOptions
import com.google.android.play.core.install.InstallStateUpdatedListener
import com.google.android.play.core.install.model.AppUpdateType
import com.google.android.play.core.install.model.InstallStatus
import com.google.android.play.core.install.model.UpdateAvailability

/**
 * Play build: updates come from Google Play through Play In-App Updates (flexible flow).
 * Same entry points as the GitHub flavor's self-updater, which this flavor must never contain.
 */
object Updates {
    const val AUTO_INTERVAL_MS = 12L * 3600_000
    private const val REQUEST = 4711
    private var listener: InstallStateUpdatedListener? = null

    fun cleanup(ctx: Context) {}

    /** Automatic check, at most every 12 h; a finished download always offers the restart. */
    fun autoCheck(act: Activity, ui: Ui, p: Prefs, openUrl: (String) -> Unit, beforeInstall: () -> Unit) {
        val m = AppUpdateManagerFactory.create(act)
        val now = System.currentTimeMillis()
        val due = p.autoUpdate && now - p.lastUpdateCheck >= AUTO_INTERVAL_MS
        m.appUpdateInfo.addOnSuccessListener { info ->
            if (act.isFinishing) return@addOnSuccessListener
            if (info.installStatus() == InstallStatus.DOWNLOADED) { askRestart(act, ui, m, beforeInstall); return@addOnSuccessListener }
            if (!due) return@addOnSuccessListener
            p.lastUpdateCheck = now
            if (available(info)) start(act, ui, m, info, beforeInstall)
        }
    }

    /** Settings "Check for updates". Outside Play (sideloaded, no Play Store) it opens the store page. */
    fun manual(act: Activity, ui: Ui, p: Prefs, openUrl: (String) -> Unit) {
        Toast.makeText(act, "Checking for updates…", Toast.LENGTH_SHORT).show()
        val m = AppUpdateManagerFactory.create(act)
        m.appUpdateInfo.addOnSuccessListener { info ->
            if (act.isFinishing) return@addOnSuccessListener
            p.lastUpdateCheck = System.currentTimeMillis()
            when {
                info.installStatus() == InstallStatus.DOWNLOADED -> askRestart(act, ui, m) {}
                available(info) -> start(act, ui, m, info) {}
                else -> Toast.makeText(act, "Ferrow is up to date", Toast.LENGTH_SHORT).show()
            }
        }.addOnFailureListener { openStore(act) }
    }

    private fun available(info: AppUpdateInfo) =
        info.updateAvailability() == UpdateAvailability.UPDATE_AVAILABLE && info.isUpdateTypeAllowed(AppUpdateType.FLEXIBLE)

    /** Play downloads in the background; when done, Ferrow asks to restart. */
    private fun start(act: Activity, ui: Ui, m: AppUpdateManager, info: AppUpdateInfo, beforeInstall: () -> Unit) {
        listener?.let { m.unregisterListener(it) }
        val l = InstallStateUpdatedListener { state ->
            if (state.installStatus() == InstallStatus.DOWNLOADED) {
                listener?.let { m.unregisterListener(it) }
                listener = null
                act.runOnUiThread { if (!act.isFinishing) askRestart(act, ui, m, beforeInstall) }
            }
        }
        listener = l
        m.registerListener(l)
        try {
            m.startUpdateFlowForResult(info, act, AppUpdateOptions.defaultOptions(AppUpdateType.FLEXIBLE), REQUEST)
        } catch (e: Exception) {
            m.unregisterListener(l)
            listener = null
            openStore(act)
        }
    }

    private fun askRestart(act: Activity, ui: Ui, m: AppUpdateManager, beforeInstall: () -> Unit) {
        ui.dialog().setTitle("Update ready")
            .setMessage("A new Ferrow version is downloaded. Ferrow restarts to install it; your tabs are kept.")
            .setPositiveButton("Restart now") { _, _ -> beforeInstall(); m.completeUpdate() }
            .setNegativeButton("Later", null)
            .show()
    }

    private fun openStore(act: Activity) {
        val id = act.packageName
        try {
            act.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse("market://details?id=$id")))
        } catch (e: Exception) {
            try { act.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse("https://play.google.com/store/apps/details?id=$id"))) } catch (_: Exception) {}
        }
    }
}
