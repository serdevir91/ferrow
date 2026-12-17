package com.erdevirlabs.ferrow

/** Rust core (libferrow.so). */
object Native {
    init { System.loadLibrary("ferrow") }

    /** Builds the ad-block engine from whole filter-list texts. Returns "rules=<n> ms=<t>". */
    external fun initBlocker(lists: Array<String>): String

    /** True when the request matches a blocking rule. Safe from any thread. */
    external fun shouldBlock(url: String, sourceUrl: String, accept: String, mainFrame: Boolean): Boolean
}
