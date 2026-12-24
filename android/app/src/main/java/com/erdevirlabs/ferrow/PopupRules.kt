package com.erdevirlabs.ferrow

/**
 * Which new windows and page changes a tap may cause (tap-to-ad guard). Pure rules: the page script (page.js) tells
 * what the tap hit, MainActivity asks here. Same-site targets are always fine and are checked before this.
 */
object PopupRules {
    /** What the last tap on the page hit. */
    const val EMPTY = 0
    const val CONTROL = 1
    /** Ferrow's own player: the page must not get anything out of such a tap. */
    const val PLAYER = 2

    /** A tap keeps the right to open windows about this long (Chromium: 5 s). */
    const val TAP_MS = 5500L

    /** Windows for signing in and paying are opened by plain buttons; strict mode lets them through. */
    private val TRUSTED = setOf("accounts.google.com", "appleid.apple.com", "login.microsoftonline.com", "login.live.com", "www.facebook.com",
        "m.facebook.com", "github.com", "api.twitter.com", "x.com", "discord.com", "id.twitch.tv", "www.paypal.com", "checkout.stripe.com", "js.stripe.com")

    /** The address of the tapped link, or "" when the "link" only runs a script (`#`, `javascript:`, the page itself). */
    fun target(href: String, page: String): String =
        if (!WebRules.isWeb(href) || href.substringBefore('#') == page.substringBefore('#')) "" else href

    /**
     * May the page at [page] open [url] (another site) after a tap on [hit]? [href] = [target] of the tapped link.
     * [same] tells if two addresses belong to one site.
     */
    fun allowed(url: String, hit: Int, href: String, strict: Boolean, same: (String, String) -> Boolean): Boolean = when {
        hit != CONTROL -> false
        // A tap on a link opens that link. A window to somewhere else next to it is an advertisement.
        href.isNotEmpty() -> same(href, url)
        else -> !strict || WebRules.parse(url)?.host in TRUSTED
    }
}
