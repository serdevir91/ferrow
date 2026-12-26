package com.erdevirlabs.ferrow

import android.accounts.Account
import android.accounts.AccountManager
import android.app.Activity
import android.content.Intent
import android.content.res.ColorStateList
import android.os.Bundle
import android.text.InputType
import android.text.format.DateUtils
import android.view.View
import android.widget.CheckBox
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.Switch

/** Settings > Sync for this profile: Google account, Sync now, kinds, passphrase, sign out (Sync.kt). */
open class SyncActivity : Activity() {
    private lateinit var p: Prefs
    private lateinit var ui: Ui
    private lateinit var screen: Screen
    private lateinit var rows: Rows
    private val refresh: () -> Unit = { if (!isFinishing) rebuild() }

    override fun onCreate(savedInstanceState: Bundle?) {
        p = Prefs(this)
        val pal = Ui.applyTheme(this, p)
        super.onCreate(savedInstanceState)
        ui = Ui(this, pal)
        screen = Screen(this, ui, "Sync")
        screen.show()
        build()
        if (savedInstanceState == null) screen.enter()
        if (savedInstanceState == null && intent.getBooleanExtra(EXTRA_SIGNIN, false) && Sync.available &&
            (!Sync.signedIn || intent.getBooleanExtra(EXTRA_SWITCH, false))) signIn()
    }

    override fun onResume() { super.onResume(); Sync.addListener(refresh); rebuild() }
    override fun onPause() { super.onPause(); Sync.removeListener(refresh) }

    private fun rebuild() { screen.list.removeAllViews(); build() }

