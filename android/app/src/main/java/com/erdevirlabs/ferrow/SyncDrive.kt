package com.erdevirlabs.ferrow

import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.ProtocolException
import java.net.URL
import java.net.URLEncoder
import java.security.SecureRandom

/** Access tokens for Drive calls. [get] blocks (never call it on the main thread). */
interface SyncTokens {
    /** A valid access token; throws [SyncAuthException] when the user must sign in again. */
    fun get(): String
    /** Drops a token Drive refused (401) so the next [get] fetches a new one. */
    fun invalidate(token: String)
}

/** The account link needs the user (consent screen, account removed, revoked access). */
class SyncAuthException(msg: String) : Exception(msg)

/** A Drive call failed: [status] = HTTP status, 0 = no connection. */
class DriveException(val status: Int, msg: String) : IOException(msg)

/**
 * Google Drive v3 client for the sync folder, the same calls as `core/src/drive.rs` (`DriveClient`):
 * one visible folder [FOLDER] in My Drive (scope drive.file), one file per device `ferrow-<device>.sync`.
 * Plain JVM (HttpURLConnection + org.json), so it also runs in unit tests against `core/tests/drive_server.py`.
 * Every call blocks. One retry with a new token after a 401.
 */
class SyncDrive(private val tokens: SyncTokens, api: String = API, upload: String = UPLOAD) {
    data class File(val id: String, val name: String, val modified: String, val md5: String?, val size: Long)

    private val api = api.trimEnd('/')
    private val upload = upload.trimEnd('/')

    /** Id of the oldest folder named [name] that is not trashed, or null. */
    fun findFolder(name: String = FOLDER): String? =
        query("mimeType='$FOLDER_MIME' and name='${quote(name)}' and trashed=false", "createdTime").firstOrNull()?.id

    /** Id of the folder [name] (the oldest when there are several), created in My Drive when missing. */
    fun findOrCreateFolder(name: String = FOLDER): String {
        findFolder(name)?.let { return it }
        val meta = JSONObject().put("name", name).put("mimeType", FOLDER_MIME).toString().toByteArray()
        val v = JSONObject(String(call("POST", "$api/files?fields=id", "application/json; charset=UTF-8", meta)))
        return v.optString("id").ifEmpty { throw DriveException(200, "no folder id") }
    }

    /** Files in [folder] that are not trashed (all pages). */
    fun list(folder: String): List<File> = query("'${quote(folder)}' in parents and trashed=false", null)

    fun download(id: String): ByteArray = call("GET", "$api/files/${enc(id)}?alt=media", null, null)

    /** New file [name] in [folder] (multipart upload). */
    fun create(folder: String, name: String, bytes: ByteArray): File {
        val boundary = "ferrow-" + ByteArray(9).also { SecureRandom().nextBytes(it) }.joinToString("") { "%02x".format(it) }
        val meta = JSONObject().put("name", name).put("parents", org.json.JSONArray().put(folder)).put("mimeType", "application/octet-stream").toString()
        val b = ByteArrayOutputStream(bytes.size + meta.length + 256)
        b.write("--$boundary\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n$meta\r\n--$boundary\r\nContent-Type: application/octet-stream\r\n\r\n".toByteArray())
        b.write(bytes)
        b.write("\r\n--$boundary--\r\n".toByteArray())
        return file(call("POST", "$upload/files?uploadType=multipart&fields=$FILE_FIELDS", "multipart/related; boundary=$boundary", b.toByteArray()))
    }

    /** Replaces a file's content (media upload). */
    fun update(id: String, bytes: ByteArray): File =
        file(call("PATCH", "$upload/files/${enc(id)}?uploadType=media&fields=$FILE_FIELDS", "application/octet-stream", bytes))

    /** Writes `ferrow-<device>.sync`: updates it when it is in [files] (from [list]), otherwise creates it. */
    fun putDeviceFile(folder: String, files: List<File>, device: String, bytes: ByteArray): File {
        val name = fileName(device)
        val f = files.firstOrNull { it.name == name }
        return if (f != null) update(f.id, bytes) else create(folder, name, bytes)
    }

    /** Deletes a file or folder for good (a folder with its files). */
    fun delete(id: String) { call("DELETE", "$api/files/${enc(id)}", null, null) }

    private fun file(body: ByteArray): File = parseFile(JSONObject(String(body))) ?: throw DriveException(200, "no file id")

    private fun parseFile(o: JSONObject): File? {
        val id = o.optString("id").ifEmpty { return null }
        return File(id, o.optString("name"), o.optString("modifiedTime"), o.optString("md5Checksum").ifEmpty { null }, o.optString("size").toLongOrNull() ?: -1)
    }

