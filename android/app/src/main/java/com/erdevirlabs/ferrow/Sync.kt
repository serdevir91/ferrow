package com.erdevirlabs.ferrow

import android.accounts.Account
import android.accounts.AccountManager
import android.accounts.AuthenticatorException
import android.accounts.OperationCanceledException
import android.app.Activity
import android.app.Application
import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.ComponentName
import android.content.ContentValues
import android.content.Context
import android.content.SharedPreferences
import android.content.pm.ApplicationInfo
import android.database.sqlite.SQLiteDatabase
import android.database.sqlite.SQLiteOpenHelper
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.Base64
import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.IOException
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Cross-device sync through the user's Google Drive, per profile (docs/ARCHITECTURE.md "Sync (Android)").
 * Account = Android AccountManager (Google account, scope drive.file), no Play Services library.
 * State: prefs `sync` (account, device id, kinds, sealed passphrase, status), `sync.db` (shadow), files
 * `sync/` (downloaded files of other devices). The incognito process never syncs.
 *
 * When: at every start of the app (and on coming back after a minute), every 30 min in the foreground, 60 s after a
 * local change (at most 5 min after the first), "Sync now", and a periodic job (~6 h, any network).
 */
object Sync {
    private const val TAG = "FerrowSync"
    const val SCOPE = "oauth2:https://www.googleapis.com/auth/drive.file https://www.googleapis.com/auth/userinfo.email"
    const val ACCOUNT_TYPE = "com.google"
    private const val JOB_BASE = 7310
    private const val DEBOUNCE_MS = 60_000L
    private const val DEBOUNCE_MAX_MS = 5 * 60_000L
    private const val FOREGROUND_MS = 30 * 60_000L
    /** Coming back to the app syncs again after this; a fresh start always does. */
    private const val STALE_MS = 60_000L
    private const val PERIOD_MS = 6 * 60 * 60_000L
    private const val TEST_FILE = "sync_test.json"

    /** Kind toggles shown in the UI, in order. */
    val KINDS = listOf(SyncKinds.BOOKMARK to "Bookmarks", SyncKinds.HISTORY to "History", SyncKinds.TAB to "Open tabs",
        SyncKinds.NOTE to "Notes", SyncKinds.HOME_PAGE to "New tab page", SyncKinds.SETTINGS to "Settings", SyncKinds.PASSWORD to "Passwords",
        SyncKinds.FORMS to "Cards and addresses")

    private lateinit var app: Context
    private val main = Handler(Looper.getMainLooper())
    private val io = Executors.newSingleThreadExecutor { r -> Thread(r, "sync").apply { isDaemon = true } }
    private val queued = AtomicBoolean(false)
    @Volatile private var running = false
    @Volatile private var enabled = false
    private var started = 0
    private var firstChange = 0L
    private val listeners = ArrayList<() -> Unit>()
    private var sessionListener: SharedPreferences.OnSharedPreferenceChangeListener? = null

    val available: Boolean get() = this::app.isInitialized && !Profile.incognitoProcess

    /** From FerrowApp.onCreate in every process (does nothing in incognito). */
    fun init(a: Application) {
        if (Profile.incognitoProcess) return
        app = a.applicationContext
        enabled = account().isNotEmpty()
        a.registerActivityLifecycleCallbacks(object : Application.ActivityLifecycleCallbacks {
            override fun onActivityStarted(act: Activity) { if (started++ == 0) foreground() }
            override fun onActivityStopped(act: Activity) { if (--started == 0) background() }
            override fun onActivityCreated(act: Activity, b: Bundle?) {}
            override fun onActivityResumed(act: Activity) {}
            override fun onActivityPaused(act: Activity) {}
            override fun onActivitySaveInstanceState(act: Activity, b: Bundle) {}
            override fun onActivityDestroyed(act: Activity) {}
        })
        // Open tabs live in the session pref the browser writes after every tab change.
        sessionListener = SharedPreferences.OnSharedPreferenceChangeListener { _, k ->
            if (k == "session" || k in SyncPrefs.SYNCED || k in SyncPrefs.COMMON || k in SyncPrefs.AS_SITES) touch()
        }
        app.getSharedPreferences(Profile.name("ferrow"), Context.MODE_PRIVATE).registerOnSharedPreferenceChangeListener(sessionListener)
        if (enabled) schedule()
    }

