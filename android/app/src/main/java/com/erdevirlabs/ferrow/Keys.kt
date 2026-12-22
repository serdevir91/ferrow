package com.erdevirlabs.ferrow

import android.view.KeyEvent

/** Shortcuts of a hardware keyboard, the same as in desktop browsers. No Android state, so it runs in unit tests. */
object Keys {
    enum class Cmd { NEW_TAB, CLOSE_TAB, REOPEN_TAB, ADDRESS, FIND, RELOAD, NEXT_TAB, PREVIOUS_TAB, TAB_NUMBER, LAST_TAB }

    /** [number] = the 0-based tab for [Cmd.TAB_NUMBER]. */
    data class Hit(val cmd: Cmd, val number: Int = 0)

    /** The command for a key press, or null when the page should get it. Ctrl+Alt is AltGr on many layouts: never ours. */
    fun map(code: Int, ctrl: Boolean, shift: Boolean, alt: Boolean): Hit? {
        if (alt) return null
        if (!ctrl) return if (code == KeyEvent.KEYCODE_F5) Hit(Cmd.RELOAD) else null
        if (code == KeyEvent.KEYCODE_TAB) return Hit(if (shift) Cmd.PREVIOUS_TAB else Cmd.NEXT_TAB)
        if (shift) return if (code == KeyEvent.KEYCODE_T) Hit(Cmd.REOPEN_TAB) else null
        return when (code) {
            KeyEvent.KEYCODE_T -> Hit(Cmd.NEW_TAB)
            KeyEvent.KEYCODE_W -> Hit(Cmd.CLOSE_TAB)
            KeyEvent.KEYCODE_L -> Hit(Cmd.ADDRESS)
            KeyEvent.KEYCODE_F -> Hit(Cmd.FIND)
            KeyEvent.KEYCODE_R -> Hit(Cmd.RELOAD)
            in KeyEvent.KEYCODE_1..KeyEvent.KEYCODE_8 -> Hit(Cmd.TAB_NUMBER, code - KeyEvent.KEYCODE_1)
            KeyEvent.KEYCODE_9 -> Hit(Cmd.LAST_TAB)
            else -> null
        }
    }
}
