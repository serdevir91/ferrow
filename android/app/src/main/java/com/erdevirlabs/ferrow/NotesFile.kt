package com.erdevirlabs.ferrow

import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream

/** Reads and writes notes.json so that a crash, a full disk or a damaged file never costs the notes that are there. */
object NotesFile {
    /** The notes in [f]; empty when there is no file, null when the file cannot be read. */
    fun read(f: File): List<Notes.Note>? = try {
        if (!f.exists()) emptyList() else {
            val a = JSONArray(f.readText())
            (0 until a.length()).map { a.getJSONObject(it) }.map { Notes.Note(it.getLong("id"), it.getString("text"), it.optString("url"), it.optString("title"), it.getLong("time")) }
        }
    } catch (e: Exception) { null }

    /**
     * Replaces [f] in one step (temporary file, flushed, renamed). A file that cannot be read is first moved aside as
     * `notes-damaged-<time>.json`, so its content stays; when that fails nothing is written. Returns success.
     */
    fun write(f: File, list: List<Notes.Note>): Boolean {
        if (read(f) == null && !f.renameTo(File(f.parentFile, "notes-damaged-${System.currentTimeMillis()}.json"))) return false
        val a = JSONArray()
        list.forEach { a.put(JSONObject().put("id", it.id).put("text", it.text).put("url", it.url).put("title", it.title).put("time", it.time)) }
        return replace(f, a.toString())
    }

    /** Writes [text] to [f] through a temporary file: [f] is always the old or the new content, never a part. */
    fun replace(f: File, text: String): Boolean {
        val tmp = File(f.path + ".tmp")
        return try {
            FileOutputStream(tmp).use { it.write(text.toByteArray()); it.fd.sync() }
            tmp.renameTo(f)
        } catch (e: java.io.IOException) { tmp.delete(); false }
    }
}