    // ------------------------------------------------------------ state

    fun prefs(ctx: Context = app): SharedPreferences = ctx.applicationContext.getSharedPreferences(Profile.name("sync"), Context.MODE_PRIVATE)

    fun account(): String = if (available) prefs().getString("account", "") ?: "" else ""
    val signedIn: Boolean get() = account().isNotEmpty()

    /** Linked account of profile [s], read fresh from disk (another profile writes it in its own process). */
    @Suppress("DEPRECATION")
    fun accountOf(ctx: Context, s: Int): String =
        if (s == Profile.slot && available) account()
        else ctx.getSharedPreferences(Profile.name("sync", s), Context.MODE_MULTI_PROCESS).getString("account", "") ?: ""

    /** Plain words for a failed Google sign-in. */
    fun signInError(e: Exception): String {
        val m = (e.message ?: "").uppercase()
        return when {
            "UNREGISTERED_ON_API_CONSOLE" in m || "INVALID_AUDIENCE" in m ->
                "Google does not know this Ferrow build yet. Update Ferrow from where you installed it and try again."
            "NETWORK" in m || e is java.io.IOException -> "No connection to Google. Check the internet and try again."
            "SERVICE_DISABLED" in m || "SERVICE_MISSING" in m -> "Google Play services is missing or turned off on this device."
            "BADAUTHENTICATION" in m || "NEEDS_BROWSER" in m -> "Google wants you to sign in to this account again in the phone's Settings > Accounts."
            else -> "Sign-in failed (${e.message ?: e.javaClass.simpleName}). Try again."
        }
    }

    /** This profile's device id (random hex, never ':'), made on first use. */
    fun device(): String = prefs().getString("device", null) ?: ByteArray(8).also { SecureRandom().nextBytes(it) }
        .joinToString("") { "%02x".format(it) }.also { prefs().edit().putString("device", it).commit() }

    fun deviceName(): String {
        val model = Build.MODEL?.takeIf { it.isNotBlank() } ?: "Android"
        if (Profile.isDefault) return model
        val p = Profiles.get(app, Profile.slot)?.name ?: "Profile ${Profile.slot}"
        return "$model · $p"
    }

    fun kinds(): Set<String> {
        val sp = prefs()
        var set = sp.getStringSet("kinds", null)?.toSet() ?: return KINDS.map { it.first }.toSet()
        // On once for installs from before cards and addresses existed.
        if (!sp.getBoolean("kindsV3", false)) {
            set = set + SyncKinds.FORMS
            sp.edit().putStringSet("kinds", set).putBoolean("kindsV3", true).apply()
        }
        // "Everything syncs": the new tab page and settings are on once for installs from before they synced.
        if (!sp.getBoolean("kindsV2", false)) {
            val v = set + SyncKinds.HOME_PAGE + SyncKinds.SETTINGS
            sp.edit().putStringSet("kinds", v).putBoolean("kindsV2", true).apply()
            return v
        }
        return set
    }
    fun setKind(kind: String, on: Boolean) {
        prefs().edit().putStringSet("kinds", if (on) kinds() + kind else kinds() - kind).putBoolean("kindsV2", true).putBoolean("kindsV3", true).apply()
        if (on) syncSoon(2000)
    }

    fun hasPassphrase(): Boolean = !prefs().getString("pass", null).isNullOrEmpty()

    /** Kept encrypted with the Android Keystore key of the password store (background sync needs it). */
    private fun passphrase(): String? = prefs().getString("pass", null)?.takeIf { it.isNotEmpty() }?.let {
        try { Passwords.unseal(Base64.decode(it, Base64.NO_WRAP)) } catch (e: Exception) { Log.w(TAG, "passphrase unreadable"); null }
    }

    fun setPassphrase(p: String?) {
        val ed = prefs().edit()
        if (p.isNullOrEmpty()) ed.remove("pass") else ed.putString("pass", Base64.encodeToString(Passwords.seal(p), Base64.NO_WRAP))
        // Cards and addresses that the new passphrase cannot open are written again with it.
        ed.putBoolean("formsReseal", !p.isNullOrEmpty()).remove("uploadHash").commit()
        syncSoon(500)
    }

