package com.erdevirlabs.ferrow

import android.app.Activity
import android.content.res.ColorStateList
import android.os.Handler
import android.os.Looper
import android.text.InputType
import android.view.Gravity
import android.view.View
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.PopupMenu

/**
 * Main menu "Profiles" sheet: list (current marked, tap = switch to that profile's window), add,
 * rename, delete, and "Copy data from another profile". [onCopied] runs after a copy (settings may
 * have changed).
 */
class ProfilesUi(private val act: Activity, private val ui: Ui, private val onCopied: () -> Unit) {
    private val pal = ui.pal
    private val main = Handler(Looper.getMainLooper())

    private fun color(key: String) = Palette.ACCENTS[key] ?: Palette.ACCENTS.getValue("sky")

    private fun dot(key: String, letter: String) = FrameLayout(act).apply {
        background = ui.round(color(key), 10)
        addView(ui.text(letter.take(1).uppercase(), 15f, Palette(0, 0, 0, 0, 0, 0, 0, color(key), false).onAccent, bold = true).apply {
            gravity = Gravity.CENTER
        }, FrameLayout.LayoutParams(-1, -1))
        layoutParams = LinearLayout.LayoutParams(ui.dp(36), ui.dp(36)).apply { marginEnd = ui.dp(14) }
    }

