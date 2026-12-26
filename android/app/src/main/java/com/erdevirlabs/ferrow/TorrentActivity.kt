package com.erdevirlabs.ferrow

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.StatFs
import android.view.Gravity
import android.view.View
import android.view.WindowManager
import android.widget.CheckBox
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.TextView

/**
 * A magnet link or `.torrent` file, from a page, another app or the download list: shows the files in a sheet, and the
 * user chooses what to download. Nothing is saved before that; closing the sheet forgets the torrent.
 */
class TorrentActivity : Activity() {
    private lateinit var ui: Ui
    private var sheet: Sheet? = null
    private var add = 0L
    private var started = false
    private var picked: List<Int> = emptyList()
    private val main = Handler(Looper.getMainLooper())
    private val incognito by lazy { intent.getBooleanExtra(Torrents.EXTRA_INCOGNITO, false) }

    override fun onCreate(savedInstanceState: Bundle?) {
        val p = Prefs(this)
        super.onCreate(savedInstanceState)
        ui = Ui(this, Palette.of(this, p, incognito))
        if (incognito && !p.incognitoScreenshots) window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        // What lies behind shows through, the system bars included.
        window.addFlags(WindowManager.LayoutParams.FLAG_DRAWS_SYSTEM_BAR_BACKGROUNDS)
        @Suppress("DEPRECATION") run { window.statusBarColor = 0; window.navigationBarColor = 0 }
        if (Build.VERSION.SDK_INT >= 30) window.setDecorFitsSystemWindows(false)
        setContentView(View(this))
        val sh = Sheet(ui, alone = true)
        sheet = sh
        sh.title("Torrent", "Opening…", R.drawable.ic_download)
        sh.onDismiss = { finish() }
        window.decorView.post { if (!isFinishing) sh.show() }
        Downloads.io.execute {
            val (n, err) = try { Torrents.take(this, intent) } catch (e: Throwable) { 0L to "The torrent cannot be opened." }
            runOnUiThread {
                add = n
                if (isFinishing) { if (n > 0) Torrents.drop(n) } else if (err.isNotEmpty()) failed(err) else look()
            }
        }
    }

    override fun onDestroy() {
        super.onDestroy()
        main.removeCallbacksAndMessages(null)
        if (add > 0 && !started) Torrents.drop(add)
        sheet?.drop()
    }

    /** Waits for the list of files: a magnet link gets it from people who have the torrent. */
    private fun look(first: Boolean = true) {
        val row = Torrents.opened(add) ?: return finish()
        when (row.optString("status")) {
            "failed" -> failed(row.optString("error"))
            "ready" -> choose(row.optString("name"))
            else -> {
                if (first) refill(row.optString("name"), "Looking for the file list…") { sh ->
                    sh.body.addView(ui.row().apply {
                        addView(ProgressBar(this@TorrentActivity).apply { indeterminateTintList = android.content.res.ColorStateList.valueOf(ui.pal.accent) }, LinearLayout.LayoutParams(ui.dp(26), ui.dp(26)))
                        addView(ui.text("A magnet link holds only a name. Ferrow asks people who have the torrent for its files.", 13.5f, ui.pal.dim), LinearLayout.LayoutParams(0, -2, 1f).apply { marginStart = ui.dp(14) })
                    })
                    sh.button("Cancel") { sh.dismiss() }
                }
                main.postDelayed({ look(false) }, 400)
            }
        }
    }

    /** New content for the open sheet. */
    private fun refill(title: String, sub: String, fill: (Sheet) -> Unit) {
        val sh = sheet ?: return
        sh.body.removeAllViews()
        sh.title(title, sub, R.drawable.ic_download)
        fill(sh)
    }

    private fun failed(err: String) = refill("Torrent", err) { sh -> sh.button("Close") { sh.dismiss() } }

