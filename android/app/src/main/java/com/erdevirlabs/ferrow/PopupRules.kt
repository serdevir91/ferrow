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
        "m.facebook.com", "github.com", "api.twitter.com", "x.com", "discord.com", "id.twitch.tv", "www.paypal.com", "checkout.stripe.com", "js.stripe.com",
        // Share buttons.
        "twitter.com", "www.linkedin.com", "www.reddit.com", "www.pinterest.com", "wa.me", "api.whatsapp.com")

    /** An OAuth sign-in window of any other service. */
    private fun signIn(url: String) = WebRules.isHttps(url) && "client_id=" in url && ("redirect_uri=" in url || "response_type=" in url)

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
        else -> !strict || WebRules.parse(url)?.host in TRUSTED || signIn(url)
    }

    /** What to do with a page change to another site soon after a tap. */
    enum class Move { GO, BLOCK }

    /**
     * May the tab at [page] go on to [url] (another site) after a tap on [hit]? [href] = [target] of the tapped link.
     * [chained]: this is a server redirect of the tapped link itself. [opened]: a window was just opened from here.
     * A link to another site may lead anywhere (sites move all the time). An own link that ends elsewhere may have been
     * sold to an ad for this one tap: refused here, and the app opens it once more (`openTapped`).
     */
    fun move(url: String, page: String, hit: Int, href: String, chained: Boolean, opened: Boolean, strict: Boolean, same: (String, String) -> Boolean): Move {
        if (href.isNotEmpty() && hit == CONTROL) {
            if (same(href, url)) return Move.GO
            if (chained && !same(href, page)) return Move.GO
            // "You are leaving": the link names the site it goes to.
            val host = WebRules.parse(url)?.host ?: ""
            if (host.isNotEmpty() && host in href.substringAfter('?', "")) return Move.GO
        }
        if (hit == PLAYER || opened) return Move.BLOCK
        return if (strict && (hit == EMPTY || href.isNotEmpty())) Move.BLOCK else Move.GO
    }
}