    /** Cards and addresses of other devices that this device's passphrase (or none) cannot open. */
    fun lockedForms(): Int = prefs().getInt("formsLocked", 0)

    fun lastSync(): Long = prefs().getLong("lastSync", 0)
    /** Short status line for the UI ("" = fine). */
    fun error(): String = prefs().getString("error", "") ?: ""
    val busy: Boolean get() = running || queued.get()

    /** Other devices from the last sync (device, name, platform, written, tabs). */
    fun devices(): JSONArray = try { JSONArray(prefs().getString("devices", "[]")) } catch (e: Exception) { JSONArray() }

    /** Other devices' open tabs (from the shadow), by device id. */
    fun remoteTabs(): Map<String, List<Pair<String, String>>> {
        if (!signedIn) return emptyMap()
        val me = device()
        val out = LinkedHashMap<String, MutableList<Pair<String, String>>>()
        for (s in ShadowDb.get(app).tabs()) {
            if (SyncEngine.isMyTab(s.id, me)) continue
            val d = SyncEngine.parse(s.data) as? JSONObject ?: continue
            val url = d.optString("url").ifEmpty { continue }
            out.getOrPut(s.id.substringBefore(':')) { ArrayList() }.add(d.optString("title") to url)
        }
        return out
    }

    /** Web Store extensions of other devices that this profile does not have: id to name. */
    fun extensionOffers(): List<Pair<String, String>> {
        if (!signedIn || SyncKinds.SETTINGS !in kinds()) return emptyList()
        val have = Extensions.list.map { it.storeId }.toSet()
        return ShadowDb.get(app).live(SyncKinds.EXTENSION).filter { it.id !in have && Regex("[a-p]{32}").matches(it.id) }
            .map { it.id to ((SyncEngine.parse(it.data) as? JSONObject)?.optString("name")?.take(80)?.ifBlank { null } ?: it.id) }
    }

    fun addListener(l: () -> Unit) { listeners.add(l) }
    fun removeListener(l: () -> Unit) { listeners.remove(l) }
    internal fun changed() = main.post { listeners.toList().forEach { it() } }

    // ------------------------------------------------------------ account

    /** After the account chooser and a token: links [email] to this profile and syncs. */
    fun signIn(email: String) {
        prefs().edit().putString("account", email).remove("error").remove("uploadHash").remove("lastSync").commit()
        enabled = true
        schedule()
        syncNow()
    }

    /**
     * Unlinks the account. With [deleteDrive], the "Ferrow Sync" folder (every device's file) is deleted
     * from Drive first. [done] gets null or an error, on the main thread.
     */
    fun signOut(deleteDrive: Boolean, done: (String?) -> Unit) {
        io.execute {
            var err: String? = null
            if (deleteDrive) try {
                val drive = drive()
                drive.findFolder()?.let { f -> drive.list(f).forEach { drive.delete(it.id) }; drive.delete(f) }
            } catch (e: Exception) { err = message(e) }
            if (err == null) {
                val email = account()
                prefs().edit().remove("account").remove("lastSync").remove("error").remove("devices").remove("uploadHash").remove("items").remove("formsHave").remove("formsLocked").commit()
                enabled = false
                main.post { main.removeCallbacks(soon); main.removeCallbacks(periodic); firstChange = 0 }
                ShadowDb.get(app).replace(emptyList())
                cacheDir().deleteRecursively()
                AccountPhoto.clear(app)
                cancelJob(app, Profile.slot)
                // Forget the cached access token (the account itself stays on the phone).
                if (testServer(app) == null && email.isNotEmpty()) try {
                    val am = AccountManager.get(app)
                    am.peekAuthToken(Account(email, ACCOUNT_TYPE), SCOPE)?.let { am.invalidateAuthToken(ACCOUNT_TYPE, it) }
                } catch (e: Exception) {}
            }
            changed()
            main.post { done(err) }
        }
    }

    /** Debug builds only: `files/sync_test.json` {"server":"http://10.0.2.2:<port>"} points Drive and tokens at `core/tests/drive_server.py`. */
    fun testServer(ctx: Context): String? {
        if (ctx.applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE == 0) return null
        val f = File(ctx.applicationContext.filesDir, TEST_FILE).takeIf { it.isFile } ?: return null
        return try { JSONObject(f.readText()).optString("server").trimEnd('/').ifEmpty { null } } catch (e: Exception) { null }
    }

