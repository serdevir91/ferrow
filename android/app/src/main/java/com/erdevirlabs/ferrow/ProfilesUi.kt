package com.erdevirlabs.ferrow

import android.app.Activity
import android.content.Intent
import android.content.res.ColorStateList
import android.os.Handler
import android.os.Looper
import android.text.InputType
import android.text.TextUtils
import android.text.format.DateUtils
import android.view.Gravity
import android.view.View
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout

/**
 * Main menu "Profiles" sheet: the current profile on top (photo, account, sync state, quick actions), the
 * other profiles as cards (tap = switch to that profile's window), add, and "Copy data from another
 * profile". [onCopied] runs after a copy (settings may have changed).
 */
class ProfilesUi(private val act: Activity, private val ui: Ui, private val onCopied: () -> Unit) {
    private val pal = ui.pal
    private val main = Handler(Looper.getMainLooper())

    private fun color(key: String) = Palette.ACCENTS[key] ?: Palette.ACCENTS.getValue("sky")

    private fun avatar(info: Profiles.Info, size: Int, letter: Float) = AccountPhoto.view(ui, info.slot, info.name, color(info.color), size, letter).apply {
        (layoutParams as LinearLayout.LayoutParams).marginEnd = ui.dp(14)
    }

    fun show() {
        val list = Profiles.list(act)
        val me = list.firstOrNull { it.slot == Profile.slot } ?: list.first()
        val sh = Sheet(ui)
        val hero = FrameLayout(act)
        hero.addView(hero(sh, me))
        sh.body.addView(hero, LinearLayout.LayoutParams(-1, -2))
        // Sync state and photo change while the sheet is open.
        val refresh: () -> Unit = {
            if (!act.isFinishing) { hero.removeAllViews(); hero.addView(hero(sh, me)); Motion.pressAll(hero) }
        }
        Sync.addListener(refresh)
        sh.onDismiss = { Sync.removeListener(refresh) }
        val others = list.filter { it.slot != me.slot }
        if (others.isNotEmpty()) sh.label("Other profiles")
        for (info in others) sh.body.addView(card(sh, info), LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = ui.dp(8) })
        if (list.size <= Profile.MAX) sh.item(R.drawable.ic_add, "Add profile", "Own sign-ins, history, passwords, settings and tabs") { sh.dismiss(); edit(null) }
        if (list.size > 1) sh.item(R.drawable.ic_copy, "Copy data from another profile", "Bookmarks, history, passwords, notes, settings, user scripts") {
            sh.dismiss(); copySheet()
        }
        sh.show()
    }

    /** The current profile: large avatar, name, account, sync state and its quick actions. */
    private fun hero(sh: Sheet, me: Profiles.Info): View {
        val email = Sync.account()
        val err = if (email.isEmpty()) "" else Sync.error()
        val last = Sync.lastSync()
        val state = when {
            email.isEmpty() -> "Not synced"
            Sync.busy -> "Syncing…"
            err.isNotEmpty() -> err
            last > 0 && System.currentTimeMillis() - last < 60_000 -> "Synced just now"
            last > 0 -> "Synced " + DateUtils.getRelativeTimeSpanString(last)
            else -> "First sync pending"
        }
        val actions = LinearLayout(act).apply { orientation = LinearLayout.HORIZONTAL }
        fun button(label: String, primary: Boolean = false, f: () -> Unit) {
            actions.addView(ui.text(label, 13.5f, if (primary) Palette.on(color(me.color)) else pal.fg, bold = true).apply {
                gravity = Gravity.CENTER
                setSingleLine()
                setPadding(ui.dp(8), 0, ui.dp(8), 0)
                background = ui.ripple(ui.round(if (primary) color(me.color) else ui.tint(pal.fg, 0x14), 10), 10)
                setOnClickListener { f() }
            }, LinearLayout.LayoutParams(0, ui.dp(44), if (primary && email.isEmpty()) 2f else 1f).apply { if (actions.childCount > 0) marginStart = ui.dp(8) })
        }
        if (email.isEmpty()) button("Link Google account", primary = true) { sh.dismiss(); Profile.linkAccount(act, me.slot) }
        else {
            button("Sync now", primary = true) { if (!Sync.busy) Sync.syncNow() }
            button("Account") { sh.dismiss(); accountSheet(me) }
        }
        button("Edit") { sh.dismiss(); edit(me) }
        return LinearLayout(act).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(ui.dp(14), ui.dp(14), ui.dp(14), ui.dp(14))
            background = ui.round(ui.tint(color(me.color), if (pal.light) 0x2A else 0x24), 10)
            addView(ui.row(avatar(me, 72, 30f)).apply {
                addView(LinearLayout(act).apply {
                    orientation = LinearLayout.VERTICAL
                    addView(line(me.name, 20f, pal.fg, bold = true))
                    addView(line(email.ifEmpty { "No Google account" }, 13.5f, pal.fg))
                    addView(line(state, 12.5f, if (err.isNotEmpty() && !Sync.busy) 0xFFE5484D.toInt() else pal.dim).apply { setPadding(0, ui.dp(2), 0, 0) })
                }, LinearLayout.LayoutParams(0, -2, 1f))
            })
            addView(actions, LinearLayout.LayoutParams(-1, -2).apply { topMargin = ui.dp(14) })
            contentDescription = "Current profile ${me.name}"
        }
    }

    private fun line(s: String, size: Float, color: Int, bold: Boolean = false) = ui.text(s, size, color, bold).apply {
        setSingleLine(); ellipsize = TextUtils.TruncateAt.END
    }

    /** Another profile: tap switches to it, the dots open its actions. */
    private fun card(sh: Sheet, info: Profiles.Info): View {
        val email = Sync.accountOf(act, info.slot)
        val more = ui.icon(R.drawable.ic_more, 44, 11, pal.dim, "More for ${info.name}") {}
        more.setOnClickListener { sh.dismiss(); actions(info) }
        return ui.row(avatar(info, 48, 20f)).apply {
            setPadding(ui.dp(10), ui.dp(10), ui.dp(4), ui.dp(10))
            background = ui.ripple(ui.round(pal.pill, 10), 10)
            addView(LinearLayout(act).apply {
                orientation = LinearLayout.VERTICAL
                addView(line(info.name, 16f, pal.fg, bold = true))
                addView(line(listOfNotNull("Open".takeIf { Profile.running(act, info.slot) }, email.ifEmpty { "No Google account" }).joinToString(" · "), 12.5f, pal.dim))
            }, LinearLayout.LayoutParams(0, -2, 1f))
            addView(more)
            contentDescription = "Switch to ${info.name}"
            setOnClickListener { sh.dismiss(); Profile.open(act, info.slot) }
        }
    }

    /** Actions of another profile. */
    private fun actions(info: Profiles.Info) {
        val email = Sync.accountOf(act, info.slot)
        val sh = Sheet(ui)
        fun item(icon: Int, title: String, sub: String?, f: () -> Unit) = sh.item(icon, title, sub) { sh.dismiss(); f() }
        sh.body.addView(ui.row(avatar(info, 48, 20f)).apply {
            setPadding(0, ui.dp(4), 0, ui.dp(12))
            addView(LinearLayout(act).apply {
                orientation = LinearLayout.VERTICAL
                addView(line(info.name, 19f, pal.fg, bold = true))
                addView(line(email.ifEmpty { "No Google account" }, 13f, pal.dim))
            }, LinearLayout.LayoutParams(0, -2, 1f))
        })
        item(R.drawable.ic_forward, "Switch to this profile", null) { Profile.open(act, info.slot) }
        item(R.drawable.ic_sync, if (email.isEmpty()) "Link Google account" else "Switch Google account", "Opens ${info.name} and its Google sign-in") {
            Profile.linkAccount(act, info.slot, switch = email.isNotEmpty())
        }
        item(R.drawable.ic_edit, "Name and color", null) { edit(info) }
        if (info.slot != 0) item(R.drawable.ic_delete, "Delete profile", "Asks first") { confirmDelete(info) }
        sh.show()
    }

    /** The linked Google account of the current profile. */
    private fun accountSheet(me: Profiles.Info) {
        val sh = Sheet(ui)
        sh.title(me.name, Sync.account(), R.drawable.ic_sync, color(me.color))
        sh.item(R.drawable.ic_profile, "Switch Google account", "Sync this profile with another account") { sh.dismiss(); Profile.linkAccount(act, me.slot, switch = true) }
        sh.item(R.drawable.ic_settings, "Sync settings", "What to sync, passphrase, sign out") {
            sh.dismiss(); act.startActivity(Intent(act, Profile.cls(SyncActivity::class.java)))
        }
        sh.show()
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
        ui.dialog().setTitle(if (info == null) "New profile" else "Name and color").setView(box)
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
                    notice("Profile saved")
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
                addView(avatar(o, 36, 15f))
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
