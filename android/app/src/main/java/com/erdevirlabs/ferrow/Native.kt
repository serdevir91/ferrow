package com.erdevirlabs.ferrow

/** Rust core (libferrow.so). */
object Native {
    init { System.loadLibrary("ferrow") }

    /**
     * Builds a new ad-block engine from filter-list files (read in Rust) and swaps it in. [resources] = path of the
     * scriptlet/redirect resources JSON ("" = none). Returns "rules=<n> ms=<t>".
     */
    external fun initBlockerFiles(paths: Array<String>, resources: String): String

    /** For a request [check] blocked: the `${'$'}redirect` body to serve instead ("data:<mime>;base64,..."), or "". */
    external fun redirect(url: String, sourceUrl: String, accept: String, mainFrame: Boolean): String

    /**
     * 0 when the request may load; otherwise the blocked request's kind ([KINDS] index): 1 script,
     * 2 image, 3 frame, 4 XHR/fetch, 5 other, 6 page. Safe from any thread.
     */
    external fun check(url: String, sourceUrl: String, accept: String, mainFrame: Boolean): Int

    /** CSS for generic class/id hiding rules matching the names seen on a page (JSON string arrays). */
    external fun genericCss(url: String, classesJson: String, idsJson: String): String

    val KINDS = arrayOf("", "Scripts", "Images", "Frames", "Requests", "Other", "Pages")

    /** JavaScript applying cosmetic (element hiding) rules for a page; empty when none apply. */
    external fun pageScript(url: String): String

    /**
     * Sync merge. [localJson] = JSON array of records (kind, id, updated ms, deleted, data) of this device,
     * [remotes] = the other devices' sync files as downloaded, [me] = this device id, [now] = ms,
     * [passphrase] = sync passphrase (null or "" = none). Returns JSON
     * {"apply_local":[records],"upload":[records],"devices":[...],"errors":[{index,error,message}]}
     * or {"error","message"} for bad input. See docs/ARCHITECTURE.md "Sync engine".
     */
    external fun syncMerge(localJson: String, remotes: Array<ByteArray>, me: String, now: Long, passphrase: String?): String

    /** Sync items (new tab page, settings, lists): `ferrow_core::items::items_json`. */
    external fun syncItems(json: String): String

    /** Payment cards and addresses in the sync: `ferrow_core::sync::sealed::sealed_json` ("prepare", "settle"). */
    external fun syncSealed(json: String): String

    /** Rules and page scripts for saved cards and addresses: `ferrow_core::forms::forms_json`. */
    external fun forms(json: String): String

    /**
     * Sync file bytes for this device's snapshot JSON {"device","name","platform","written","records"}.
     * Password records are encrypted with [passphrase], or left out when it is null or "". null on bad input.
     */
    external fun syncEncode(snapshotJson: String, passphrase: String?): ByteArray?

    /** One sync file to snapshot JSON (passwords decrypted with [passphrase]), or {"error","message"}. */
    external fun syncDecode(file: ByteArray, passphrase: String?): String

    /** Torrents (`android/rust/src/torrents.rs`), main process only. Use [Torrents]. */
    external fun torrent(json: String): String

    /** Certificate checks for HTTPS trackers; once, before the first torrent. */
    external fun torrentTls(ctx: android.content.Context): Boolean

    /**
     * Unpacks a .crx or .zip into [root]/<id>/ (an older copy there is replaced). [store] = Web Store id it came
     * from ("" = none). Returns JSON {"id","name","version","dir"} or {"error"}.
     */
    external fun crxUnpack(file: ByteArray, store: String, root: String): String

    /**
     * Registrable domain (eTLD+1) of [host] by the full Public Suffix List, private section included. "" for IPs,
     * single labels and public suffixes such as github.io.
     */
    external fun registrableDomain(host: String): String

    /** True when [sig] (base64 Ed25519) is the release key's signature of the text [sums] (SHA256SUMS.txt). */
    external fun releaseSums(sums: String, sig: String): Boolean
}