    private fun build() {
        rows = Rows(ui, screen.list)
        if (!Sync.available) { rows.note("Sync is not available in incognito."); return }
        if (!Sync.signedIn) {
            rows.free(ui.emptyState(R.drawable.ic_sync, "The same Ferrow everywhere", "Bookmarks, history, open tabs, notes, the new tab page, settings and passwords on all your phones and computers.").apply { setPadding(ui.dp(20), ui.dp(20), ui.dp(20), ui.dp(12)) })
            rows.button("Sign in with Google") { signIn() }
            section("Where it is stored")
            rows.item("Your own Google Drive", "In a folder named \"Ferrow Sync\". Ferrow only sees the files it made there.", ui.tile(R.drawable.ic_lock, Screen.GREEN))
            rows.item("No Ferrow servers", "Ferrow has no servers of its own and never gets your data.", ui.tile(R.drawable.ic_shield, Screen.SKY))
            rows.item("One account per profile", "Each profile signs in separately.", ui.tile(R.drawable.ic_profile, Screen.VIOLET))
            return
        }
        val last = Sync.lastSync()
        val err = Sync.error()
        val status = when {
            Sync.busy -> "Syncing…"
            err.isNotEmpty() -> err + if (last > 0) "\nLast sync " + DateUtils.getRelativeTimeSpanString(last) else ""
            last > 0 && System.currentTimeMillis() - last < 60_000 -> "Last sync just now"
            last > 0 -> "Last sync " + DateUtils.getRelativeTimeSpanString(last)
            else -> "Not synced yet"
        }
        val me = Profiles.get(this, Profile.slot) ?: Profiles.list(this).first()
        rows.section(null)
        rows.add(ui.row(AccountPhoto.view(ui, me.slot, me.name, Palette.ACCENTS[me.color] ?: ui.pal.accent, 56, 24f)).apply {
            setPadding(ui.dp(16), ui.dp(16), ui.dp(16), ui.dp(16))
            addView(LinearLayout(this@SyncActivity).apply {
                orientation = LinearLayout.VERTICAL
                addView(ui.text(Sync.account(), 16f, ui.pal.fg, bold = true).apply { setSingleLine(); ellipsize = android.text.TextUtils.TruncateAt.MIDDLE })
                addView(ui.text(status, 13f, if (err.isNotEmpty() && !Sync.busy) Screen.WARN else ui.pal.dim))
                addView(ui.text("This device: ${Sync.deviceName()}", 12.5f, ui.pal.dim))
            }, LinearLayout.LayoutParams(0, -2, 1f).apply { marginStart = ui.dp(14) })
        })
        rows.button(if (Sync.busy) "Syncing…" else "Sync now") {
            if (Sync.busy) return@button
            Sync.syncNow { e -> if (!isFinishing) toast(e ?: "Synced") }
            rebuild()
        }

        section("What to sync")
        val kinds = Sync.kinds()
        for ((k, label) in Sync.KINDS) {
            val sub = when (k) {
                SyncKinds.PASSWORD -> if (Sync.hasPassphrase()) "End-to-end encrypted with your sync passphrase" else "Needs a sync passphrase (below)"
                SyncKinds.FORMS -> if (Sync.hasPassphrase()) "End-to-end encrypted with your sync passphrase. The security code (CVC) is never saved" else "Needs a sync passphrase (below)"
                SyncKinds.TAB -> "Your other devices can open this device's tabs"
                SyncKinds.HISTORY -> "Last 90 days"
                SyncKinds.HOME_PAGE -> "Shortcuts, widgets, background picture and to-dos"
                SyncKinds.SETTINGS -> "Look and browsing settings, site lists, user scripts (arrive turned off) and Chrome Web Store extensions (offered on the Extensions screen)"
                else -> null
            }
            toggle(label, sub, k in kinds) { on ->
                Sync.setKind(k, on)
                if (on && (k == SyncKinds.PASSWORD || k == SyncKinds.FORMS) && !Sync.hasPassphrase()) passphrase()
            }
        }

        val locked = Sync.lockedForms()
        section("Sync passphrase")
        if (Sync.hasPassphrase()) {
            action("Change sync passphrase", "Then enter the new one on your other devices too") { passphrase() }
            action("Remove sync passphrase", "Passwords, cards and addresses stop syncing on this device") {
                ui.dialog().setTitle("Remove sync passphrase?").setMessage("Passwords, cards and addresses on this device stay, but they no longer sync.")
                    .setPositiveButton("Remove") { _, _ -> Sync.setPassphrase(null); rebuild() }.setNegativeButton("Cancel", null).show()
            }
        } else action("Set sync passphrase", "At least 8 characters") { passphrase() }
        if (locked > 0 && SyncKinds.FORMS in kinds) rows.note((if (locked == 1) "1 card or address" else "$locked cards or addresses") + " of your other devices " +
            (if (Sync.hasPassphrase()) "use a different sync passphrase. Enter the same one here." else "arrive here once you set the same sync passphrase."))
        rows.note("Passwords, cards and addresses are synced only with a sync passphrase, and they are encrypted with it on this phone before they go to Google Drive. " +
            "Use the same passphrase on every device. Ferrow cannot recover a forgotten passphrase.")

        val devs = Sync.devices()
        if (devs.length() > 0) {
            section("Your other devices")
            for (i in 0 until devs.length()) {
                val d = devs.getJSONObject(i)
                val tabs = d.optInt("tabs")
                val sub = d.optString("platform").replaceFirstChar(Char::uppercase) + " · updated " +
                    DateUtils.getRelativeTimeSpanString(d.optLong("written")) + when (tabs) { 0 -> ""; 1 -> " · 1 open tab"; else -> " · $tabs open tabs" }
                rows.item(d.optString("name").ifBlank { "Device" }, sub, ui.tile(if (d.optString("platform") in setOf("android", "ios")) R.drawable.ic_profile else R.drawable.ic_desktop, Screen.SLATE))
            }
        }
        section("Account")
        action("Switch account", "Sync this profile with another Google account") { signIn() }
        rows.item("Sign out", "Data on this device stays", danger = true) { signOut() }
    }

    // ------------------------------------------------------------ actions

    private fun signIn() {
        if (Sync.testServer(this) != null) { link("user@example.com"); return }
        val i = AccountManager.newChooseAccountIntent(null, null, arrayOf(Sync.ACCOUNT_TYPE), null, null, null, null)
        try {
            @Suppress("DEPRECATION") startActivityForResult(i, REQ_ACCOUNT)
        } catch (e: Exception) { toast("No Google account on this device") }
    }

