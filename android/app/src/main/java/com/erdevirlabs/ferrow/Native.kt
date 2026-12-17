package com.erdevirlabs.ferrow

/** Rust core (libferrow.so). */
object Native {
    init { System.loadLibrary("ferrow") }

    /** Builds a new ad-block engine from whole filter-list texts and swaps it in. Returns "rules=<n> ms=<t>". */
    external fun initBlocker(lists: Array<String>): String

    /** True when the request matches a blocking rule. Safe from any thread. */
    external fun shouldBlock(url: String, sourceUrl: String, accept: String, mainFrame: Boolean): Boolean

    /** JavaScript applying cosmetic (element hiding) rules for a page; empty when none apply. */
    external fun pageScript(url: String): String
}
