package com.erdevirlabs.ferrow

import android.app.Activity
import android.app.KeyguardManager
import android.content.Context
import android.hardware.biometrics.BiometricManager
import android.hardware.biometrics.BiometricPrompt
import android.os.Build
import android.os.CancellationSignal

/** Asks for the phone's own screen lock (fingerprint, face, PIN, pattern). Main thread only. */
object ScreenLock {
    private const val REQ = 0x5C1
    private var waiting: ((Boolean) -> Unit)? = null

    /** False when the phone has no screen lock: then there is nothing to ask for. */
    fun available(ctx: Context) = (ctx.getSystemService(Context.KEYGUARD_SERVICE) as KeyguardManager).isDeviceSecure

    /** [done] gets true after a successful unlock, false when it was cancelled. The activity passes its results to [result]. */
    fun ask(act: Activity, title: String, done: (Boolean) -> Unit) {
        if (!available(act)) { done(true); return }
        if (Build.VERSION.SDK_INT >= 30) {
            BiometricPrompt.Builder(act).setTitle(title).setSubtitle("Use your screen lock")
                .setAllowedAuthenticators(BiometricManager.Authenticators.BIOMETRIC_WEAK or BiometricManager.Authenticators.DEVICE_CREDENTIAL)
                .build()
                .authenticate(CancellationSignal(), act.mainExecutor, object : BiometricPrompt.AuthenticationCallback() {
                    override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult?) = done(true)
                    override fun onAuthenticationError(code: Int, msg: CharSequence?) = done(false)
                })
            return
        }
        @Suppress("DEPRECATION")
        val i = (act.getSystemService(Context.KEYGUARD_SERVICE) as KeyguardManager).createConfirmDeviceCredentialIntent(title, "Use your screen lock")
        if (i == null) { done(true); return }
        waiting = done
        @Suppress("DEPRECATION") act.startActivityForResult(i, REQ)
    }

    /** True when the result belonged to the question. */
    fun result(requestCode: Int, resultCode: Int): Boolean {
        if (requestCode != REQ) return false
        val w = waiting
        waiting = null
        w?.invoke(resultCode == Activity.RESULT_OK)
        return true
    }
}
