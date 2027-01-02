package com.agenthub.kit

import java.net.URI
import java.net.URISyntaxException

/**
 * The Cloudflare Access login in a web view, by the desktop's rules (client/crates/desktop/src/shell/access.rs): the
 * bar names the site shown, so a password is never typed without seeing where it goes, and pages load over https,
 * plain http only for an address in the person's own network.
 */
object AccessLogin {
    /** The bar's title while `url` is shown. */
    fun title(url: String): String = "Sign in · ${hostOf(url) ?: "…"}"

    /** Whether the login may load `url` itself. */
    fun mayOpen(url: String): Boolean {
        val uri = parse(url) ?: return false
        val host = uri.host?.removeSurrounding("[", "]") ?: return false
        return when (uri.scheme?.lowercase()) {
            "https" -> true
            "http" -> PrivateAddress.isPrivate(host)
            else -> false
        }
    }

    /** The frame of Cloudflare's browser check, which may stand in front of the server's pages. */
    fun isCloudflareCheck(url: String): Boolean =
        parse(url)?.let { it.scheme.equals("https", ignoreCase = true) && it.host.equals("challenges.cloudflare.com", ignoreCase = true) } ?: false

    private fun hostOf(url: String): String? = parse(url)?.host?.removeSurrounding("[", "]")

    private fun parse(url: String): URI? = try {
        URI(url)
    } catch (_: URISyntaxException) {
        null
    }
}
