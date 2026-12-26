package com.erdevirlabs.ferrow

import android.app.ActivityManager
import android.app.Application
import android.content.Context
import android.content.Intent
import android.database.sqlite.SQLiteDatabase
import android.os.Build
import android.webkit.WebView
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

/**
 * Browser profiles (like Chrome's people). Android System WebView allows one data directory per
 * process, so a profile is a fixed process slot: slot 0 is the default profile (main process, the
 * file names Ferrow always used), slots 1..[MAX] run in processes ":p1"..":p4" with
 * `WebView.setDataDirectorySuffix("p<n>")` and their own task in recents.
 *
 * Every per-profile store picks its file through this object: databases and SharedPreferences get
 * the prefix `p<n>_`, files go to `files/p<n>` (default: `files`). Global (never per profile):
 * downloads (`files/dl`, prefs `downloads`), filter lists (`files/lists`), the registry
 * `files/profiles.json`. The incognito process resolves to the default names (it writes nothing).
 */
object Profile {
    const val MAX = 4

    /** Profiles need WebView.setDataDirectorySuffix (Android 9). */
    val supported: Boolean get() = Build.VERSION.SDK_INT >= 28

    /** Process name suffix after ':' ("" in the main process). */
    private val processSuffix: String by lazy {
        val name = if (Build.VERSION.SDK_INT >= 28) Application.getProcessName()
            else try { File("/proc/self/cmdline").readText().trim('\u0000', ' ', '\n') } catch (e: Exception) { "" }
        name.substringAfter(':', "")
    }

    /** This process's slot: 0 = default profile (also the incognito process), 1..4 = ":p1"..":p4". */
    val slot: Int by lazy { Regex("p([1-9])").matchEntire(processSuffix)?.groupValues?.get(1)?.toInt()?.takeIf { it <= MAX } ?: 0 }

    val isDefault: Boolean get() = slot == 0

    /** True in the incognito process. */
    val incognitoProcess: Boolean get() = processSuffix == "incognito"

    /** Database or SharedPreferences name of [base] for [s]. */
    fun name(base: String, s: Int = slot) = if (s == 0) base else "p${s}_$base"

    /** Folder for the profile's own files (tabs, notes, extensions). */
    fun files(ctx: Context, s: Int = slot): File = if (s == 0) ctx.filesDir else File(ctx.filesDir, "p$s").apply { mkdirs() }

    /** The class to start for [base] in this profile (per-slot subclasses live in this process). */
    @Suppress("UNCHECKED_CAST")
    fun <T> cls(base: Class<T>, s: Int = slot): Class<out T> =
        if (s == 0) base else try { Class.forName(base.name + "P" + s) as Class<out T> } catch (e: ClassNotFoundException) { base }

    /** Browser window of slot [s]. */
    fun browser(s: Int): Class<out MainActivity> = cls(MainActivity::class.java, s)

    /** Before any WebView of a profile process exists (Application.onCreate). */
    fun prepare() {
        if (slot != 0 && supported) WebView.setDataDirectorySuffix("p$slot")
    }

    /** Opens profile [s]: its task comes to the front when it is running, else it starts in a new task. */
    fun open(ctx: Context, s: Int, signIn: Boolean = false, switch: Boolean = false) {
        ctx.startActivity(Intent(ctx, browser(s)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK).putExtra(SyncActivity.EXTRA_SIGNIN, signIn)
            .putExtra(SyncActivity.EXTRA_SWITCH, switch).putExtra(EXTRA_FROM, android.app.PendingIntent.getBroadcast(ctx, 0,
                Intent("ferrow.none").setPackage(ctx.packageName), android.app.PendingIntent.FLAG_IMMUTABLE)))
    }

    private const val EXTRA_FROM = "ferrow.from"

    /** [i] was sent by Ferrow itself (any of its processes): only Ferrow can hand over a PendingIntent Ferrow created. */
    fun own(ctx: Context, i: Intent): Boolean = try {
        @Suppress("DEPRECATION") (i.getParcelableExtra(EXTRA_FROM) as? android.app.PendingIntent)?.creatorPackage == ctx.packageName
    } catch (e: Exception) { false }

