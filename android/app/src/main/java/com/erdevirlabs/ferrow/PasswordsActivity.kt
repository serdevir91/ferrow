package com.erdevirlabs.ferrow

import android.app.Activity
import android.app.KeyguardManager
import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Intent
import android.hardware.biometrics.BiometricManager
import android.hardware.biometrics.BiometricPrompt
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.CancellationSignal
import android.os.PersistableBundle
import android.os.SystemClock
import android.text.Editable
import android.text.InputType
import android.text.TextUtils
import android.text.TextWatcher
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.BaseAdapter
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ListView
import android.widget.Switch
import android.widget.TextView
import android.widget.Toast

/**
 * Saved passwords: unlocked with the screen lock (fingerprint, face, PIN, pattern), FLAG_SECURE so
 * the list never shows in screenshots or the recents preview. Search, view, copy, edit, delete,
 * add by hand, and the list of sites where Ferrow never offers to save.
 */
class PasswordsActivity : Activity() {
    private lateinit var ui: Ui
    private lateinit var p: Prefs
    private lateinit var store: Passwords
    private var all: List<Passwords.Login> = emptyList()
    private var items: List<Passwords.Login> = emptyList()
    private lateinit var search: EditText
    private lateinit var empty: TextView
    private lateinit var neverRow: View
    private lateinit var neverSub: TextView
    private lateinit var saveSwitch: Switch
    private lateinit var content: View
    private var unlocked = false
    private var stoppedAt = 0L
    private var authOpen = false

