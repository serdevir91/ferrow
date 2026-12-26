package com.erdevirlabs.ferrow

import android.app.Activity
import android.app.KeyguardManager
import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.PersistableBundle
import android.os.SystemClock
import android.text.InputType
import android.text.TextUtils
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.BaseAdapter
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ListView

/**
 * Saved passwords: unlocked with the screen lock (fingerprint, face, PIN, pattern), FLAG_SECURE so
 * the list never shows in screenshots or the recents preview. Search, view, copy, edit, delete,
 * add by hand, and the list of sites where Ferrow never offers to save. Payment cards and addresses ([Forms]) are listed above them.
 */
open class PasswordsActivity : Activity() {
    private lateinit var ui: Ui
    private lateinit var p: Prefs
    private lateinit var store: Passwords
    private var all: List<Passwords.Login> = emptyList()
    private var cards: List<Forms.Shown> = emptyList()
    private var addresses: List<Forms.Shown> = emptyList()
    private lateinit var forms: LinearLayout
    private var items: List<Passwords.Login> = emptyList()
    private lateinit var search: EditText
    private lateinit var screen: Screen
    private lateinit var head: LinearLayout
    /** Card above the search field: the save switch and the "never saved" list. */
    private lateinit var settings: LinearLayout
    private lateinit var empty: FrameLayout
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