    private fun drive(): SyncDrive {
        val test = testServer(app)
        return if (test != null) SyncDrive(TestTokens("$test/token"), "$test/drive/v3", "$test/upload/drive/v3")
        else SyncDrive(AccountTokens(app, account()))
    }

    // ------------------------------------------------------------ when

    /** Counts item applies (settings, new tab page) so open screens know to reload them. */
    @Volatile var itemsApplied = 0
    @Volatile private var quietDepth = 0

    /** Writes from a sync are not local changes. */
    fun <T> quiet(f: () -> T): T { quietDepth++; try { return f() } finally { quietDepth-- } }

    /** A local change (store write, tab change): sync 60 s later, at most 5 min after the first change. */
    fun touch() {
        if (!enabled || !available || quietDepth > 0) return
        main.post {
            val now = System.currentTimeMillis()
            if (firstChange == 0L) firstChange = now
            syncSoon(minOf(DEBOUNCE_MS, maxOf(1000L, firstChange + DEBOUNCE_MAX_MS - now)))
        }
    }

    private val soon = Runnable { firstChange = 0; syncNow() }
    private fun syncSoon(delay: Long) { main.removeCallbacks(soon); main.postDelayed(soon, delay) }

    private val periodic = object : Runnable {
        override fun run() { syncNow(); main.postDelayed(this, FOREGROUND_MS) }
    }

    /** No screen was shown yet since the app started. */
    private var fresh = true

    private fun foreground() {
        if (!enabled) return
        schedule()
        AccountPhoto.refresh(app)
        val age = System.currentTimeMillis() - lastSync()
        val now = fresh || age !in 0..STALE_MS
        fresh = false
        if (now) syncSoon(1500)
        main.removeCallbacks(periodic)
        main.postDelayed(periodic, if (now) FOREGROUND_MS else FOREGROUND_MS - age)
    }

    private fun background() { main.removeCallbacks(periodic) }

    /** Queues a sync (one at a time; a second request while one is queued is dropped). [done] runs on the main thread. */
    fun syncNow(done: ((String?) -> Unit)? = null) {
        if (!available || !signedIn) { done?.invoke("Not signed in"); return }
        if (!queued.compareAndSet(false, true)) { if (done != null) io.execute { main.post { done(error().ifEmpty { null }) } }; return }
        changed()
        io.execute {
            queued.set(false)
            val err = runBlocking()
            main.post { done?.invoke(err) }
        }
    }

    /** One sync on the calling thread (job or [io]); returns null or the error shown to the user. */
    internal fun runBlocking(): String? {
        if (!signedIn) return "Not signed in"
        running = true
        changed()
        val sp = prefs()
        var err: String? = null
        try {
            val me = device()
            val cfg = SyncConfig(me, deviceName(), kinds(), passphrase())
            val shadow = ShadowDb.get(app)
            val r = SyncRun(drive(), AndroidLocal(app, shadow), shadow, FileCache(cacheDir()), cfg)
                .run(System.currentTimeMillis(), sp.getString("uploadHash", null))
            val warn = r.errors.entries.firstOrNull()?.let { (dev, code) ->
                val name = (0 until r.devices.length()).map { r.devices.getJSONObject(it) }.firstOrNull { it.optString("device") == dev }?.optString("name") ?: "another device"
                when (code) {
                    "wrong_passphrase" -> "Passwords from $name use a different sync passphrase"
                    "version" -> "$name uses a newer Ferrow: update Ferrow"
                    else -> "Could not read the data of $name"
                }
            }
            sp.edit().putLong("lastSync", System.currentTimeMillis()).putString("error", warn ?: "")
                .putString("devices", r.devices.toString()).putString("uploadHash", r.uploadHash).apply()
            err = warn
            Log.i(TAG, "synced: applied ${r.applied}, uploaded ${r.uploaded}, devices ${r.devices.length()}")
        } catch (e: Exception) {
            Log.w(TAG, "sync failed", e)
            err = message(e)
            sp.edit().putString("error", err).apply()
        } finally {
            running = false
            changed()
        }
        return err
    }