    private fun choose(name: String) {
        val files = Torrents.parts(add)
        val on = files.filter { it.wanted }.map { it.i }.toMutableSet()
        val free = try { StatFs(Torrents.folder(this).path).availableBytes } catch (e: Exception) { Long.MAX_VALUE }
        refill(name, if (files.size == 1) "1 file" else "${files.size} files") { sh ->
            lateinit var go: TextView
            lateinit var room: TextView
            val boxes = ArrayList<Pair<Int, CheckBox>>()
            fun size() = files.filter { it.i in on }.sumOf { it.size }
            fun update() {
                val n = size()
                go.text = if (on.isEmpty()) "Choose at least one file" else "Download ${Stats.bytes(n)}"
                go.alpha = if (on.isEmpty()) .5f else 1f
                room.text = if (n > free) "Not enough space: ${Stats.bytes(free)} free" else "${Stats.bytes(free)} free"
                room.setTextColor(if (n > free) Screen.WARN else ui.pal.dim)
            }
            fun box(checked: Boolean) = CheckBox(this).apply { isChecked = checked; isClickable = false; isFocusable = false; buttonTintList = android.content.res.ColorStateList.valueOf(ui.pal.accentText) }
            fun line(label: String, sub: String, cb: CheckBox, tap: () -> Unit) = ui.row().apply {
                setPadding(ui.dp(6), ui.dp(6), ui.dp(12), ui.dp(6))
                minimumHeight = ui.dp(48)
                background = ui.ripple(ui.round(ui.pal.pill, 10), 10)
                addView(cb)
                addView(ui.text(label, 14.5f).apply { maxLines = 2; ellipsize = android.text.TextUtils.TruncateAt.MIDDLE }, LinearLayout.LayoutParams(0, -2, 1f).apply { marginStart = ui.dp(4) })
                addView(ui.text(sub, 12.5f, ui.pal.dim).apply { gravity = Gravity.END }, LinearLayout.LayoutParams(-2, -2).apply { marginStart = ui.dp(10) })
                setOnClickListener { tap() }
                layoutParams = LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = ui.dp(6) }
            }
            if (files.size > 1) {
                val all = box(on.size == files.size)
                sh.body.addView(line("All files", Stats.bytes(files.sumOf { it.size }), all) {
                    all.isChecked = !all.isChecked
                    if (all.isChecked) on.addAll(files.map { it.i }) else on.clear()
                    boxes.forEach { (i, b) -> b.isChecked = i in on }
                    update()
                })
                for (f in files.take(SHOWN)) {
                    val b = box(f.i in on)
                    boxes.add(f.i to b)
                    sh.body.addView(line(f.path, Stats.bytes(f.size), b) {
                        if (on.remove(f.i)) b.isChecked = false else { on.add(f.i); b.isChecked = true }
                        all.isChecked = on.size == files.size
                        update()
                    })
                }
                if (files.size > SHOWN) sh.note("and ${files.size - SHOWN} more files")
            } else files.firstOrNull()?.path?.takeIf { it != name }?.let { sh.body.addView(ui.text(it, 14.5f)) }
            room = sh.note("")
            sh.note(if (incognito) "The files stay inside Ferrow, with your private downloads." else "While a torrent downloads, parts of it are also sent to other people, and they can see your IP address.")
            sh.guardTouches()
            go = sh.button("Download", primary = true) { if (on.isNotEmpty()) { picked = files.map { it.i }.filter { it in on }; begin() } }
            sh.button("Cancel") { sh.dismiss() }
            update()
        }
    }

    private fun begin() {
        val want = ArrayList<String>()
        if (!Downloads.mayWrite(this) && !incognito) want.add(Manifest.permission.WRITE_EXTERNAL_STORAGE)
        if (Build.VERSION.SDK_INT >= 33 && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != android.content.pm.PackageManager.PERMISSION_GRANTED
            && !getSharedPreferences("downloads", MODE_PRIVATE).getBoolean("askedNotify", false)) {
            getSharedPreferences("downloads", MODE_PRIVATE).edit().putBoolean("askedNotify", true).apply()
            want.add(Manifest.permission.POST_NOTIFICATIONS)
        }
        if (want.isEmpty()) go() else requestPermissions(want.toTypedArray(), 1)
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) = go()

    private fun go() {
        if (started || picked.isEmpty()) return
        val err = Torrents.start(this, add, picked, incognito)
        if (err.isNotEmpty()) { failed(err); return }
        started = true
        startActivity(Intent(this, DownloadsActivity::class.java).putExtra(DownloadsActivity.EXTRA_PRIVATE, incognito).addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP))
        sheet?.dismiss() ?: finish()
    }

    private companion object { const val SHOWN = 400 }
}
