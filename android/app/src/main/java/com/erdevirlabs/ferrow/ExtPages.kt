package com.erdevirlabs.ferrow

import android.app.Dialog
import android.graphics.Color
import android.graphics.drawable.ColorDrawable
import android.view.Gravity
import android.view.ViewGroup
import android.view.Window
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout

/**
 * Extension pages: the toolbar popup in a bottom sheet ([popup]), options and other extension pages in
 * a full-screen dialog ([open]), and the main-menu "Extensions" sheet ([actions]) that lists them.
 * Each page is its own WebView on the fake origin, destroyed when it closes (no WebView stays behind).
 */
object ExtPages {
    private fun ui(): Ui? = ExtRuntime.host?.extUi

    /** The extension's popup (action.default_popup) in a sheet. */
    fun popup(w: WebExt, on: Ui? = null) {
        val ui = on ?: ui() ?: return
        val path = ExtRuntime.popups[w.id]?.takeIf { it.isNotEmpty() } ?: w.popup ?: run { w.options?.let { open(w, it, ui) }; return }
        val sh = Sheet(ui)
        val head = ui.row().apply { setPadding(0, 0, 0, ui.dp(8)) }
        val icon = ImageView(ui.ctx).apply {
            val b = ExtInstall.iconOf(w, 32)
            if (b != null) setImageBitmap(b) else { setImageResource(R.drawable.ic_extension); imageTintList = android.content.res.ColorStateList.valueOf(ui.pal.accent) }
        }
        head.addView(icon, LinearLayout.LayoutParams(ui.dp(24), ui.dp(24)))
        head.addView(ui.text(w.name, 15f, ui.pal.fg, bold = true).apply { setSingleLine(); ellipsize = android.text.TextUtils.TruncateAt.END },
            LinearLayout.LayoutParams(0, -2, 1f).apply { marginStart = ui.dp(10) })
        w.options?.let { o -> head.addView(ui.icon(R.drawable.ic_settings, 40, 10, ui.pal.dim, "Options") { sh.dismiss(); open(w, o, ui) }) }
        head.addView(ui.icon(R.drawable.ic_close, 40, 10, ui.pal.dim, "Close") { sh.dismiss() })
        sh.body.addView(head)
        var view: android.webkit.WebView? = null
        val v = ExtRuntime.pageView(ui.ctx, w.id, fit = true) { sh.dismiss() }
        view = v
        v.setBackgroundColor(Color.TRANSPARENT)
        val h = minOf(ui.dp(560), (ui.ctx.resources.displayMetrics.heightPixels * 0.66f).toInt())
        sh.body.addView(FrameLayout(ui.ctx).apply {
            background = ui.round(Color.WHITE, 8)
            clipToOutline = true
            addView(v, FrameLayout.LayoutParams(-1, -1))
        }, LinearLayout.LayoutParams(-1, h))
        sh.onDismiss = { view?.let { ExtRuntime.pageClosed(it) }; view = null }
        v.loadUrl(w.origin + path)
        sh.show()
    }

    fun options(w: WebExt, on: Ui? = null) {
        val o = w.options ?: run { (on ?: ui())?.let { Notice.show(it.ctx, it, "${w.name} has no options page") }; return }
        open(w, o, on)
    }

    /** Any page of the extension ([path] inside the package) full screen, with a close bar. */
    fun open(w: WebExt, path: String, on: Ui? = null) {
        val ui = on ?: ui() ?: return
        val pal = ui.pal
        val d = Dialog(ui.ctx, android.R.style.Theme_DeviceDefault_NoActionBar)
        d.requestWindowFeature(Window.FEATURE_NO_TITLE)
        var view: android.webkit.WebView? = null
        val v = ExtRuntime.pageView(ui.ctx, w.id) { d.dismiss() }
        view = v
        // Options pages are made for a desktop window: lay out wide and fit the screen.
        v.settings.useWideViewPort = true
        v.settings.loadWithOverviewMode = true
        v.settings.builtInZoomControls = true
        v.settings.displayZoomControls = false
        val bar = ui.row(ui.icon(R.drawable.ic_back, desc = "Close") { d.dismiss() },
            ui.text(w.name, 17f, pal.fg, bold = true).apply { setSingleLine(); ellipsize = android.text.TextUtils.TruncateAt.END }).apply {
            setBackgroundColor(pal.bar)
            setPadding(ui.dp(4), 0, ui.dp(12), 0)
        }
        val root = LinearLayout(ui.ctx).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(pal.bg)
            fitsSystemWindows = true
            addView(bar, LinearLayout.LayoutParams(-1, ui.dp(56)))
            addView(v, LinearLayout.LayoutParams(-1, 0, 1f))
        }
        d.setContentView(root)
        d.window?.apply {
            setBackgroundDrawable(ColorDrawable(pal.bg))
            setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)
            setGravity(Gravity.FILL)
        }
        d.setOnKeyListener { _, code, e ->
            if (code == android.view.KeyEvent.KEYCODE_BACK && e.action == android.view.KeyEvent.ACTION_UP) {
                if (v.canGoBack()) v.goBack() else d.dismiss(); true
            } else code == android.view.KeyEvent.KEYCODE_BACK
        }
        d.setOnDismissListener { view?.let { ExtRuntime.pageClosed(it) }; view = null }
        v.loadUrl(w.origin + path)
        d.show()
    }

    /** Main menu "Extensions": the enabled Chrome extensions (tap = popup), user scripts on this page, and manage. */
    fun actions(pageUrl: String, incognito: Boolean, near: android.view.View? = null) {
        val ui = ui() ?: return
        val h = ExtRuntime.host ?: return
        val sh = Sheet(ui)
        sh.title("Extensions", if (incognito) "Incognito: only extensions you allowed" else null, R.drawable.ic_extension)
        val exts = Extensions.list.filter { it.enabled && (!incognito || it.incognito) }
        for (e in exts) {
            val w = e.web
            val badge = ExtRuntime.badges[e.id].orEmpty()
            val here = Extensions.active(pageUrl, incognito).any { it.id == e.id }
            val sub = listOfNotNull(if (here) "Runs on this page" else null, badge.takeIf { it.isNotBlank() }?.let { "Badge: $it" },
                when { w == null -> e.kind; w.popup != null -> null; w.options != null -> "Options"; else -> "No popup" }).joinToString(" · ")
            val row = sh.item(R.drawable.ic_extension, e.name, sub.ifBlank { null }) {
                if (w == null) { sh.dismiss(); h.extManage(); return@item }
                if (w.popup != null || w.options != null) { sh.dismiss(); ExtRuntime.userInvoked(w.id); popup(w) }
            }
            if (w != null) ExtInstall.iconOf(w, 32)?.let { b -> (row.getChildAt(0) as? ImageView)?.apply { setImageBitmap(b); imageTintList = null } }
        }
        if (exts.isEmpty()) sh.note("No extensions on. Add them from the Chrome Web Store: open an extension's page there and tap Add to Ferrow.")
        sh.divider()
        sh.item(R.drawable.ic_globe, "Chrome Web Store", "Find extensions") { sh.dismiss(); h.extOpenTab("https://chromewebstore.google.com/", true) }
        sh.item(R.drawable.ic_settings, "Manage extensions", null) { sh.dismiss(); h.extManage() }
        sh.show(near = near)
    }
}