    private fun message(e: Exception): String = when (e) {
        is SyncAuthException -> "Sign in again: Google needs your OK"
        is DriveException -> if (e.status == 0) "No connection" else if (e.status == 403) "Google Drive refused access (${e.status})" else "Google Drive error ${e.status}"
        is IOException -> "No connection"
        else -> e.message ?: e.toString()
    }

    private fun cacheDir() = File(Profile.files(app), "sync")

    // ------------------------------------------------------------ job

    private fun schedule() {
        val js = app.getSystemService(JobScheduler::class.java) ?: return
        val id = JOB_BASE + Profile.slot
        if (js.getPendingJob(id) != null) return
        val info = JobInfo.Builder(id, ComponentName(app, Profile.cls(SyncJob::class.java)))
            .setPeriodic(PERIOD_MS)
            .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
            .setPersisted(true)
            .build()
        try { js.schedule(info) } catch (e: Exception) { Log.w(TAG, "job", e) }
    }

    /** Cancels profile [slot]'s periodic job (sign out, profile deleted). */
    fun cancelJob(ctx: Context, slot: Int) {
        ctx.getSystemService(JobScheduler::class.java)?.cancel(JOB_BASE + slot)
    }

    internal fun runJob(done: () -> Unit) {
        if (!available || !signedIn) { done(); return }
        io.execute { try { runBlocking() } finally { done() } }
    }
}

/** Periodic sync job; one copy per profile process (`SyncJobP1`..`P4`), started through `Profile.cls`. */
open class SyncJob : JobService() {
    override fun onStartJob(params: JobParameters): Boolean {
        if (!Sync.available) return false
        Sync.runJob { jobFinished(params, false) }
        return true
    }

    override fun onStopJob(params: JobParameters) = false
}

class SyncJobP1 : SyncJob()
class SyncJobP2 : SyncJob()
class SyncJobP3 : SyncJob()
class SyncJobP4 : SyncJob()

/** Google access tokens from AccountManager (no Play Services library). Blocks: never on the main thread. */
class AccountTokens(private val ctx: Context, private val email: String) : SyncTokens {
    override fun get(): String {
        if (email.isEmpty()) throw SyncAuthException("not signed in")
        val am = AccountManager.get(ctx)
        val b = try {
            am.getAuthToken(Account(email, Sync.ACCOUNT_TYPE), Sync.SCOPE, null, false, null, null).getResult(60, TimeUnit.SECONDS)
        } catch (e: OperationCanceledException) { throw SyncAuthException("cancelled")
        } catch (e: AuthenticatorException) { throw SyncAuthException(e.message ?: "authenticator")
        } catch (e: IOException) { throw DriveException(0, e.message ?: "network")
        } catch (e: Exception) { throw SyncAuthException(e.message ?: "account") }
        b.getString(AccountManager.KEY_AUTHTOKEN)?.let { return it }
        throw SyncAuthException(if (b.containsKey(AccountManager.KEY_INTENT)) "consent needed" else "no token")
    }

    override fun invalidate(token: String) { AccountManager.get(ctx).invalidateAuthToken(Sync.ACCOUNT_TYPE, token) }
}

/** Shadow of the last synced record set, `sync.db` (own file per profile; never in ferrow.db). */
class ShadowDb private constructor(ctx: Context, name: String) : SQLiteOpenHelper(ctx, name, null, 1), SyncShadowStore {
    override fun onCreate(db: SQLiteDatabase) {
        db.execSQL("CREATE TABLE shadow(k TEXT PRIMARY KEY, kind TEXT NOT NULL, id TEXT NOT NULL, updated INTEGER, deleted INTEGER, data TEXT, lid TEXT, fp TEXT)")
        db.execSQL("CREATE INDEX shadow_kind ON shadow(kind)")
    }

    override fun onUpgrade(db: SQLiteDatabase, old: Int, new: Int) {}

    override fun onOpen(db: SQLiteDatabase) {
        // Notes from other devices: sync id -> local note id. Survives sign-out and the Notes switch
        // (the shadow does not), so a note never comes back as a second copy; only Profile.wipe drops it.
        if (!db.isReadOnly) db.execSQL("CREATE TABLE IF NOT EXISTS noteids(sid TEXT PRIMARY KEY, lid TEXT NOT NULL)")
    }