    /**
     * Google sign-in for profile [s]: the sync screen of the current profile, or the other profile's window,
     * which opens its own. [switch] shows the account picker although an account is linked already.
     */
    fun linkAccount(ctx: Context, s: Int = slot, switch: Boolean = false) {
        if (s == slot) ctx.startActivity(Intent(ctx, cls(SyncActivity::class.java)).putExtra(SyncActivity.EXTRA_SIGNIN, true)
            .putExtra(SyncActivity.EXTRA_SWITCH, switch))
        else open(ctx, s, signIn = true, switch = switch)
    }

    /** Recents entry of a profile window: "Ferrow · <name>" in the profile's colour. */
    fun label(act: android.app.Activity) {
        if (Build.VERSION.SDK_INT < 28 || isDefault) return
        val info = Profiles.get(act, slot) ?: return
        val color = Palette.ACCENTS[info.color] ?: Palette.ACCENTS.getValue("sky")
        @Suppress("DEPRECATION")
        act.setTaskDescription(ActivityManager.TaskDescription("Ferrow · ${info.name}", R.mipmap.ic_launcher, color))
    }

    fun processName(ctx: Context, s: Int) = if (s == 0) ctx.packageName else "${ctx.packageName}:p$s"

    fun running(ctx: Context, s: Int): Boolean {
        val am = ctx.getSystemService(ActivityManager::class.java) ?: return false
        return am.runningAppProcesses?.any { it.processName == processName(ctx, s) } == true
    }

    /** Ends profile [s]: removes its tasks from recents and kills its process. Never call for this process. */
    fun stop(ctx: Context, s: Int) {
        if (s == 0 || s == slot) return
        val am = ctx.getSystemService(ActivityManager::class.java) ?: return
        val cls = browser(s).name
        try {
            am.appTasks.forEach { t ->
                val info = try { t.taskInfo } catch (e: Exception) { null }
                val base = info?.baseIntent?.component?.className
                if (base == cls) t.finishAndRemoveTask()
            }
        } catch (e: Exception) { /* the process kill below is what matters */ }
        am.runningAppProcesses?.filter { it.processName == processName(ctx, s) }?.forEach { android.os.Process.killProcess(it.pid) }
        // Wait until it is gone so its files are no longer open (at most 2 s).
        repeat(20) { if (!running(ctx, s)) return; Thread.sleep(100) }
    }

    /** Deletes everything profile [s] stored: databases, settings, files, WebView cookies, storage and cache. */
    fun wipe(ctx: Context, s: Int) {
        if (s == 0) return
        val app = ctx.applicationContext
        Sync.cancelJob(app, s)
        for (db in listOf("ferrow.db", "passwords.db", "forms.db", "sync.db")) app.deleteDatabase(name(db, s))
        for (sp in listOf("ferrow", "stats", "sync", "siteperms")) {
            if (Build.VERSION.SDK_INT >= 24) app.deleteSharedPreferences(name(sp, s))
            File(app.dataDir, "shared_prefs/${name(sp, s)}.xml").delete()
        }
        File(app.filesDir, "p$s").deleteRecursively()
        // WebView with a suffix: <data>/app_webview_p<n> (+ other app_*_p<n>), no_backup/.webview_p<n>, <cache>/WebView/p<n>.
        val tag = "_p$s"
        app.dataDir.listFiles()?.filter { it.isDirectory && it.name.startsWith("app_") && it.name.endsWith(tag) }?.forEach { it.deleteRecursively() }
        File(app.noBackupFilesDir, ".webview$tag").deleteRecursively()
        for (root in listOf(app.cacheDir, File(app.cacheDir, "WebView"))) {
            root.listFiles()?.filter { it.isDirectory && (it.name == "p$s" || it.name.endsWith(tag)) }?.forEach { it.deleteRecursively() }
        }
    }
}

/** Application: points WebView of a profile process at its own data directory before anything else runs. */
class FerrowApp : Application() {
    override fun onCreate() {
        super.onCreate()
        Profile.prepare()
        registerActivityLifecycleCallbacks(Notice.watcher)
        Sync.init(this)
    }
}

/** The profile list `files/profiles.json` (main files folder), read fresh every time: several processes write it. */
object Profiles {
    data class Info(val slot: Int, val name: String, val color: String, val created: Long)

    private fun file(ctx: Context) = File(ctx.applicationContext.filesDir, "profiles.json")
    private val lock = Any()

