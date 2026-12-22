package com.erdevirlabs.ferrow

import android.app.Activity
import android.text.InputType
import android.view.View
import android.webkit.JsPromptResult
import android.webkit.JsResult
import android.widget.EditText
import android.widget.LinearLayout

/**
 * `alert`, `confirm`, `prompt` and "leave this page?" as Ferrow sheets that name the site. All pages share one
 * renderer, which stands still until the answer: so a page that is not on screen gets "cancel" at once, and so does
 * an open question when another tab comes to the screen.
 */
class JsDialogs(private val act: Activity, private val ui: Ui) {
    enum class Kind { ALERT, CONFIRM, PROMPT, LEAVE }

    private var open: Sheet? = null

    fun leave() { open?.dismiss() }

    /** Always true: Ferrow answers [r] itself. [url] = the frame that asks. */
    fun ask(kind: Kind, tab: Tab, url: String?, text: String?, preset: String?, r: JsResult, shown: Boolean): Boolean {
        if (tab.dialogPage != tab.loads) { tab.dialogPage = tab.loads; tab.dialogs = 0; tab.dialogsOff = false }
        if (!shown || open != null || act.isFinishing || (tab.dialogsOff && kind != Kind.LEAVE)) {
            // A page the user does not see may go; everything else is a no.
            if (kind == Kind.LEAVE && !shown) r.confirm() else r.cancel()
            return true
        }
        val sh = Sheet(ui)
        var field: EditText? = null
        var answered = false
        fun yes() {
            if (answered) return
            answered = true
            field?.let { (r as JsPromptResult).confirm(it.text.toString()) } ?: r.confirm()
            sh.dismiss()
        }
        if (kind == Kind.LEAVE) {
            sh.title("Leave this page?", site(url, tab), R.drawable.ic_warning)
            sh.note("Changes you made may not be saved.", ui.pal.fg)
        } else {
            sh.title("${site(url, tab)} says", null, R.drawable.ic_globe)
            val t = text.orEmpty().take(MAX_TEXT).trim()
            if (t.isNotEmpty()) sh.note(t, ui.pal.fg).textSize = 15f
        }
        if (kind == Kind.PROMPT) field = EditText(NoAutofill(act)).apply {
            setText(preset.orEmpty().take(MAX_TEXT))
            contentDescription = "Answer"
            importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
            setSingleLine(); setSelectAllOnFocus(true)
            setTextColor(ui.pal.fg); textSize = 15f
            background = ui.round(ui.pal.pill, Ui.MAX_RADIUS)
            setPadding(ui.dp(14), 0, ui.dp(14), 0)
            setOnEditorActionListener { _, _, _ -> yes(); true }
            sh.body.addView(this, LinearLayout.LayoutParams(-1, ui.dp(48)).apply { topMargin = ui.dp(10) })
        }
        sh.button(if (kind == Kind.LEAVE) "Leave" else "OK", primary = true) { yes() }
        if (kind != Kind.ALERT) sh.button(if (kind == Kind.LEAVE) "Stay" else "Cancel") { sh.dismiss() }
        if (kind != Kind.LEAVE && ++tab.dialogs > 2) sh.button("No more messages from this page") { tab.dialogsOff = true; sh.dismiss() }
        open = sh
        sh.onDismiss = { open = null; if (!answered) r.cancel() }
        sh.show()
        return true
    }

    /** The host of the asking frame, or of the page for a frame without an address of its own. */
    private fun site(url: String?, tab: Tab) =
        (WebRules.parse(url)?.host?.ifEmpty { null } ?: WebRules.parse(tab.mainUrl)?.host?.ifEmpty { null }) ?: "This page"

    private companion object { const val MAX_TEXT = 2000 }
}