    /** Sync id -> local note id of notes that came from other devices. */
    fun noteIds(): Map<String, String> {
        val out = HashMap<String, String>()
        writableDatabase.rawQuery("SELECT sid,lid FROM noteids", null).use { c -> while (c.moveToNext()) out[c.getString(0)] = c.getString(1) }
        return out
    }

    fun setNoteId(sid: String, lid: String?) {
        if (lid == null) writableDatabase.delete("noteids", "sid=?", arrayOf(sid))
        else writableDatabase.insertWithOnConflict("noteids", null, ContentValues().apply { put("sid", sid); put("lid", lid) }, SQLiteDatabase.CONFLICT_REPLACE)
    }

    private fun rows(sql: String, args: Array<String>?): List<SyncShadow> {
        val out = ArrayList<SyncShadow>()
        readableDatabase.rawQuery(sql, args).use { c ->
            while (c.moveToNext()) out.add(SyncShadow(c.getString(0), c.getString(1), c.getLong(2), c.getInt(3) != 0, c.getString(4) ?: "", c.getString(5) ?: "", c.getString(6) ?: ""))
        }
        return out
    }

    override fun load(): Map<String, SyncShadow> = rows("SELECT kind,id,updated,deleted,data,lid,fp FROM shadow", null).associateBy { it.key }

    /** Live rows of [kind]. */
    fun live(kind: String): List<SyncShadow> = rows("SELECT kind,id,updated,deleted,data,lid,fp FROM shadow WHERE kind=? AND deleted=0 ORDER BY id", arrayOf(kind))

    fun tabs(): List<SyncShadow> = rows("SELECT kind,id,updated,deleted,data,lid,fp FROM shadow WHERE kind='tab' AND deleted=0 ORDER BY id", null)

    override fun replace(rows: Collection<SyncShadow>) {
        val db = writableDatabase
        db.beginTransaction()
        try {
            db.delete("shadow", null, null)
            val st = db.compileStatement("INSERT OR REPLACE INTO shadow(k,kind,id,updated,deleted,data,lid,fp) VALUES(?,?,?,?,?,?,?,?)")
            for (r in rows) {
                st.clearBindings()
                st.bindString(1, r.key); st.bindString(2, r.kind); st.bindString(3, r.id); st.bindLong(4, r.updated)
                st.bindLong(5, if (r.deleted) 1 else 0); st.bindString(6, r.data); st.bindString(7, r.lid); st.bindString(8, r.fp)
                st.executeInsert()
            }
            db.setTransactionSuccessful()
        } finally { db.endTransaction() }
    }

    companion object {
        @Volatile private var instance: ShadowDb? = null
        fun get(ctx: Context): ShadowDb = instance ?: synchronized(this) { instance ?: ShadowDb(ctx.applicationContext, Profile.name("sync.db")).also { instance = it } }
    }
}

/** Downloaded sync files of other devices, `files/[p<n>/]sync/<drive id>` + md5 next to it. */
class FileCache(private val dir: File) : SyncCache {
    override fun get(id: String, md5: String?): ByteArray? {
        if (md5 == null) return null
        val f = File(dir, safe(id))
        val m = File(dir, safe(id) + ".md5")
        return if (f.isFile && m.isFile && m.readText() == md5) f.readBytes() else null
    }

    override fun put(id: String, md5: String?, bytes: ByteArray) {
        if (md5 == null) return
        dir.mkdirs()
        File(dir, safe(id)).writeBytes(bytes)
        File(dir, safe(id) + ".md5").writeText(md5)
    }

    override fun retain(ids: Set<String>) {
        val keep = ids.map { safe(it) }.toSet()
        dir.listFiles()?.forEach { if (it.name.removeSuffix(".md5") !in keep) it.delete() }
    }

    private fun safe(id: String) = id.replace(Regex("[^A-Za-z0-9_-]"), "_")
}

/** This profile's stores as sync items, and applying merged records back without new change signals. */
class AndroidLocal(private val ctx: Context, private val shadow: ShadowDb) : SyncLocal {
    private val store = Store.get(ctx)
    private val itemStores = AndroidItems(ctx)

