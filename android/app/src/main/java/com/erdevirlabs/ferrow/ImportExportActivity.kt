package com.erdevirlabs.ferrow

import android.app.Activity
import android.app.KeyguardManager
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.text.InputType
import android.view.Gravity
import android.view.View
import android.widget.CheckBox
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import kotlin.concurrent.thread

/**
 * Import from other browsers (files they export: password CSV, bookmarks HTML or JSON, history
 * databases, Google Takeout, a Ferrow backup) and export of Ferrow's data. Android apps cannot read
 * other browsers' data directly, so everything goes through files the user picks.
 */
class ImportExportActivity : Activity() {
    private lateinit var ui: Ui
    private lateinit var list: LinearLayout
    private lateinit var status: TextView
    private lateinit var progress: ProgressBar
    private lateinit var pick: TextView
    private var busy = false
    private var pendingAuth: (() -> Unit)? = null
    private var pendingPass: String? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        val p = Prefs(this)
        val pal = Ui.applyTheme(this, p)
        super.onCreate(savedInstanceState)
        ui = Ui(this, pal)
        list = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL; setPadding(0, 0, 0, ui.dp(28)) }
        val top = ui.row(ui.icon(R.drawable.ic_back, desc = "Back") { finish() }, ui.text("Import and export", 19f, pal.fg, bold = true)).apply {
            setBackgroundColor(pal.bar)
            setPadding(ui.dp(4), 0, 0, 0)
        }
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(pal.bg)
            addView(top, LinearLayout.LayoutParams(-1, ui.dp(56)))
            addView(ScrollView(this@ImportExportActivity).apply { addView(list) }, LinearLayout.LayoutParams(-1, 0, 1f))
        }
        setContentView(root)
        ui.systemBars(root)
        build()
    }

    private fun build() {
        val pal = ui.pal
        section("Import")
        para("Pick one or more files exported from another browser. Ferrow reads what each file holds (passwords, bookmarks or history) " +
            "and adds it to what you already have. Nothing is uploaded anywhere.")
        pick = ui.text("Choose files", 15.5f, pal.onAccent, bold = true).apply {
            gravity = Gravity.CENTER
            background = ui.ripple(ui.round(pal.accent, 10), 10)
            setOnClickListener { chooseFiles() }
        }
        list.addView(pick, LinearLayout.LayoutParams(-1, ui.dp(50)).apply { setMargins(ui.dp(20), ui.dp(10), ui.dp(20), ui.dp(4)) })
        progress = ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal).apply {
            isIndeterminate = true
            indeterminateTintList = android.content.res.ColorStateList.valueOf(pal.accent)
            visibility = View.GONE
        }
        list.addView(progress, LinearLayout.LayoutParams(-1, -2).apply { setMargins(ui.dp(20), ui.dp(8), ui.dp(20), 0) })
        status = ui.text("", 13.5f, pal.dim).apply { visibility = View.GONE; setPadding(ui.dp(20), ui.dp(4), ui.dp(20), ui.dp(4)) }
        list.addView(status)

        label("How to get the files")
        howTo("Chrome, Edge, Brave, Opera", R.drawable.ic_ie_file,
            "Passwords: Settings > Passwords (Google Password Manager) > Settings > Export passwords. You get a .csv file.\n\n" +
                "Bookmarks: on a computer open the Bookmark manager > three dots > Export bookmarks (.html). " +
                "Or copy the file named Bookmarks from the browser profile folder.\n\n" +
                "History: copy the file named History from the profile folder on a computer " +
                "(Chrome: chrome://version shows the Profile Path; close the browser first), or download " +
                "Chrome history from Google Takeout (takeout.google.com, BrowserHistory.json or History.json).")
        howTo("Firefox", R.drawable.ic_ie_file,
            "Passwords: on a computer open about:logins > three dots > Export logins (.csv).\n\n" +
                "Bookmarks: Library > Bookmarks > Import and Backup > Export Bookmarks to HTML.\n\n" +
                "Bookmarks and history together: copy places.sqlite from the profile folder (about:profiles > Open folder) " +
                "with Firefox closed.")
        howTo("Samsung Internet", R.drawable.ic_ie_file,
            "Bookmarks: Bookmarks > three dots > Export bookmarks (.html).\n\n" +
                "Passwords are kept in Samsung Pass; export them from Samsung Pass or from Google Password Manager as a .csv file.")
        howTo("Password managers", R.drawable.ic_ie_key,
            "Bitwarden, 1Password, Proton Pass, KeePass and most others export a .csv file with url, username and password columns. " +
                "Ferrow reads those columns by name.")
        howTo("Ferrow backup", R.drawable.ic_ie_file,
            "A backup made with Export > Full Ferrow backup on this or another phone. Passwords in it need the passphrase you chose.")

        section("Export")
        item(R.drawable.ic_ie_export, "Full Ferrow backup", "Bookmarks, history, settings, notes and extensions in one file; passwords only with a passphrase") { backupDialog() }
        item(R.drawable.ic_star, "Bookmarks (HTML)", "Opens in Chrome, Firefox, Edge, Safari and every other browser") {
            createDoc(REQ_BOOKMARKS, "text/html", "ferrow-bookmarks-${today()}.html")
        }
        item(R.drawable.ic_ie_key, "Passwords (CSV)", "Chrome format for other browsers and password managers. Not encrypted") { passwordsCsvDialog() }
        item(R.drawable.ic_history, "History (CSV)", "Address, title, visit count and last visit") {
            createDoc(REQ_HISTORY, "text/csv", "ferrow-history-${today()}.csv")
        }
    }

    // ------------------------------------------------------------------ layout helpers

    private fun section(title: String) {
        list.addView(ui.text(title, 13f, ui.pal.accent, bold = true).apply { setPadding(ui.dp(20), ui.dp(22), ui.dp(20), ui.dp(6)) })
    }

    private fun label(text: String) {
        list.addView(ui.text(text.uppercase(), 12f, ui.pal.dim, bold = true).apply {
            letterSpacing = 0.08f
            setPadding(ui.dp(20), ui.dp(20), ui.dp(20), ui.dp(4))
        })
    }

    private fun para(text: String) {
        list.addView(ui.text(text, 14f, ui.pal.dim).apply { setPadding(ui.dp(20), ui.dp(2), ui.dp(20), ui.dp(6)) })
    }

    private fun item(icon: Int, title: String, subtitle: String?, onClick: () -> Unit): LinearLayout {
        val texts = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(ui.text(title, 16f))
            if (!subtitle.isNullOrBlank()) addView(ui.text(subtitle, 13f, ui.pal.dim).apply { setPadding(0, ui.dp(2), 0, 0) })
        }
        return ui.row(ui.icon(icon, 40, 9, ui.pal.dim)).apply {
            setPadding(ui.dp(12), ui.dp(10), ui.dp(16), ui.dp(10))
            minimumHeight = ui.dp(56)
            background = ui.ripple(null, 0)
            addView(texts, LinearLayout.LayoutParams(0, -2, 1f).apply { marginStart = ui.dp(8) })
            setOnClickListener { if (!busy) onClick() }
            list.addView(this)
        }
    }

    /** A row that opens or closes its explanation. */
    private fun howTo(title: String, icon: Int, text: String) {
        val detail = ui.text(text, 13.5f, ui.pal.dim).apply {
            visibility = View.GONE
            setPadding(ui.dp(14), ui.dp(12), ui.dp(14), ui.dp(12))
            background = ui.round(ui.pal.card, 10)
            setTextIsSelectable(true)
        }
        val arrow = ui.icon(R.drawable.ic_down, 32, 6, ui.pal.dim)
        val row = item(icon, title, null) {
            val open = detail.visibility != View.VISIBLE
            detail.visibility = if (open) View.VISIBLE else View.GONE
            arrow.rotation = if (open) 180f else 0f
        }
        row.addView(arrow)
        list.addView(detail, LinearLayout.LayoutParams(-1, -2).apply { setMargins(ui.dp(20), 0, ui.dp(20), ui.dp(8)) })
    }

    private fun setBusy(on: Boolean, text: String = "") {
        busy = on
        pick.alpha = if (on) 0.5f else 1f
        pick.isEnabled = !on
        progress.visibility = if (on) View.VISIBLE else View.GONE
        status.text = text
        status.visibility = if (text.isEmpty()) View.GONE else View.VISIBLE
    }

    private fun say(text: String) = runOnUiThread { status.text = text; status.visibility = View.VISIBLE }

    private fun today() = SimpleDateFormat("yyyy-MM-dd", Locale.US).format(Date())

    // ------------------------------------------------------------------ import

    private fun chooseFiles() {
        if (busy) return
        val i = Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*")
            .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
        try { @Suppress("DEPRECATION") startActivityForResult(i, REQ_PICK) } catch (e: Exception) { toast("No file picker on this phone") }
    }

    private fun importUris(uris: List<Uri>) {
        setBusy(true, "Reading ${uris.size} file${if (uris.size == 1) "" else "s"}…")
        thread(name = "import", isDaemon = true) {
            val found = uris.mapIndexed { i, u ->
                say("Checking file ${i + 1} of ${uris.size}…")
                try { Backup.detect(this, u, i) } catch (e: Exception) { Backup.Detected(u, Backup.displayName(this, u), Backup.Kind.UNKNOWN, false, null) }
            }
            runOnUiThread {
                if (found.any { it.hasPasswords }) askPassphrase { pass -> runImport(found, pass) } else runImport(found, null)
            }
        }
    }

    private fun runImport(found: List<Backup.Detected>, pass: String?) {
        setBusy(true, "Importing…")
        Store.io.execute {
            val results = found.mapIndexed { i, d ->
                say("Importing ${d.name} (${d.kind.label}), ${i + 1} of ${found.size}…")
                Backup.import(this, d, pass)
            }
            runOnUiThread {
                if (isFinishing || isDestroyed) return@runOnUiThread
                setBusy(false)
                summary(results)
            }
        }
    }

    private fun askPassphrase(then: (String?) -> Unit) {
        val input = passField("Passphrase")
        val box = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(ui.dp(20), ui.dp(8), ui.dp(20), 0)
            addView(ui.text("This Ferrow backup holds encrypted passwords. Enter the passphrase chosen when it was made, or skip the passwords.", 14f, ui.pal.dim))
            addView(input, LinearLayout.LayoutParams(-1, -2).apply { topMargin = ui.dp(10) })
        }
        ui.dialog().setTitle("Backup passphrase").setView(box).setCancelable(false)
            .setPositiveButton("Import") { _, _ -> then(input.text.toString().ifEmpty { null }) }
            .setNegativeButton("Skip passwords") { _, _ -> then(null) }
            .show()
    }

    private fun summary(results: List<Backup.Result>) {
        val sh = Sheet(ui)
        val total = results.sumOf { it.bookmarks + it.history + it.passwords + it.notes + it.extensions }
        sh.title(if (total > 0 || results.any { it.settings }) "Import finished" else "Nothing imported",
            "${results.size} file${if (results.size == 1) "" else "s"}", R.drawable.ic_ie_import)
        results.forEach { r ->
            val icon = when (r.kind) {
                Backup.Kind.PASSWORDS_CSV -> R.drawable.ic_ie_key
                Backup.Kind.BOOKMARKS_HTML, Backup.Kind.CHROME_BOOKMARKS -> R.drawable.ic_star
                Backup.Kind.HISTORY_CSV, Backup.Kind.TAKEOUT_HISTORY, Backup.Kind.CHROME_HISTORY, Backup.Kind.FIREFOX_PLACES -> R.drawable.ic_history
                Backup.Kind.FERROW -> R.drawable.ic_ie_file
                Backup.Kind.UNKNOWN -> R.drawable.ic_warning
            }
            val texts = LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                addView(ui.text(r.name, 15f).apply { setSingleLine(); ellipsize = android.text.TextUtils.TruncateAt.MIDDLE })
                addView(ui.text(r.kind.label, 12.5f, ui.pal.dim))
                addView(ui.text(r.summary(), 13.5f, if (r.error != null) 0xFFFF6B6B.toInt() else ui.pal.fg).apply { setPadding(0, ui.dp(2), 0, 0) })
            }
            sh.body.addView(ui.row(ui.icon(icon, 40, 9, if (r.error != null) ui.pal.dim else ui.pal.accent)).apply {
                gravity = Gravity.TOP
                setPadding(0, ui.dp(6), 0, ui.dp(6))
                addView(texts, LinearLayout.LayoutParams(0, -2, 1f).apply { marginStart = ui.dp(12) })
            })
        }
        if (results.any { it.settings }) {
            sh.note("Settings were restored. Restart Ferrow to use them.")
            sh.button("Restart Ferrow", primary = true) { restart() }
            sh.button("Later") { sh.dismiss() }
        } else sh.button("Done", primary = true) { sh.dismiss() }
        sh.show()
    }

    private fun restart() {
        val launch = packageManager.getLaunchIntentForPackage(packageName) ?: return
        startActivity(Intent.makeRestartActivityTask(launch.component))
        Runtime.getRuntime().exit(0)
    }

    // ------------------------------------------------------------------ export

    private fun passField(hint: String) = EditText(this).apply {
        this.hint = hint
        setSingleLine()
        inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
        setTextColor(ui.pal.fg)
        setHintTextColor(ui.pal.dim)
    }

    private fun backupDialog() {
        val include = CheckBox(this).apply {
            text = "Include passwords"
            setTextColor(ui.pal.fg)
            buttonTintList = android.content.res.ColorStateList.valueOf(ui.pal.accent)
        }
        val pass1 = passField("Passphrase (at least 8 characters)")
        val pass2 = passField("Repeat passphrase")
        val passBox = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            visibility = View.GONE
            addView(ui.text("Passwords are encrypted with this passphrase (AES-256). Ferrow cannot recover it; without it the passwords in the backup are lost.", 13f, ui.pal.dim))
            addView(pass1); addView(pass2)
        }
        include.setOnCheckedChangeListener { _, on -> passBox.visibility = if (on) View.VISIBLE else View.GONE }
        val box = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(ui.dp(20), ui.dp(8), ui.dp(20), 0)
            addView(ui.text("Bookmarks, history, settings, notes and extensions go into one .json file. Keep it somewhere safe: it shows what you visited.", 14f, ui.pal.dim))
            addView(include, LinearLayout.LayoutParams(-1, -2).apply { topMargin = ui.dp(8) })
            addView(passBox)
        }
        val d = ui.dialog().setTitle("Full Ferrow backup").setView(ScrollView(this).apply { addView(box) })
            .setPositiveButton("Export", null).setNegativeButton("Cancel", null).create()
        d.setOnShowListener {
            d.getButton(android.app.AlertDialog.BUTTON_POSITIVE).setOnClickListener {
                val name = "ferrow-backup-${today()}.json"
                if (!include.isChecked) {
                    pendingPass = null
                    d.dismiss()
                    createDoc(REQ_BACKUP, "application/json", name)
                    return@setOnClickListener
                }
                val a = pass1.text.toString()
                when {
                    a.length < 8 -> pass1.error = "At least 8 characters"
                    a != pass2.text.toString() -> pass2.error = "Passphrases do not match"
                    else -> {
                        d.dismiss()
                        requireAuth { pendingPass = a; createDoc(REQ_BACKUP, "application/json", name) }
                    }
                }
            }
        }
        d.show()
    }

    private fun passwordsCsvDialog() {
        ui.dialog().setTitle("Export passwords?")
            .setMessage("The CSV file is NOT encrypted: anyone who opens it can read all your passwords. " +
                "Import it into the other browser or password manager, then delete the file.")
            .setPositiveButton("Export") { _, _ -> requireAuth { createDoc(REQ_PASSWORDS, "text/csv", "ferrow-passwords-${today()}.csv") } }
            .setNegativeButton("Cancel", null)
            .show()
    }

    /** Device lock (PIN, pattern, password or biometrics) before passwords leave Ferrow. */
    private fun requireAuth(then: () -> Unit) {
        val km = getSystemService(KEYGUARD_SERVICE) as KeyguardManager
        if (!km.isDeviceSecure) {
            ui.dialog().setTitle("No screen lock")
                .setMessage("This phone has no screen lock, so Ferrow cannot check that it is you. Anyone holding the phone could export your passwords. Set a screen lock in the system settings to protect them.")
                .setPositiveButton("Continue") { _, _ -> then() }
                .setNegativeButton("Cancel", null)
                .show()
            return
        }
        @Suppress("DEPRECATION")
        val i = km.createConfirmDeviceCredentialIntent("Confirm it's you", "Needed to export your passwords")
        if (i == null) { then(); return }
        pendingAuth = then
        @Suppress("DEPRECATION") startActivityForResult(i, REQ_AUTH)
    }

    private fun createDoc(req: Int, mime: String, name: String) {
        val i = Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType(mime).putExtra(Intent.EXTRA_TITLE, name)
        try { @Suppress("DEPRECATION") startActivityForResult(i, req) } catch (e: Exception) { toast("No file picker on this phone") }
    }

    private fun export(req: Int, uri: Uri) {
        val pass = pendingPass
        pendingPass = null
        setBusy(true, "Exporting…")
        Store.io.execute {
            val msg = try {
                when (req) {
                    REQ_BACKUP -> {
                        if (pass != null) say("Encrypting passwords…")
                        val c = Backup.exportFerrow(this, uri, pass)
                        "Backup saved: ${c.bookmarks} bookmarks, ${Sheet.fmt(c.history.toLong())} history entries, ${c.notes} notes, ${c.extensions} extensions" +
                            if (pass != null) ", ${c.passwords} passwords (encrypted)" else ""
                    }
                    REQ_BOOKMARKS -> "${Backup.exportBookmarksHtml(this, uri)} bookmarks exported"
                    REQ_PASSWORDS -> "${Backup.exportPasswordsCsv(this, uri)} passwords exported. Delete the file after you import it."
                    REQ_HISTORY -> "${Sheet.fmt(Backup.exportHistoryCsv(this, uri).toLong())} history entries exported"
                    else -> ""
                }
            } catch (e: Exception) {
                "Export failed: ${e.message ?: e.javaClass.simpleName}"
            }
            runOnUiThread {
                if (isFinishing || isDestroyed) return@runOnUiThread
                setBusy(false)
                val sh = Sheet(ui)
                val failed = msg.startsWith("Export failed")
                sh.title(if (failed) "Export failed" else "Export finished", null, if (failed) R.drawable.ic_warning else R.drawable.ic_ie_export)
                sh.note(msg, ui.pal.fg)
                sh.button("Done", primary = true) { sh.dismiss() }
                sh.show()
            }
        }
    }

    @Deprecated("Activity result API")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        @Suppress("DEPRECATION") super.onActivityResult(requestCode, resultCode, data)
        when (requestCode) {
            REQ_AUTH -> {
                val then = pendingAuth
                pendingAuth = null
                if (resultCode == RESULT_OK) then?.invoke() else toast("Not confirmed")
            }
            REQ_PICK -> {
                if (resultCode != RESULT_OK || data == null) return
                val uris = ArrayList<Uri>()
                data.clipData?.let { c -> for (i in 0 until c.itemCount) uris.add(c.getItemAt(i).uri) }
                if (uris.isEmpty()) data.data?.let { uris.add(it) }
                if (uris.isNotEmpty()) importUris(uris.distinct())
            }
            REQ_BACKUP, REQ_BOOKMARKS, REQ_PASSWORDS, REQ_HISTORY -> {
                val uri = data?.data
                if (resultCode != RESULT_OK || uri == null) { pendingPass = null; return }
                export(requestCode, uri)
            }
        }
    }

    private fun toast(s: String) = Toast.makeText(this, s, Toast.LENGTH_SHORT).show()

    companion object {
        private const val REQ_PICK = 1
        private const val REQ_BACKUP = 2
        private const val REQ_BOOKMARKS = 3
        private const val REQ_PASSWORDS = 4
        private const val REQ_HISTORY = 5
        private const val REQ_AUTH = 6
    }
}
