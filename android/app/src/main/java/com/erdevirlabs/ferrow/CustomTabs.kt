package com.erdevirlabs.ferrow

import android.app.Service
import android.content.Intent
import android.os.Binder
import android.os.IBinder
import android.os.Parcel

/**
 * Tells other apps that Ferrow takes Custom Tabs links. Apps find browsers through this service; without it many of them
 * leave Ferrow out and use Chrome or their own web view. The link itself comes as a normal VIEW intent and opens in a
 * normal tab, so a session is accepted but changes nothing: no preloading, no messages, no file from the calling app.
 *
 * Interface `ICustomTabsService` of androidx.browser, written by hand (no androidx here). The calls only read numbers.
 */
class CustomTabs : Service() {
    override fun onBind(intent: Intent?): IBinder = binder

    private val binder = object : Binder() {
        override fun onTransact(code: Int, data: Parcel, reply: Parcel?, flags: Int): Boolean {
            if (code == INTERFACE_TRANSACTION) { reply?.writeString(NAME); return true }
            val answer = when (code) {
                WARMUP, NEW_SESSION, NEW_SESSION_EXTRAS -> 1
                POST_MESSAGE -> -1 // RESULT_FAILURE_DISALLOWED
                EXTRA_COMMAND -> 0 // null Bundle
                in FIRST..LAST -> 0 // false
                else -> return super.onTransact(code, data, reply, flags)
            }
            data.enforceInterface(NAME)
            reply?.writeNoException()
            reply?.writeInt(answer)
            return true
        }
    }

    private companion object {
        const val NAME = "android.support.customtabs.ICustomTabsService"
        const val FIRST = 2
        const val WARMUP = 2
        const val NEW_SESSION = 3
        const val EXTRA_COMMAND = 5
        const val POST_MESSAGE = 8
        const val NEW_SESSION_EXTRAS = 10
        const val LAST = 14
    }
}