    override fun itemsOf(kinds: List<String>) = itemStores.itemsOf(kinds)
    override fun applyItems(records: List<SyncRecord>, home: JSONObject?) = itemStores.applyItems(records, home)
    override fun picture() = itemStores.picture()
    override fun pictureIn(bytes: ByteArray) = itemStores.pictureIn(bytes)
    override fun itemState() = itemStores.state()
    override fun saveItemState(s: String) = itemStores.saveState(s)

    override fun sealed(): JSONObject {
        val sp = Sync.prefs(ctx)
        val (rows, unreadable) = Forms.get(ctx).forSync()
        // A row the Keystore key cannot open is not a deleted one.
        val have = (sp.getStringSet("formsHave", null) ?: emptySet()) - unreadable
        return JSONObject().put("local", JSONArray(rows.map { it.json() })).put("have", JSONArray(have)).put("reseal", sp.getBoolean("formsReseal", false))
    }

    override fun applySealed(settled: JSONObject, before: JSONArray) {
        val old = (0 until before.length()).associate { i -> Forms.Form.of(before.getJSONObject(i)).let { it.key to it } }
        val store = Forms.get(ctx)
        val now = store.forSync().first.associateBy { it.key }
        fun free(key: String) = now[key].let { it == null || it == old[key] }
        val put = settled.getJSONArray("put"); val del = settled.getJSONArray("delete")
        for (i in 0 until put.length()) Forms.Form.of(put.getJSONObject(i)).let { if (free(it.key) && !(it.key in old && it.key !in now)) store.putSync(it) }
        for (i in 0 until del.length()) del.getJSONObject(i).let { if (free("${it.getString("kind")}\n${it.getString("id")}")) store.deleteSync(it.getString("kind"), it.getString("id")) }
        val have = settled.getJSONArray("have")
        Sync.prefs(ctx).edit().putStringSet("formsHave", (0 until have.length()).map { have.getString(it) }.toSet())
            .putInt("formsLocked", settled.optInt("locked")).putBoolean("formsReseal", false).commit()
    }

    override fun items(kinds: Set<String>, me: String, pwKey: ByteArray?, historySince: Long): List<SyncItem> {
        val out = ArrayList<SyncItem>()
        if (SyncKinds.BOOKMARK in kinds) for (b in store.allBookmarks())
            out.add(SyncItem(SyncKinds.BOOKMARK, b.url, b.url, JSONObject().put("url", b.url).put("title", b.title).put("created", b.time), b.time, 0))
        if (SyncKinds.HISTORY in kinds) for (h in store.historyForSync(historySince))
            out.add(SyncItem(SyncKinds.HISTORY, h.url, h.url, JSONObject().put("url", h.url).put("title", h.title).put("visits", h.visits).put("last", h.last), h.last, h.last))
        if (SyncKinds.NOTE in kinds) {
            val ids = shadow.noteIds().entries.associate { (sid, lid) -> lid to sid }
            for (n in Notes.read(ctx) ?: throw java.io.IOException("The notes file is damaged")) {
                val lid = n.id.toString()
                out.add(SyncItem(SyncKinds.NOTE, ids[lid] ?: "$me-$lid", lid,
                    JSONObject().put("text", n.text).put("url", n.url).put("title", n.title).put("time", n.time), n.time, n.time))
            }
        }
        if (SyncKinds.PASSWORD in kinds && pwKey != null) for (l in Passwords.get(ctx).forSync()) {
            val f = JSONObject().put("origin", l.origin).put("username", l.username).put("password", l.password).put("created", l.created).put("changed", l.changed)
            out.add(SyncItem(SyncKinds.PASSWORD, SyncIds.passwordId(pwKey, l.origin, l.username), "${l.origin}\n${l.username}", f, l.changed, l.changed, SyncIds.fp(pwKey, f)))
        }
        if (SyncKinds.TAB in kinds) {
            val raw = ctx.getSharedPreferences(Profile.name("ferrow"), Context.MODE_PRIVATE).getString("session", null)
            try {
                val a = JSONArray(raw ?: "[]")
                for (i in 0 until a.length()) {
                    val o = a.getJSONObject(i)
                    val url = o.optString("url")
                    if (!url.startsWith("http://") && !url.startsWith("https://")) continue
                    val id = o.optLong("id", 0).takeIf { it != 0L } ?: continue
                    out.add(SyncItem(SyncKinds.TAB, "$me:$id", id.toString(), JSONObject().put("url", url).put("title", o.optString("title")), 0, 0))
                }
            } catch (e: Exception) { /* no session yet */ }
        }
        return out
    }