    /** Default profile first, then the others by slot. */
    fun list(ctx: Context): List<Info> = synchronized(lock) {
        val out = ArrayList<Info>()
        try {
            val a = JSONArray(file(ctx).takeIf { it.isFile }?.readText() ?: "[]")
            for (i in 0 until a.length()) {
                val o = a.getJSONObject(i)
                val s = o.optInt("slot", -1)
                if (s !in 0..Profile.MAX || out.any { it.slot == s }) continue
                out.add(Info(s, o.optString("name").ifBlank { if (s == 0) "Default" else "Profile $s" }, o.optString("color", "sky"), o.optLong("created")))
            }
        } catch (e: Exception) { /* start over with the default */ }
        if (out.none { it.slot == 0 }) out.add(Info(0, "Default", "sky", 0))
        out.sortedBy { it.slot }
    }

    fun get(ctx: Context, s: Int): Info? = list(ctx).firstOrNull { it.slot == s }

    private fun write(ctx: Context, list: List<Info>) = synchronized(lock) {
        val a = JSONArray()
        list.sortedBy { it.slot }.forEach { a.put(JSONObject().put("slot", it.slot).put("name", it.name).put("color", it.color).put("created", it.created)) }
        val f = file(ctx)
        val tmp = File(f.path + ".tmp")
        tmp.writeText(a.toString())
        if (!tmp.renameTo(f)) { f.delete(); tmp.renameTo(f) }
    }

    /** A new profile in the first free slot, or null when all [Profile.MAX] are used. Its accent = its colour. */
    fun add(ctx: Context, name: String, color: String): Info? {
        val now = list(ctx)
        val s = (1..Profile.MAX).firstOrNull { n -> now.none { it.slot == n } } ?: return null
        // Leftovers of an earlier profile in this slot (a delete that did not finish) must not leak in.
        Profile.stop(ctx, s)
        Profile.wipe(ctx, s)
        val info = Info(s, name, color, System.currentTimeMillis())
        write(ctx, now + info)
        ctx.getSharedPreferences(Profile.name("ferrow", s), Context.MODE_PRIVATE).edit().putString("accent", color).commit()
        return info
    }

    fun rename(ctx: Context, s: Int, name: String, color: String) {
        write(ctx, list(ctx).map { if (it.slot == s) it.copy(name = name, color = color) else it })
    }

    /** Ends the profile's process, deletes all its data and removes it from the list. Not for the default or the current profile. */
    fun delete(ctx: Context, s: Int) {
        if (s == 0 || s == Profile.slot) return
        Profile.stop(ctx, s)
        Profile.wipe(ctx, s)
        write(ctx, list(ctx).filter { it.slot != s })
    }

    /** What "Copy data from another profile" can bring over. */
    enum class Kind(val label: String) { BOOKMARKS("Bookmarks"), HISTORY("History"), PASSWORDS("Passwords"), NOTES("Notes"), SETTINGS("Settings"), SCRIPTS("User scripts") }

    /** Settings that belong to one profile and are never copied (accent = the profile's colour). */
    private val LOCAL_KEYS = setOf("accent", "session", "active", "tabs", "lastUpdateCheck", "laterUpdate", "laterUpdateAt", "engineCheckAt", "engineLatest", "engineSeen", "defaultAsked", "gestureTipShown")