    @Deprecated("Simple activity results")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        @Suppress("DEPRECATION") super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != REQ_ACCOUNT) return
        val name = data?.getStringExtra(AccountManager.KEY_ACCOUNT_NAME)
        if (resultCode != RESULT_OK || name.isNullOrEmpty()) return
        token(Account(name, data.getStringExtra(AccountManager.KEY_ACCOUNT_TYPE) ?: Sync.ACCOUNT_TYPE))
    }

    /** Asks Google for a Drive token; with an Activity, AccountManager shows the consent screen itself when needed. */
    private fun token(account: Account) {
        toast("Signing in…")
        AccountManager.get(this).getAuthToken(account, Sync.SCOPE, null, this, { f ->
            val err = try {
                val b = f.result
                if (b.getString(AccountManager.KEY_AUTHTOKEN).isNullOrEmpty()) "Google did not give access" else null
            } catch (e: android.accounts.OperationCanceledException) { "Sign-in cancelled"
            } catch (e: Exception) { Sync.signInError(e) }
            if (isFinishing) return@getAuthToken
            if (err != null) toast(err) else { link(account.name); toast("Signed in as ${account.name}") }
            rebuild()
        }, null)
    }

    /** Links [email]; another linked account is signed out first, so the two never mix in one sync. */
    private fun link(email: String) {
        fun done() {
            Sync.signIn(email)
            if (!isFinishing) { AccountPhoto.askAndFetch(this, email); rebuild() }
        }
        if (Sync.signedIn && Sync.account() != email) Sync.signOut(false) { done() } else done()
    }

    private fun passphrase() {
        fun field(hint: String) = EditText(this).apply {
            this.hint = hint
            setSingleLine()
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
            typeface = android.graphics.Typeface.DEFAULT // a password field is monospaced by itself
        }
        val a = field("Sync passphrase")
        val b = field("Repeat passphrase")
        val box = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(ui.dp(20), ui.dp(8), ui.dp(20), 0)
            addView(ui.text("Use the same passphrase on every device. Without it, passwords, cards and addresses are not synced.", 13.5f, ui.pal.dim))
            addView(a, LinearLayout.LayoutParams(-1, -2))
            addView(b, LinearLayout.LayoutParams(-1, -2))
        }
        ui.dialog().setTitle("Sync passphrase").setView(box).setPositiveButton("Save") { _, _ ->
            val s = a.text.toString()
            when {
                s.length < 8 -> toast("At least 8 characters")
                s != b.text.toString() -> toast("The passphrases differ")
                else -> { Sync.setPassphrase(s); toast("Passphrase saved"); rebuild() }
            }
        }.setNegativeButton("Cancel", null).show()
    }

    private fun signOut() {
        val cb = CheckBox(this).apply {
            text = "Also delete Ferrow Sync data from Google Drive"
            setTextColor(ui.pal.fg)
            buttonTintList = ColorStateList.valueOf(ui.pal.accent)
        }
        val box = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(ui.dp(20), ui.dp(8), ui.dp(20), 0)
            addView(ui.text("Bookmarks, history, notes, passwords, cards and addresses stay on this device.", 14f, ui.pal.dim))
            addView(cb)
            addView(ui.text("Deletes the \"Ferrow Sync\" folder for all devices. Devices that are still signed in upload their data again.", 12.5f, ui.pal.dim))
        }
        ui.dialog().setTitle("Sign out of sync?").setView(box).setPositiveButton("Sign out") { _, _ ->
            val del = cb.isChecked
            if (del) toast("Deleting from Google Drive…")
            Sync.signOut(del) { err ->
                if (isFinishing) return@signOut
                toast(err?.let { "Not signed out: $it" } ?: if (del) "Signed out, Drive data deleted" else "Signed out")
                rebuild()
            }
        }.setNegativeButton("Cancel", null).show()
    }

    private fun toast(s: String) = Notice.show(this, ui, s)

    // ------------------------------------------------------------ rows

    private fun section(title: String) = rows.section(title)

    private fun action(title: String, subtitle: String?, onClick: () -> Unit) { rows.link(title, subtitle, onClick = onClick) }

    private fun toggle(title: String, subtitle: String?, on: Boolean, set: (Boolean) -> Unit) { rows.toggle(title, subtitle, on, set = set) }

    companion object {
        private const val REQ_ACCOUNT = 41
        /** Boolean extra: start the Google account picker right away when not signed in. */
        const val EXTRA_SIGNIN = "ferrow.signin"
        /** Boolean extra with [EXTRA_SIGNIN]: show the picker although an account is linked (switch account). */
        const val EXTRA_SWITCH = "ferrow.switch"
    }
}