    override fun apply(records: List<SyncRecord>, pwKey: ByteArray?): Map<String, String> {
        val lids = HashMap<String, String>()
        val putB = ArrayList<Store.Entry>(); val delB = ArrayList<String>()
        val putH = ArrayList<Store.Visit>(); val delH = ArrayList<String>()
        val notes = records.filter { it.kind == SyncKinds.NOTE }
        val pws = records.filter { it.kind == SyncKinds.PASSWORD }
        for (r in records) {
            val d = r.data as? JSONObject
            when (r.kind) {
                SyncKinds.BOOKMARK -> if (r.deleted) delB.add(r.id) else {
                    val url = d?.optString("url")?.ifEmpty { null } ?: r.id
                    putB.add(Store.Entry(url, d?.optString("title") ?: "", d?.optLong("created", r.updated) ?: r.updated, true)); lids[r.key] = url
                }
                SyncKinds.HISTORY -> if (r.deleted) delH.add(r.id) else {
                    val url = d?.optString("url")?.ifEmpty { null } ?: r.id
                    putH.add(Store.Visit(url, d?.optString("title") ?: "", d?.optInt("visits", 1) ?: 1, d?.optLong("last", r.updated) ?: r.updated)); lids[r.key] = url
                }
            }
        }
        if (putB.isNotEmpty() || delB.isNotEmpty() || putH.isNotEmpty() || delH.isNotEmpty()) store.applySync(putB, delB, putH, delH)
        if (notes.isNotEmpty()) applyNotes(notes, lids)
        if (pws.isNotEmpty() && pwKey != null) applyPasswords(pws, pwKey, lids)
        return lids
    }

    private fun applyNotes(recs: List<SyncRecord>, lids: MutableMap<String, String>) {
        val byId = shadow.noteIds()
        val list = Notes.list(ctx).toMutableList()
        val me = Sync.device()
        for (r in recs) {
            val lid = byId[r.id]?.toLongOrNull() ?: r.id.removePrefix("$me-").takeIf { r.id.startsWith("$me-") }?.toLongOrNull()
            if (r.deleted) {
                if (lid != null) list.removeAll { it.id == lid }
                shadow.setNoteId(r.id, null)
                continue
            }
            val d = r.data as? JSONObject ?: JSONObject()
            val id = lid ?: newNoteId(r.id, list)
            val n = Notes.Note(id, d.optString("text"), d.optString("url"), d.optString("title"), d.optLong("time", r.updated))
            val i = list.indexOfFirst { it.id == id }
            if (i >= 0) list[i] = n else list.add(n)
            lids[r.key] = id.toString()
            if (!r.id.startsWith("$me-")) shadow.setNoteId(r.id, id.toString())
        }
        Notes.write(ctx, list.sortedByDescending { it.time }, touch = false)
    }

    /** Local id for a note from another device: from its sync id, never one in use. */
    private fun newNoteId(sid: String, list: List<Notes.Note>): Long {
        val h = MessageDigest.getInstance("SHA-256").digest(sid.toByteArray())
        var id = (0 until 6).fold(0L) { a, i -> (a shl 8) or (h[i].toLong() and 0xFF) }
        while (list.any { it.id == id }) id++
        return id
    }

    private fun applyPasswords(recs: List<SyncRecord>, key: ByteArray, lids: MutableMap<String, String>) {
        val pw = Passwords.get(ctx)
        val byId = pw.forSync().associateBy { SyncIds.passwordId(key, it.origin, it.username) }
        for (r in recs) {
            if (r.deleted) { byId[r.id]?.let { pw.deleteLogin(it.origin, it.username) }; continue }
            val d = r.data as? JSONObject ?: continue
            val origin = Passwords.origin(d.optString("origin")) ?: continue
            val user = d.optString("username")
            val pass = d.optString("password").ifEmpty { continue }
            pw.putSync(origin, user, pass, d.optLong("created", r.updated), d.optLong("changed", r.updated))
            lids[r.key] = "$origin\n$user"
        }
    }
}