        screen = Screen(this, ui, "Passwords and cards")
        screen.action(R.drawable.ic_add, "Add") { if (unlocked) add() }
        head = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        settings = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        search = ui.searchField("Search passwords") { filter() }
        empty = FrameLayout(this)
        forms = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        head.addView(settings)
        head.addView(forms)
        head.addView(search, LinearLayout.LayoutParams(-1, ui.dp(48)).apply { setMargins(ui.dp(16), ui.dp(12), ui.dp(16), ui.dp(12)) })
        head.addView(empty)
        val lv = screen.useList(ListView(this)).apply {
            addHeaderView(head, null, false)
            adapter = this@PasswordsActivity.adapter
            descendantFocusability = ViewGroup.FOCUS_AFTER_DESCENDANTS
            visibility = View.INVISIBLE
        }
        content = lv
        screen.show()
        lv.requestFocus()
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
        ScreenLock.ask(this, "Unlock passwords and cards") { ok -> authOpen = false; if (ok) opened() else finish() }
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        @Suppress("DEPRECATION") super.onActivityResult(requestCode, resultCode, data)
        ScreenLock.result(requestCode, resultCode)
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
            val fs = Forms.get(this)
            val c = try { fs.list(Forms.CARD) } catch (e: Exception) { emptyList() }
            val a = try { fs.list(Forms.ADDRESS) } catch (e: Exception) { emptyList() }
            runOnUiThread {
                cards = c; addresses = a
                showForms()
                all = r.sortedWith(compareBy({ Prefs.host(it.origin) }, { it.username.lowercase() }))
                filter()
            }
        }
        settings.removeAllViews()
        val rows = Rows(ui, settings)
        rows.section(null)
        rows.toggle("Offer to save passwords", "Ask after you sign in, fill on login fields", p.savePasswords, ui.tile(R.drawable.ic_pw_key, Screen.AMBER)) { p.savePasswords = it }
        rows.toggle("Save and fill payment cards", "Filling asks for your screen lock", p.saveCards, ui.tile(R.drawable.ic_card, Screen.BLUE)) { p.saveCards = it }
        rows.toggle("Save and fill addresses", null, p.saveAddresses, ui.tile(R.drawable.ic_perm_location, Screen.GREEN)) { p.saveAddresses = it }
        val never = p.neverSaveSites.size
        if (never > 0) rows.link("Never saved", if (never == 1) "1 site" else "$never sites", ui.tile(R.drawable.ic_close, Screen.SLATE)) { neverSheet() }
    }

    private fun showForms() {
        forms.removeAllViews()
        val rows = Rows(ui, forms)
        fun list(title: String, l: List<Forms.Shown>, icon: Int, tint: Int) {
            if (l.isEmpty()) return
            rows.section(title)
            l.forEach { f -> rows.link(f.title, f.detail, ui.tile(icon, tint)) { formDetails(f) } }
        }
        list("Payment cards", cards, R.drawable.ic_card, Screen.BLUE)
        list("Addresses", addresses, R.drawable.ic_perm_location, Screen.GREEN)
        if (rows.count > 0 && all.isNotEmpty()) forms.addView(ui.text("Passwords", 13.5f, ui.pal.dim, bold = true).apply { setPadding(ui.dp(20), ui.dp(20), ui.dp(20), 0) })
    }

    private fun add() {
        val sh = Sheet(ui)
        sh.title("Add", null, R.drawable.ic_add)
        sh.item(R.drawable.ic_pw_key, "Password") { sh.dismiss(); edit(null) }
        sh.item(R.drawable.ic_card, "Payment card") { sh.dismiss(); editForm(Forms.CARD, null) }
        sh.item(R.drawable.ic_perm_location, "Address") { sh.dismiss(); editForm(Forms.ADDRESS, null) }
        sh.show()
    }

    private fun formDetails(s: Forms.Shown) {
        val card = s.form.kind == Forms.CARD
        val sh = Sheet(ui)
        sh.title(s.title, if (card) s.detail else null, if (card) R.drawable.ic_card else R.drawable.ic_perm_location)
        var top = 0
        for ((k, label) in if (card) CARD_FIELDS else ADDRESS_FIELDS) {
            if (card && (k == "month" || k == "year")) continue
            val v = s.form.fields[k].orEmpty().ifEmpty { continue }
            sh.label(label, top); top = 12
            if (card && k == "number") sh.body.addView(valueRow("•••• " + v.takeLast(4), v.chunked(4).joinToString(" ")) { copy(label, v, true) })
            else sh.body.addView(valueRow(v.replace("\n", ", "), null) { copy(label, v, false) })
        }
        if (card) sh.note("The security code (CVC) is never saved.")
        sh.button("Edit") { sh.dismiss(); editForm(s.form.kind, s.form) }
        sh.button("Delete") {
            ui.dialog().setTitle(if (card) "Delete this card?" else "Delete this address?").setMessage(s.title)
                .setPositiveButton("Delete") { _, _ ->
                    sh.dismiss()
                    Passwords.io.execute { Forms.get(this).delete(s.form.kind, s.form.id); runOnUiThread { load() } }
                }.setNegativeButton("Cancel", null).show()
        }
        sh.show()
    }

    private fun editForm(kind: String, f: Forms.Form?) {
        val card = kind == Forms.CARD
        val sh = Sheet(ui)
        sh.title((if (f == null) "Add " else "Edit ") + if (card) "card" else "address", null, if (card) R.drawable.ic_card else R.drawable.ic_perm_location)
        val boxes = LinkedHashMap<String, EditText>()
        val text = InputType.TYPE_CLASS_TEXT
        var top = 0
        for ((k, label) in if (card) CARD_FIELDS else ADDRESS_FIELDS) {
            if (k == "year") continue // next to the month
            val type = when (k) {
                "number", "month" -> InputType.TYPE_CLASS_NUMBER
                "phone" -> InputType.TYPE_CLASS_PHONE
                "email" -> text or InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS
                "country" -> text or InputType.TYPE_TEXT_FLAG_CAP_CHARACTERS
                "street" -> text or InputType.TYPE_TEXT_FLAG_MULTI_LINE or InputType.TYPE_TEXT_FLAG_CAP_WORDS
                else -> text or InputType.TYPE_TEXT_FLAG_CAP_WORDS
            }
            val hint = when (k) { "month" -> "MM"; "country" -> "TR"; "label" -> "Optional"; else -> "" }
            val box = field(f?.fields?.get(k).orEmpty(), hint, type)
            if (k == "street") { box.isSingleLine = false; box.maxLines = 3; box.setPadding(ui.dp(14), ui.dp(12), ui.dp(14), ui.dp(12)) }
            if (k == "number") box.filters = arrayOf(android.text.InputFilter.LengthFilter(19))
            boxes[k] = box
            sh.label(label, top); top = 12
            if (k == "month") {
                val year = field(f?.fields?.get("year").orEmpty(), "YYYY", InputType.TYPE_CLASS_NUMBER)
                boxes["year"] = year
                sh.body.addView(ui.row().apply {
                    addView(box, LinearLayout.LayoutParams(0, ui.dp(46), 1f))
                    addView(year, LinearLayout.LayoutParams(0, ui.dp(46), 1f).apply { marginStart = ui.dp(10) })
                })
            } else sh.body.addView(box, LinearLayout.LayoutParams(-1, if (k == "street") -2 else ui.dp(46)))
        }
        if (card) sh.note("The security code (CVC) is never saved.")
        val problem = problem(sh)
        sh.button("Save", primary = true) {
            val values = boxes.mapValues { it.value.text.toString() }
            Passwords.io.execute {
                val err = try { Forms.get(this).save(kind, f?.id, values) } catch (e: Exception) { "Not saved" }
                runOnUiThread { if (err != null) problem(err) else { sh.dismiss(); load() } }
            }
        }
        sh.button("Cancel") { sh.dismiss() }
        sh.show()
    }

    /** A line above the buttons that says what is wrong; a notice would lie behind the sheet. */
    private fun problem(sh: Sheet): (String) -> Unit {
        val line = sh.note("", Screen.WARN).apply { visibility = View.GONE }
        return { line.text = it; line.visibility = View.VISIBLE; line.announceForAccessibility(it) }
    }

    private fun filter() {
        if (!unlocked) return
        val q = search.text.toString().trim().lowercase()
        items = if (q.isEmpty()) all else all.filter { q in it.origin.lowercase() || q in it.username.lowercase() }
        empty.removeAllViews()
        search.visibility = if (all.isEmpty()) View.GONE else View.VISIBLE
        if (all.isEmpty() && (cards.isNotEmpty() || addresses.isNotEmpty())) {}
        else if (all.isEmpty()) empty.addView(ui.emptyState(R.drawable.ic_pw_key, "No saved passwords", "Ferrow offers to save one when you sign in to a site. Tap + to add one, or import a CSV in Settings."))
        else if (items.isEmpty()) empty.addView(ui.emptyState(R.drawable.ic_search, "Nothing found", "No site or username matches."))
        adapter.notifyDataSetChanged()
    }

    private fun row(l: Passwords.Login, i: Int): View {
        val host = Prefs.host(l.origin)
        val sameAsAbove = i > 0 && Prefs.host(items[i - 1].origin) == host
        val first = i == 0
        val last = i == items.size - 1
        val texts = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            if (!sameAsAbove) addView(ui.text(host, 15f, ui.pal.fg, bold = true).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.MIDDLE })
            addView(ui.text(l.username.ifEmpty { "(no username)" }, if (sameAsAbove) 14f else 13f, if (sameAsAbove) ui.pal.fg else ui.pal.dim).apply { setSingleLine(); ellipsize = TextUtils.TruncateAt.END })
        }
        val card = ui.row(if (sameAsAbove) View(this).apply { layoutParams = LinearLayout.LayoutParams(ui.dp(38), ui.dp(28)) } else ui.siteTile(host, l.origin)).apply {
            setPadding(ui.dp(14), ui.dp(if (sameAsAbove) 6 else 10), ui.dp(14), ui.dp(10))
            addView(texts, LinearLayout.LayoutParams(0, -2, 1f).apply { marginStart = ui.dp(14) })
            addView(ui.icon(R.drawable.ic_down, 20, 0, Glass.alpha(ui.pal.dim, 0xC0)).apply { rotation = -90f })
            background = ui.ripple(null, 0)
            setOnClickListener { details(l) }
        }
        return FrameLayout(this).apply {
            addView(FrameLayout(this@PasswordsActivity).apply {
                background = ui.cardBg(first, last)
                clipToOutline = true
                addView(card, FrameLayout.LayoutParams(-1, -2))
                if (!first && !sameAsAbove) addView(View(this@PasswordsActivity).apply { setBackgroundColor(Glass.alpha(ui.pal.fg, 0x12)) },
                    FrameLayout.LayoutParams(-1, maxOf(1, ui.dp(1) / 2), Gravity.TOP).apply { marginStart = ui.dp(66); marginEnd = ui.dp(16) })
            }, FrameLayout.LayoutParams(-1, -2).apply { setMargins(ui.dp(16), 0, ui.dp(16), 0) })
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
                val eye = ui.icon(R.drawable.ic_pw_show, 40, 9, ui.pal.dim, "Show") {}
                eye.setOnClickListener {
                    on = !on
                    t.text = if (on) secret else shown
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
        if (Build.VERSION.SDK_INT < 33) Notice.show(this, ui, "$label copied")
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
            addView(ui.text("Generate", 14f, ui.pal.accentText, bold = true).apply {
                gravity = Gravity.CENTER
                setPadding(ui.dp(14), 0, ui.dp(10), 0)
                background = ui.ripple(null, 10)
                setOnClickListener { pass.setText(Passwords.generate()) }
            }, LinearLayout.LayoutParams(-2, ui.dp(46)))
        })
        val problem = problem(sh)
        sh.button("Save", primary = true) {
            val pw = pass.text.toString()
            val u = user.text.toString().trim()
            if (pw.isEmpty()) { problem("Enter a password"); return@button }
            if (l == null) {
                val o = Passwords.origin(site.text.toString())
                if (o == null) { problem("Enter a web address like example.com"); return@button }
                Passwords.io.execute { store.save(o, u, pw); runOnUiThread { load() } }
                sh.dismiss()
            } else {
                Passwords.io.execute {
                    val ok = store.update(l.id, u, pw)
                    runOnUiThread {
                        if (!ok) Notice.show(this, ui, "A password for this username is already saved")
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
                sh.resize(sh.body) { Motion.flip(sh.body) { row.visibility = View.GONE } }
                load()
            }, onClick = null)
        }
        sh.show()
    }

    companion object {
        private val CARD_FIELDS = listOf("number" to "Card number", "month" to "Expires", "year" to "", "name" to "Name on card", "label" to "Label")
        private val ADDRESS_FIELDS = listOf("name" to "Name", "company" to "Company", "street" to "Street address", "district" to "District", "city" to "City",
            "region" to "Province or state", "postal" to "Postal code", "country" to "Country code", "phone" to "Phone", "email" to "Email")
        private const val DOTS = "••••••••••"
    }
}