    fun show() {
        val list = Profiles.list(act)
        val me = list.firstOrNull { it.slot == Profile.slot } ?: list.first()
        val sh = Sheet(ui)
        sh.title("Profiles", "You are in ${me.name}", R.drawable.ic_profile, color(me.color))
        sh.note("Each profile has its own sign-ins, cookies, history, bookmarks, passwords, settings and tabs. Downloads are shared.")
        sh.label("Profiles")
        for (info in list) {
            val current = info.slot == Profile.slot
            val email = Sync.accountOf(act, info.slot)
            val state = when {
                current -> "Current"
                Profile.running(act, info.slot) -> "Open"
                info.slot == 0 -> "Default profile"
                else -> null
            }
            val sub = listOfNotNull(state, email.ifEmpty { "Not signed in" }).joinToString(" · ")
            val more = ui.icon(R.drawable.ic_more, 40, 9, pal.dim, "More") {}
            val row = LinearLayout(act).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                minimumHeight = ui.dp(56)
                setPadding(ui.dp(4), ui.dp(6), 0, ui.dp(6))
                background = ui.ripple(if (current) ui.round(ui.tint(color(info.color), 0x22), 10) else null, 10)
                addView(dot(info.color, info.name))
                addView(LinearLayout(act).apply {
                    orientation = LinearLayout.VERTICAL
                    addView(ui.text(info.name, 15.5f, pal.fg, bold = current).apply { setSingleLine() })
                    addView(ui.text(sub, 12.5f, if (current) color(info.color) else pal.dim).apply { setSingleLine(); ellipsize = android.text.TextUtils.TruncateAt.END })
                }, LinearLayout.LayoutParams(0, -2, 1f))
                if (email.isEmpty()) addView(ui.text("Sign in", 13f, color(info.color), bold = true).apply {
                    setPadding(ui.dp(10), ui.dp(8), ui.dp(6), ui.dp(8))
                    contentDescription = "Link a Google account to ${info.name}"
                    setOnClickListener { sh.dismiss(); Profile.linkAccount(act, info.slot) }
                })
                addView(more)
                contentDescription = info.name
                setOnClickListener {
                    sh.dismiss()
                    if (!current) Profile.open(act, info.slot)
                }
            }
            more.setOnClickListener { menu(sh, more, info, current) }
            sh.body.addView(row, LinearLayout.LayoutParams(-1, -2).apply { topMargin = ui.dp(2) })
        }
        if (list.size <= Profile.MAX) sh.button("Add profile", primary = true) { sh.dismiss(); edit(null) }
        if (list.size > 1) sh.item(R.drawable.ic_copy, "Copy data from another profile", "Bookmarks, history, passwords, notes, settings, user scripts") {
            sh.dismiss(); copySheet()
        }
        sh.show()
    }

    private fun menu(sh: Sheet, anchor: View, info: Profiles.Info, current: Boolean) {
        val pm = PopupMenu(act, anchor)
        pm.menu.add(0, 4, 0, if (Sync.accountOf(act, info.slot).isEmpty()) "Link Google account" else "Google account and sync")
        pm.menu.add(0, 1, 0, "Rename")
        if (!current) pm.menu.add(0, 2, 0, "Open")
        if (info.slot != 0 && !current) pm.menu.add(0, 3, 0, "Delete")
        pm.setOnMenuItemClickListener { mi ->
            sh.dismiss()
            when (mi.itemId) {
                1 -> edit(info)
                2 -> Profile.open(act, info.slot)
                3 -> confirmDelete(info)
                4 -> Profile.linkAccount(act, info.slot)
            }
            true
        }
        pm.show()
    }

    /** Name + colour dialog; [info] null = a new profile. */
    private fun edit(info: Profiles.Info?) {
        val used = Profiles.list(act).map { it.color }
        var chosen = info?.color ?: Palette.ACCENTS.keys.firstOrNull { it !in used } ?: "sky"
        val input = EditText(act).apply {
            setSingleLine(); inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_CAP_WORDS
            hint = "Name, for example Work"
            setText(info?.name ?: "")
        }
        val chips = ArrayList<Pair<String, View>>()
        val colors = LinearLayout(act).apply { orientation = LinearLayout.HORIZONTAL }
        fun mark() = chips.forEach { (k, v) -> v.alpha = if (k == chosen) 1f else 0.35f; v.scaleX = if (k == chosen) 1f else 0.8f; v.scaleY = v.scaleX }
        for (k in Palette.ACCENTS.keys) {
            val v = View(act).apply {
                background = ui.round(color(k), 8)
                contentDescription = k
                setOnClickListener { chosen = k; mark() }
            }
            chips.add(k to v)
            colors.addView(v, LinearLayout.LayoutParams(0, ui.dp(32), 1f).apply { setMargins(ui.dp(3), 0, ui.dp(3), 0) })
        }
        mark()
        val link = android.widget.CheckBox(act).apply { text = "Sign in with a Google account for sync"; isChecked = true; setTextColor(pal.fg) }
        val box = LinearLayout(act).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(ui.dp(20), ui.dp(8), ui.dp(20), 0)
            addView(input, LinearLayout.LayoutParams(-1, -2))
            addView(ui.text("Color", 13f, pal.dim).apply { setPadding(0, ui.dp(14), 0, ui.dp(8)) })
            addView(colors, LinearLayout.LayoutParams(-1, -2))
            if (info == null) addView(link, LinearLayout.LayoutParams(-1, -2).apply { topMargin = ui.dp(12) })
        }
        ui.dialog().setTitle(if (info == null) "New profile" else "Rename profile").setView(box)
            .setPositiveButton(if (info == null) "Add" else "Save") { _, _ ->
                val name = input.text.toString().trim().take(30).ifEmpty { if (info == null) "Profile" else info.name }
                if (info != null) {
                    Profiles.rename(act, info.slot, name, chosen)
                    if (chosen != info.color) {
                        // The window colour follows the profile colour (another running profile keeps its own until it is reopened).
                        if (info.slot == Profile.slot) { Prefs(act).accent = chosen; onCopied() }
                        else if (!Profile.running(act, info.slot)) act.getSharedPreferences(Profile.name("ferrow", info.slot), android.content.Context.MODE_PRIVATE)
                            .edit().putString("accent", chosen).commit()
                    }
                    Profile.label(act)
                    notice("Profile renamed")
                    return@setPositiveButton
                }
                notice("Creating $name…")
                Thread {
                    val made = Profiles.add(act, name, chosen)
                    main.post {
                        if (made == null) notice("At most ${Profile.MAX} extra profiles") else Profile.open(act, made.slot, signIn = link.isChecked)
                    }
                }.start()
            }
            .setNegativeButton("Cancel", null).show()
    }

    private fun confirmDelete(info: Profiles.Info) {
        ui.dialog().setTitle("Delete ${info.name}?")
            .setMessage("Its sign-ins, cookies, history, bookmarks, passwords, notes, settings and open tabs are deleted from this device. Downloads stay.")
            .setPositiveButton("Delete") { _, _ ->
                Thread {
                    Profiles.delete(act, info.slot)
                    main.post { notice("${info.name} deleted") }
                }.start()
            }
            .setNegativeButton("Cancel", null).show()
    }

    /** Source profile + kinds, then a merge into this profile. */
    private fun copySheet() {
        val others = Profiles.list(act).filter { it.slot != Profile.slot }
        if (others.isEmpty()) return
        var from = others.first().slot
        val kinds = Profiles.Kind.entries.toMutableSet()
        val sh = Sheet(ui)
        sh.title("Copy data", "Into ${Profiles.get(act, Profile.slot)?.name ?: "this profile"}", R.drawable.ic_copy, pal.accent)
        sh.label("From")
        val rows = ArrayList<Pair<Int, ImageView>>()
        val warn = sh.note("")
        fun pick(s: Int) {
            from = s
            rows.forEach { (slot, iv) -> iv.visibility = if (slot == s) View.VISIBLE else View.INVISIBLE }
            val running = Profile.running(act, s)
            warn.text = if (running) "${Profiles.get(act, s)?.name} is open: changes from the last seconds may be missing." else ""
            warn.visibility = if (running) View.VISIBLE else View.GONE
        }
        sh.body.removeView(warn)
        for (o in others) {
            val tick = ImageView(act).apply {
                setImageResource(R.drawable.ic_dl_verified)
                imageTintList = ColorStateList.valueOf(color(o.color))
            }
            rows.add(o.slot to tick)
            sh.body.addView(LinearLayout(act).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                minimumHeight = ui.dp(52)
                setPadding(ui.dp(4), ui.dp(4), ui.dp(4), ui.dp(4))
                background = ui.ripple(null, 10)
                addView(dot(o.color, o.name))
                addView(ui.text(o.name, 15.5f), LinearLayout.LayoutParams(0, -2, 1f))
                addView(tick, LinearLayout.LayoutParams(ui.dp(22), ui.dp(22)))
                setOnClickListener { pick(o.slot) }
            })
        }
        sh.body.addView(warn)
        pick(from)
        sh.label("What")
        for (k in Profiles.Kind.entries) {
            val icon = when (k) {
                Profiles.Kind.BOOKMARKS -> R.drawable.ic_star
                Profiles.Kind.HISTORY -> R.drawable.ic_history
                Profiles.Kind.PASSWORDS -> R.drawable.ic_pw_key
                Profiles.Kind.NOTES -> R.drawable.ic_note
                Profiles.Kind.SETTINGS -> R.drawable.ic_settings
                Profiles.Kind.SCRIPTS -> R.drawable.ic_extension
            }
            sh.toggle(icon, k.label, null, true) { on -> if (on) kinds.add(k) else kinds.remove(k) }
        }
        sh.note("Nothing is overwritten: entries you already have stay, a password is replaced only by a newer one. Settings are taken over.")
        sh.button("Copy", primary = true) {
            sh.dismiss()
            if (kinds.isEmpty()) return@button
            val src = from
            val chosen = kinds.toSet()
            notice("Copying…")
            Thread {
                val r = try { Profiles.copy(act, src, chosen) } catch (e: Exception) { "Copy failed: ${e.message ?: e.javaClass.simpleName}" }
                main.post { if (!act.isFinishing) { onCopied(); notice(r) } }
            }.start()
        }
        sh.show()
    }

    private fun notice(s: String) { if (!act.isFinishing) Notice.show(act, ui, s) }
}
