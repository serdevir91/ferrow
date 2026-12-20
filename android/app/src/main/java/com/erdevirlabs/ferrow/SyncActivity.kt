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
    private lateinit var list: LinearLayout
    private val refresh: () -> Unit = { if (!isFinishing) rebuild() }

    override fun onCreate(savedInstanceState: Bundle?) {
        p = Prefs(this)
        val pal = Ui.applyTheme(this, p)
        super.onCreate(savedInstanceState)
        ui = Ui(this, pal)
        list = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL; setPadding(0, 0, 0, ui.dp(24)) }
        val top = ui.row(ui.icon(R.drawable.ic_back, desc = "Back") { finish() }, ui.text("Sync", 19f, pal.fg, bold = true)).apply {
            setBackgroundColor(pal.bar)
            setPadding(ui.dp(4), 0, 0, 0)
        }
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(pal.bg)
            addView(top, LinearLayout.LayoutParams(-1, ui.dp(56)))
            addView(ScrollView(this@SyncActivity).apply { addView(list) }, LinearLayout.LayoutParams(-1, 0, 1f))
        }
        setContentView(root)
        ui.systemBars(root)
        build()
        if (savedInstanceState == null && intent.getBooleanExtra(EXTRA_SIGNIN, false) && Sync.available &&
            (!Sync.signedIn || intent.getBooleanExtra(EXTRA_SWITCH, false))) signIn()
    }

    override fun onResume() { super.onResume(); Sync.addListener(refresh); rebuild() }
    override fun onPause() { super.onPause(); Sync.removeListener(refresh) }

    private fun rebuild() { list.removeAllViews(); build() }

    private fun build() {
        if (!Sync.available) { note("Sync is not available in incognito."); return }
        if (!Sync.signedIn) {
            note("Keep bookmarks, history, open tabs, notes and passwords the same on your phones and computers. " +
                "Ferrow stores them in your own Google Drive, in a folder named \"Ferrow Sync\", and only sees the files it made there. " +
                "Ferrow has no servers of its own. Each profile signs in separately.")
            action("Sign in with Google", "Choose the account to sync this profile with") { signIn() }
            return
        }
        section("Account")
        item("Signed in as ${Sync.account()}", "This device: ${Sync.deviceName()}", null) {}
        val last = Sync.lastSync()
        val status = when {
            Sync.busy -> "Syncing…"
            Sync.error().isNotEmpty() -> Sync.error() + if (last > 0) "\nLast sync " + DateUtils.getRelativeTimeSpanString(last) else ""
            last > 0 && System.currentTimeMillis() - last < 60_000 -> "Last sync just now"
            last > 0 -> "Last sync " + DateUtils.getRelativeTimeSpanString(last)
            else -> "Not synced yet"
        }
        action("Sync now", status) {
            if (Sync.busy) return@action
            Sync.syncNow { err -> if (!isFinishing) toast(err ?: "Synced") }
            rebuild()
        }
        action("Switch account", "Sync this profile with another Google account") { signIn() }
        action("Sign out", "Data on this device stays") { signOut() }

        section("What to sync")
        val kinds = Sync.kinds()
        for ((k, label) in Sync.KINDS) {
            val sub = when (k) {
                SyncKinds.PASSWORD -> if (Sync.hasPassphrase()) "End-to-end encrypted with your sync passphrase" else "Needs a sync passphrase (below)"
                SyncKinds.TAB -> "Your other devices can open this device's tabs"
                SyncKinds.HISTORY -> "Last 90 days"
                else -> null
            }
            toggle(label, sub, k in kinds) { on ->
                Sync.setKind(k, on)
                if (on && k == SyncKinds.PASSWORD && !Sync.hasPassphrase()) passphrase()
            }
        }

        section("Passwords")
        note("Passwords are synced only with a sync passphrase, and they are encrypted with it on this phone before they go to Google Drive. " +
            "Use the same passphrase on every device. Without it, passwords are not synced. Ferrow cannot recover a forgotten passphrase.")
        if (Sync.hasPassphrase()) {
            action("Change sync passphrase", "Then enter the new one on your other devices too") { passphrase() }
            action("Remove sync passphrase", "Passwords stop syncing on this device") {
                ui.dialog().setTitle("Remove sync passphrase?").setMessage("Passwords on this device stay, but they no longer sync.")
                    .setPositiveButton("Remove") { _, _ -> Sync.setPassphrase(null); rebuild() }.setNegativeButton("Cancel", null).show()
            }
        } else action("Set sync passphrase", "At least 8 characters") { passphrase() }

        val devs = Sync.devices()
        if (devs.length() > 0) {
            section("Your other devices")
            for (i in 0 until devs.length()) {
                val d = devs.getJSONObject(i)
                val tabs = d.optInt("tabs")
                val sub = d.optString("platform").replaceFirstChar(Char::uppercase) + " · updated " +
                    DateUtils.getRelativeTimeSpanString(d.optLong("written")) + when (tabs) { 0 -> ""; 1 -> " · 1 open tab"; else -> " · $tabs open tabs" }
                item(d.optString("name").ifBlank { "Device" }, sub, null) {}
            }
        }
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
        }
        val a = field("Sync passphrase")
        val b = field("Repeat passphrase")
        val box = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(ui.dp(20), ui.dp(8), ui.dp(20), 0)
            addView(ui.text("Use the same passphrase on every device. Without it, passwords are not synced.", 13.5f, ui.pal.dim))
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
            addView(ui.text("Bookmarks, history, notes and passwords stay on this device.", 14f, ui.pal.dim))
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

    private fun section(title: String) {
        list.addView(ui.text(title, 13f, ui.pal.accent, bold = true).apply { setPadding(ui.dp(20), ui.dp(22), ui.dp(20), ui.dp(6)) })
    }

    private fun note(s: String) {
        list.addView(ui.text(s, 13.5f, ui.pal.dim).apply { setPadding(ui.dp(20), ui.dp(16), ui.dp(20), ui.dp(4)) })
    }

    private fun item(title: String, subtitle: String?, end: View?, onClick: () -> Unit) {
        val texts = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(ui.text(title, 16f))
            if (!subtitle.isNullOrBlank()) addView(ui.text(subtitle, 13f, ui.pal.dim).apply { setPadding(0, ui.dp(2), 0, 0) })
        }
        list.addView(ui.row().apply {
            setPadding(ui.dp(20), ui.dp(12), ui.dp(16), ui.dp(12))
            minimumHeight = ui.dp(56)
            background = ui.ripple(null, 0)
            addView(texts, LinearLayout.LayoutParams(0, -2, 1f))
            if (end != null) addView(end)
            setOnClickListener { onClick() }
        })
    }

    private fun action(title: String, subtitle: String?, onClick: () -> Unit) = item(title, subtitle, null, onClick)

    private fun toggle(title: String, subtitle: String?, on: Boolean, set: (Boolean) -> Unit) {
        val sw = Switch(this).apply {
            isChecked = on
            isClickable = false
            thumbTintList = ColorStateList(arrayOf(intArrayOf(android.R.attr.state_checked), intArrayOf()), intArrayOf(ui.pal.accent, ui.pal.dim))
            trackTintList = ColorStateList(arrayOf(intArrayOf(android.R.attr.state_checked), intArrayOf()),
                intArrayOf((ui.pal.accent and 0x00FFFFFF) or 0x66000000, ui.pal.stroke))
        }
        item(title, subtitle, sw) { sw.isChecked = !sw.isChecked; set(sw.isChecked) }
    }

    companion object {
        private const val REQ_ACCOUNT = 41
        /** Boolean extra: start the Google account picker right away when not signed in. */
        const val EXTRA_SIGNIN = "ferrow.signin"
        /** Boolean extra with [EXTRA_SIGNIN]: show the picker although an account is linked (switch account). */
        const val EXTRA_SWITCH = "ferrow.switch"
    }
}