    private val adapter = object : BaseAdapter() {
        override fun getCount() = items.size
        override fun getItem(i: Int) = items[i]
        override fun getItemId(i: Int) = items[i].id
        override fun getView(i: Int, convert: View?, parent: ViewGroup?): View = row(items[i], i)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        p = Prefs(this)
        val pal = Ui.applyTheme(this, p)
        super.onCreate(savedInstanceState)
        window.setFlags(WindowManager.LayoutParams.FLAG_SECURE, WindowManager.LayoutParams.FLAG_SECURE)
        ui = Ui(this, pal)
        store = Passwords.get(this)

        val top = ui.row(ui.icon(R.drawable.ic_back, desc = "Back") { finish() }, ui.text("Passwords", 19f, pal.fg, bold = true)).apply {
            setBackgroundColor(pal.bar)
            addView(View(this@PasswordsActivity), LinearLayout.LayoutParams(0, 1, 1f))
            addView(ui.icon(R.drawable.ic_add, 46, 11, pal.fg, "Add password") { edit(null) })
        }
        saveSwitch = ui.switch(p.savePasswords)
        val saveRow = item(R.drawable.ic_pw_key, "Offer to save passwords", "Ask after you sign in, fill on login fields", saveSwitch) {
            saveSwitch.isChecked = !saveSwitch.isChecked
            p.savePasswords = saveSwitch.isChecked
        }
        neverSub = ui.text("", 12.5f, pal.dim)
        neverRow = item(R.drawable.ic_close, "Never saved", null, null, neverSub) { neverSheet() }
        search = EditText(this).apply {
            hint = "Search passwords"
            setSingleLine()
            setTextColor(pal.fg)
            setHintTextColor(pal.dim)
            background = ui.round(pal.pill, 10)
            setPadding(ui.dp(16), 0, ui.dp(16), 0)
            addTextChangedListener(object : TextWatcher {
                override fun beforeTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
                override fun onTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
                override fun afterTextChanged(s: Editable?) = filter()
            })
        }
        val lv = ListView(this).apply {
            adapter = this@PasswordsActivity.adapter
            divider = null
            setOnItemClickListener { _, _, i, _ -> details(items[i]) }
        }
        empty = ui.text("", 15f, pal.dim).apply { gravity = Gravity.CENTER; setPadding(ui.dp(24), ui.dp(40), ui.dp(24), 0) }
        val body = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(saveRow, LinearLayout.LayoutParams(-1, -2).apply { setMargins(ui.dp(8), ui.dp(6), ui.dp(8), 0) })
            addView(neverRow, LinearLayout.LayoutParams(-1, -2).apply { setMargins(ui.dp(8), 0, ui.dp(8), 0) })
            addView(search, LinearLayout.LayoutParams(-1, ui.dp(44)).apply { setMargins(ui.dp(12), ui.dp(8), ui.dp(12), ui.dp(6)) })
            addView(empty, LinearLayout.LayoutParams(-1, -2))
            addView(lv, LinearLayout.LayoutParams(-1, 0, 1f))
            visibility = View.INVISIBLE
        }
        content = body
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(pal.bg)
            addView(top, LinearLayout.LayoutParams(-1, ui.dp(56)))
            addView(body, LinearLayout.LayoutParams(-1, 0, 1f))
        }
        setContentView(root)
        ui.systemBars(root)
        unlock()
    }

    override fun onStop() {
        super.onStop()
        if (!authOpen) stoppedAt = SystemClock.elapsedRealtime()
    }

    override fun onRestart() {
        super.onRestart()
        // Back after more than a minute away: lock again.
        if (unlocked && !authOpen && stoppedAt > 0 && SystemClock.elapsedRealtime() - stoppedAt > 60_000) {
            unlocked = false
            content.visibility = View.INVISIBLE
            unlock()
        }
    }

    // ------------------------------------------------------------------ lock

    private fun unlock() {
        val km = getSystemService(KEYGUARD_SERVICE) as KeyguardManager
        if (!km.isDeviceSecure) {
            ui.dialog().setTitle("No screen lock")
                .setMessage("Your passwords are encrypted, but anyone who holds this phone can open them. Set a screen lock (PIN, pattern or fingerprint) in Android settings to protect them.")
                .setPositiveButton("Continue") { _, _ -> opened() }
                .setNegativeButton("Cancel") { _, _ -> finish() }
                .setOnCancelListener { finish() }
                .show()
            return
        }
        authOpen = true
        if (Build.VERSION.SDK_INT >= 30) {
            val prompt = BiometricPrompt.Builder(this)
                .setTitle("Unlock passwords")
                .setSubtitle("Use your screen lock")
                .setAllowedAuthenticators(BiometricManager.Authenticators.BIOMETRIC_WEAK or BiometricManager.Authenticators.DEVICE_CREDENTIAL)
                .build()
            prompt.authenticate(CancellationSignal(), mainExecutor, object : BiometricPrompt.AuthenticationCallback() {
                override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult?) { authOpen = false; opened() }
                override fun onAuthenticationError(code: Int, msg: CharSequence?) { authOpen = false; finish() }
            })
        } else {
            @Suppress("DEPRECATION")
            val i = km.createConfirmDeviceCredentialIntent("Unlock passwords", "Use your screen lock")
            if (i == null) { authOpen = false; opened(); return }
            @Suppress("DEPRECATION") startActivityForResult(i, REQ_UNLOCK)
        }
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        @Suppress("DEPRECATION") super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != REQ_UNLOCK) return
        authOpen = false
        if (resultCode == RESULT_OK) opened() else finish()
    }

    private fun opened() {
        unlocked = true
        content.visibility = View.VISIBLE
        load()
    }

    // ------------------------------------------------------------------ list

    private fun load() {
        Passwords.io.execute {
            val r = try { store.all() } catch (e: Exception) { emptyList() }
            runOnUiThread {
                all = r.sortedWith(compareBy({ Prefs.host(it.origin) }, { it.username.lowercase() }))
                filter()
            }
        }
        val never = p.neverSaveSites
        neverRow.visibility = if (never.isEmpty()) View.GONE else View.VISIBLE
        neverSub.text = if (never.size == 1) "1 site" else "${never.size} sites"
    }

    private fun filter() {
        if (!unlocked) return
        val q = search.text.toString().trim().lowercase()
        items = if (q.isEmpty()) all else all.filter { q in it.origin.lowercase() || q in it.username.lowercase() }
        empty.text = when {
            all.isEmpty() -> "No saved passwords.\nFerrow offers to save one when you sign in to a site. Tap + to add one, or import a CSV in Settings."
            items.isEmpty() -> "Nothing matches"
            else -> ""
        }
        empty.visibility = if (items.isEmpty()) View.VISIBLE else View.GONE
        adapter.notifyDataSetChanged()
    }

    private fun row(l: Passwords.Login, i: Int): View {
        val host = Prefs.host(l.origin)
        val firstOfSite = i == 0 || Prefs.host(items[i - 1].origin) != host
        val letter = ui.text(host.take(1).uppercase().ifEmpty { "?" }, 16f, if (firstOfSite) ui.pal.accent else 0, bold = true).apply {
            gravity = Gravity.CENTER
            background = if (firstOfSite) ui.round(ui.tint(ui.pal.accent, 0x26), 10) else null
        }
        val texts = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(ui.text(if (firstOfSite) host else "", 15f, ui.pal.fg, bold = true).apply {
                setSingleLine(); ellipsize = TextUtils.TruncateAt.MIDDLE
                visibility = if (firstOfSite) View.VISIBLE else View.GONE
            })
            addView(ui.text(l.username.ifEmpty { "(no username)" }, 14f, if (firstOfSite) ui.pal.dim else ui.pal.fg).apply {
                setSingleLine(); ellipsize = TextUtils.TruncateAt.END
            })
        }
        return ui.row().apply {
            setPadding(ui.dp(14), ui.dp(if (firstOfSite) 10 else 4), ui.dp(16), ui.dp(if (firstOfSite) 4 else 8))
            addView(letter, LinearLayout.LayoutParams(ui.dp(38), ui.dp(38)).apply { marginEnd = ui.dp(14) })
            addView(texts, LinearLayout.LayoutParams(0, -2, 1f))
        }
    }

    /** Tappable settings row like the Sheet item, standalone. */
    private fun item(icon: Int, title: String, subtitle: String?, end: View?, sub: TextView? = null, onClick: () -> Unit): LinearLayout {
        val texts = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(ui.text(title, 15.5f).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
            val s = sub ?: subtitle?.let { ui.text(it, 12.5f, ui.pal.dim) }
            if (s != null) addView(s.apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
        }
        return ui.row().apply {
            minimumHeight = ui.dp(56)
            setPadding(ui.dp(6), ui.dp(4), ui.dp(8), ui.dp(4))
            addView(ui.icon(icon, 40, 9, ui.pal.dim), LinearLayout.LayoutParams(ui.dp(40), ui.dp(40)).apply { marginEnd = ui.dp(12) })
            addView(texts, LinearLayout.LayoutParams(0, -2, 1f))
            if (end != null) addView(end)
            background = ui.ripple(null, 10)
            setOnClickListener { onClick() }
        }
    }

    // ------------------------------------------------------------------ details

    private fun details(l: Passwords.Login) {
        val sh = Sheet(ui)
        val host = Uri.parse(l.origin).host ?: l.origin
        sh.title(host, l.origin, R.drawable.ic_pw_key)
        sh.label("Username", 0)
        sh.body.addView(valueRow(l.username.ifEmpty { "(no username)" }, null) { copy("Username", l.username, false) })
        sh.label("Password", 12)
        sh.body.addView(valueRow(DOTS, l.password) { copy("Password", l.password, true) })
        sh.note("Last used " + android.text.format.DateUtils.getRelativeTimeSpanString(l.used))
        sh.button("Edit") { sh.dismiss(); edit(l) }
        sh.button("Delete") {
            ui.dialog().setTitle("Delete this password?").setMessage("$host · ${l.username}")
                .setPositiveButton("Delete") { _, _ ->
                    sh.dismiss()
                    Passwords.io.execute { store.delete(l.id); runOnUiThread { load() } }
                }.setNegativeButton("Cancel", null).show()
        }
        sh.show()
    }

    /** Value box with a copy button; with [secret] also a show/hide eye. */
    private fun valueRow(shown: String, secret: String?, onCopy: () -> Unit): View {
        val t = ui.text(shown, 15f).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END; setTextIsSelectable(false) }
        return ui.row().apply {
            background = ui.round(ui.pal.pill, 10)
            setPadding(ui.dp(14), 0, ui.dp(4), 0)
            minimumHeight = ui.dp(46)
            addView(t, LinearLayout.LayoutParams(0, -2, 1f))
            if (secret != null) {
                var on = false
                val eye = ui.icon(R.drawable.ic_pw_show, 40, 9, ui.pal.dim, "Show password") {}
                eye.setOnClickListener {
                    on = !on
                    t.text = if (on) secret else DOTS
                    eye.setImageResource(if (on) R.drawable.ic_pw_hide else R.drawable.ic_pw_show)
                }
                addView(eye)
            }
            addView(ui.icon(R.drawable.ic_copy, 40, 10, ui.pal.dim, "Copy") { onCopy() })
        }
    }

    private fun copy(label: String, value: String, sensitive: Boolean) {
        val clip = ClipData.newPlainText(label, value)
        if (sensitive) clip.description.extras = PersistableBundle().apply {
            // Keeps the value out of the clipboard preview on Android 13+.
            if (Build.VERSION.SDK_INT >= 33) putBoolean(ClipDescription.EXTRA_IS_SENSITIVE, true)
            else putBoolean("android.content.extra.IS_SENSITIVE", true)
        }
        (getSystemService(CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(clip)
        if (Build.VERSION.SDK_INT < 33) Toast.makeText(this, "$label copied", Toast.LENGTH_SHORT).show()
    }

    // ------------------------------------------------------------------ add / edit

    private fun edit(l: Passwords.Login?) {
        val sh = Sheet(ui)
        sh.title(if (l == null) "Add password" else "Edit password", l?.let { Uri.parse(it.origin).host }, R.drawable.ic_pw_key)
        val site = field(l?.origin ?: "", "Site (example.com)", InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI)
        val user = field(l?.username ?: "", "Username", InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS)
        val pass = field(l?.password ?: "", "Password", InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD)
        if (l == null) { sh.label("Site", 0); sh.body.addView(site, LinearLayout.LayoutParams(-1, ui.dp(46))) }
        sh.label("Username", if (l == null) 12 else 0); sh.body.addView(user, LinearLayout.LayoutParams(-1, ui.dp(46)))
        sh.label("Password", 12)
        sh.body.addView(ui.row().apply {
            addView(pass, LinearLayout.LayoutParams(0, ui.dp(46), 1f))
            addView(ui.text("Generate", 14f, ui.pal.accent, bold = true).apply {
                gravity = Gravity.CENTER
                setPadding(ui.dp(14), 0, ui.dp(10), 0)
                background = ui.ripple(null, 10)
                setOnClickListener { pass.setText(Passwords.generate()) }
            }, LinearLayout.LayoutParams(-2, ui.dp(46)))
        })
        sh.button("Save", primary = true) {
            val pw = pass.text.toString()
            val u = user.text.toString().trim()
            if (pw.isEmpty()) { Toast.makeText(this, "Enter a password", Toast.LENGTH_SHORT).show(); return@button }
            if (l == null) {
                val o = Passwords.origin(site.text.toString())
                if (o == null) { Toast.makeText(this, "Enter a web address like example.com", Toast.LENGTH_SHORT).show(); return@button }
                Passwords.io.execute { store.save(o, u, pw); runOnUiThread { load() } }
                sh.dismiss()
            } else {
                Passwords.io.execute {
                    val ok = store.update(l.id, u, pw)
                    runOnUiThread {
                        if (!ok) Toast.makeText(this, "A password for this username is already saved", Toast.LENGTH_LONG).show()
                        load()
                    }
                }
                sh.dismiss()
            }
        }
        sh.button("Cancel") { sh.dismiss() }
        sh.show()
    }

    private fun field(value: String, hint: String, type: Int) = EditText(this).apply {
        setText(value)
        this.hint = hint
        setSingleLine()
        inputType = type
        textSize = 15f
        setTextColor(ui.pal.fg)
        setHintTextColor(ui.pal.dim)
        background = ui.round(ui.pal.pill, 10)
        setPadding(ui.dp(14), 0, ui.dp(14), 0)
    }

    // ------------------------------------------------------------------ never saved

    private fun neverSheet() {
        val sh = Sheet(ui)
        sh.title("Never saved", "Ferrow does not offer to save passwords here", R.drawable.ic_close)
        val list = p.neverSaveSites.sorted()
        if (list.isEmpty()) sh.note("No sites")
        list.forEach { h ->
            lateinit var row: LinearLayout
            row = sh.item(R.drawable.ic_globe, h, null, ui.icon(R.drawable.ic_close, 40, 11, ui.pal.dim, "Remove") {
                p.neverSaveSites = p.neverSaveSites - h
                row.visibility = View.GONE
                load()
            }, onClick = null)
        }
        sh.show()
    }

    companion object {
        private const val REQ_UNLOCK = 41
        private const val DOTS = "••••••••••"
    }
}
