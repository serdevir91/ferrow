package com.erdevirlabs.ferrow

/** Rust core (libferrow.so). */
object Native {
    init { System.loadLibrary("ferrow") }

    /** Builds a new ad-block engine from filter-list files (read in Rust) and swaps it in. Returns "rules=<n> ms=<t>". */
    external fun initBlockerFiles(paths: Array<String>): String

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
}