    private fun query(q: String, order: String?): List<File> {
        val out = ArrayList<File>()
        var page: String? = null
        while (true) {
            val sb = StringBuilder("$api/files?q=${enc(q)}&fields=${enc("nextPageToken,files($FILE_FIELDS)")}&pageSize=1000&spaces=drive")
            if (order != null) sb.append("&orderBy=").append(enc(order))
            if (page != null) sb.append("&pageToken=").append(enc(page))
            val v = JSONObject(String(call("GET", sb.toString(), null, null)))
            val files = v.optJSONArray("files") ?: throw DriveException(200, "no files")
            for (i in 0 until files.length()) parseFile(files.getJSONObject(i))?.let { out.add(it) }
            page = v.optString("nextPageToken").ifEmpty { return out }
        }
    }

    private fun call(method: String, url: String, contentType: String?, body: ByteArray?): ByteArray {
        var retried = false
        while (true) {
            val token = tokens.get()
            val c = try { URL(url).openConnection() as HttpURLConnection } catch (e: IOException) { throw DriveException(0, e.message ?: "network") }
            try {
                c.connectTimeout = 20_000
                c.readTimeout = 60_000
                c.instanceFollowRedirects = true
                try { c.requestMethod = method } catch (e: ProtocolException) {
                    // Desktop JVMs have no PATCH; Google APIs take the override header.
                    c.requestMethod = "POST"
                    c.setRequestProperty("X-HTTP-Method-Override", method)
                }
                c.setRequestProperty("Authorization", "Bearer $token")
                if (body != null) {
                    c.doOutput = true
                    c.setRequestProperty("Content-Type", contentType ?: "application/octet-stream")
                    c.setFixedLengthStreamingMode(body.size)
                    c.outputStream.use { it.write(body) }
                }
                val status = c.responseCode
                if (status == 401 && !retried) {
                    retried = true
                    tokens.invalidate(token)
                    continue
                }
                if (status !in 200..299) {
                    val err = c.errorStream?.let { read(it, 4000) }?.let { String(it) } ?: ""
                    if (status == 401) throw SyncAuthException("Google refused the sign-in")
                    throw DriveException(status, "Drive error $status: ${err.take(300)}")
                }
                return if (status == 204) ByteArray(0) else c.inputStream.use { read(it, MAX_BODY) }
            } catch (e: IOException) {
                if (e is DriveException) throw e
                throw DriveException(0, e.message ?: "network error")
            } finally {
                c.disconnect()
            }
        }
    }

    companion object {
        const val FOLDER = "Ferrow Sync"
        const val API = "https://www.googleapis.com/drive/v3"
        const val UPLOAD = "https://www.googleapis.com/upload/drive/v3"
        private const val FOLDER_MIME = "application/vnd.google-apps.folder"
        private const val FILE_FIELDS = "id,name,modifiedTime,md5Checksum,size"
        private const val MAX_BODY = 512 * 1024 * 1024

        /** Name of a device's sync file (`drive.rs` `device_file_name`). */
        fun fileName(device: String) = "ferrow-$device.sync"

        /** Device id from a sync file name, or null (`drive.rs` `device_of`). */
        fun deviceOf(name: String): String? =
            name.removePrefix("ferrow-").takeIf { name.startsWith("ferrow-") && it.endsWith(".sync") }?.removeSuffix(".sync")?.takeIf { it.isNotEmpty() }

        fun quote(s: String) = s.replace("\\", "\\\\").replace("'", "\\'")

        /** RFC 3986 percent-encoding (space = %20). */
        fun enc(s: String): String = URLEncoder.encode(s, "UTF-8").replace("+", "%20").replace("%7E", "~").replace("*", "%2A")

        fun read(input: InputStream, limit: Int): ByteArray {
            val out = ByteArrayOutputStream()
            val buf = ByteArray(16 * 1024)
            while (true) {
                val n = input.read(buf)
                if (n < 0) break
                out.write(buf, 0, n)
                if (out.size() > limit) throw DriveException(200, "answer too large")
            }
            return out.toByteArray()
        }
    }
}

/**
 * Tokens from the fake OAuth endpoint of `core/tests/drive_server.py` (refresh token "rt-1").
 * Debug builds and unit tests only (see `Sync.testServer`).
 */
class TestTokens(private val tokenUrl: String) : SyncTokens {
    @Volatile private var cached: String? = null

    @Synchronized override fun get(): String {
        cached?.let { return it }
        val c = URL(tokenUrl).openConnection() as HttpURLConnection
        try {
            c.requestMethod = "POST"
            c.doOutput = true
            c.setRequestProperty("Content-Type", "application/x-www-form-urlencoded")
            c.outputStream.use { it.write("grant_type=refresh_token&refresh_token=rt-1&client_id=ferrow-test".toByteArray()) }
            if (c.responseCode != 200) throw SyncAuthException("test token endpoint said ${c.responseCode}")
            val t = JSONObject(String(c.inputStream.use { SyncDrive.read(it, 1 shl 16) })).getString("access_token")
            cached = t
            return t
        } catch (e: IOException) {
            throw DriveException(0, e.message ?: "network error")
        } finally { c.disconnect() }
    }

    @Synchronized override fun invalidate(token: String) { if (cached == token) cached = null }
}