    /**
     * Merges the chosen kinds of profile [from] into this process's profile. Source files are read
     * directly (its process may be running: SQLite locks across processes). Bookmarks and history are
     * deduplicated by URL (history keeps the larger count and the newer time), passwords by origin +
     * username (the newer change wins), notes by id. Blocks: call off the main thread. Returns a summary.
     */
    fun copy(ctx: Context, from: Int, kinds: Set<Kind>): String {
        val app = ctx.applicationContext
        if (from == Profile.slot) return "Nothing to copy"
        val done = ArrayList<String>()
        val dbExists = { base: String -> app.getDatabasePath(Profile.name(base, from)).isFile }
        if ((Kind.BOOKMARKS in kinds || Kind.HISTORY in kinds) && dbExists("ferrow.db")) {
            val src = Store.open(app, from)
            try {
                val dst = Store.get(app)
                if (Kind.BOOKMARKS in kinds) done.add("${dst.addBookmarks(src.allBookmarks())} bookmarks")
                if (Kind.HISTORY in kinds) {
                    val rows = ArrayList<Store.Visit>()
                    src.forEachHistory { rows.add(it) }
                    dst.addHistory(rows)
                    done.add("${rows.size} history entries")
                }
            } finally { src.close() }
        }
        if (Kind.PASSWORDS in kinds && dbExists("passwords.db")) {
            val src = Passwords.open(app, from)
            try { done.add("${Passwords.get(app).mergeRaw(src.raw())} passwords") } finally { src.close() }
        }
        if (Kind.NOTES in kinds) {
            val mine = Notes.list(app)
            val ids = mine.associateBy { it.id }
            val theirs = Notes.list(app, from)
            val merged = (mine.filter { m -> theirs.none { it.id == m.id && it.time > m.time } } +
                theirs.filter { t -> ids[t.id]?.let { t.time > it.time } ?: true }).sortedByDescending { it.time }
            Notes.write(app, merged)
            done.add("${merged.size - mine.size} notes")
        }
        if (Kind.SETTINGS in kinds) {
            @Suppress("DEPRECATION")
            val src = app.getSharedPreferences(Profile.name("ferrow", from), Context.MODE_MULTI_PROCESS).all
            val ed = app.getSharedPreferences(Profile.name("ferrow"), Context.MODE_PRIVATE).edit()
            var n = 0
            for ((k, v) in src) {
                if (k in LOCAL_KEYS) continue
                n++
                @Suppress("UNCHECKED_CAST")
                when (v) {
                    is String -> ed.putString(k, v); is Boolean -> ed.putBoolean(k, v); is Int -> ed.putInt(k, v)
                    is Long -> ed.putLong(k, v); is Float -> ed.putFloat(k, v); is Set<*> -> ed.putStringSet(k, v as Set<String>)
                    else -> n--
                }
            }
            ed.commit()
            done.add("$n settings")
        }
        if (Kind.SCRIPTS in kinds) {
            val srcRoot = File(Profile.files(app, from), "extensions")
            val dstRoot = File(Profile.files(app), "extensions").apply { mkdirs() }
            var n = 0
            srcRoot.listFiles()?.filter { it.isDirectory && File(it, "meta.json").isFile }?.forEach { d ->
                val t = File(dstRoot, d.name)
                if (!t.exists() && d.copyRecursively(t, overwrite = false)) n++
            }
            Extensions.load(app)
            done.add("$n user scripts")
        }
        return if (done.isEmpty()) "Nothing to copy" else "Copied " + done.joinToString(", ")
    }
}

// Per-slot copies of the activities that touch profile data. Each runs in its profile's process
// (AndroidManifest.xml); Profile.cls picks the one for this process. Downloads stay in the main process.
class MainActivityP1 : MainActivity()
class MainActivityP2 : MainActivity()
class MainActivityP3 : MainActivity()
class MainActivityP4 : MainActivity()
class SettingsActivityP1 : SettingsActivity()
class SettingsActivityP2 : SettingsActivity()
class SettingsActivityP3 : SettingsActivity()
class SettingsActivityP4 : SettingsActivity()
class LibraryActivityP1 : LibraryActivity()
class LibraryActivityP2 : LibraryActivity()
class LibraryActivityP3 : LibraryActivity()
class LibraryActivityP4 : LibraryActivity()
class ExtensionsActivityP1 : ExtensionsActivity()
class ExtensionsActivityP2 : ExtensionsActivity()
class ExtensionsActivityP3 : ExtensionsActivity()
class ExtensionsActivityP4 : ExtensionsActivity()
class PasswordsActivityP1 : PasswordsActivity()
class PasswordsActivityP2 : PasswordsActivity()
class PasswordsActivityP3 : PasswordsActivity()
class PasswordsActivityP4 : PasswordsActivity()
class ImportExportActivityP1 : ImportExportActivity()
class ImportExportActivityP2 : ImportExportActivity()
class ImportExportActivityP3 : ImportExportActivity()
class ImportExportActivityP4 : ImportExportActivity()
class PlayerActivityP1 : PlayerActivity()
class PlayerActivityP2 : PlayerActivity()
class PlayerActivityP3 : PlayerActivity()
class PlayerActivityP4 : PlayerActivity()
class PdfActivityP1 : PdfActivity()
class PdfActivityP2 : PdfActivity()
class PdfActivityP3 : PdfActivity()
class PdfActivityP4 : PdfActivity()
class SyncActivityP1 : SyncActivity()
class SyncActivityP2 : SyncActivity()
class SyncActivityP3 : SyncActivity()
class SyncActivityP4 : SyncActivity()
