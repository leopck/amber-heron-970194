package com.agenthub.kit

import java.net.URI
import java.net.URISyntaxException

class ServerAddressException(val reason: Reason) : Exception(reason.message) {
    enum class Reason(val message: String) {
        Empty("Enter the address of your AgentHub."),
        UnsupportedScheme("That is not a web address. Use https://."),
        NoHost("That address has no server name."),
        PlainHttpOnPublicAddress(
            "Plain http:// is only allowed for an address in your own network. Use https:// for this server.",
        ),
    }
}

/**
 * The AgentHub server as the person typed it. HTTPS everywhere; plain HTTP only for an address that cannot leave the
 * person's own network (localhost, a private or link-local IP address, a `.local` name), because only there a
 * certificate is often impossible and nobody on the internet can read along.
 */
data class ServerAddress(val secure: Boolean, val host: String, val port: Int?) {
    val origin: String
        get() {
            val shownHost = if (':' in host) "[$host]" else host
            return (if (secure) "https://" else "http://") + shownHost + (port?.let { ":$it" } ?: "")
        }

    /** Whether `url` is on this server, so the House web view may open it itself. */
    fun isSameOrigin(url: String): Boolean {
        val uri = try { URI(url) } catch (_: URISyntaxException) { return false }
        val scheme = uri.scheme?.lowercase() ?: return false
        val defaultPort = if (scheme == "https") 443 else 80
        val ownPort = port ?: if (secure) 443 else 80
        return scheme == (if (secure) "https" else "http") &&
            uri.host?.removeSurrounding("[", "]")?.equals(host, ignoreCase = true) == true &&
            (if (uri.port == -1) defaultPort else uri.port) == ownPort
    }

    override fun toString(): String = origin

    companion object {
        /** The desktop's words (client/crates/desktop/src/shell/signin.rs) for a plain-http address. */
        const val PLAIN_HTTP_WARNING =
            "This address uses plain http: your password crosses this network unencrypted. Use it only on a network you trust."

        /** The warning to show while `typed` is a plain-http address, or null (https, or not an address yet). */
        fun plainHttpWarning(typed: String): String? = try {
            PLAIN_HTTP_WARNING.takeUnless { parse(typed).secure }
        } catch (_: ServerAddressException) {
            null
        }

        fun parse(input: String): ServerAddress {
            val trimmed = input.trim()
            if (trimmed.isEmpty()) throw ServerAddressException(ServerAddressException.Reason.Empty)
            val typedScheme = trimmed.substringBefore("://", missingDelimiterValue = "").lowercase().ifEmpty { null }
            if (typedScheme != null && typedScheme != "http" && typedScheme != "https") {
                throw ServerAddressException(ServerAddressException.Reason.UnsupportedScheme)
            }
            val uri = try { URI(if (typedScheme == null) "https://$trimmed" else trimmed) } catch (_: URISyntaxException) {
                throw ServerAddressException(ServerAddressException.Reason.NoHost)
            }
            val host = uri.host?.removeSurrounding("[", "]")?.lowercase()
                ?: throw ServerAddressException(ServerAddressException.Reason.NoHost)
            val private = PrivateAddress.isPrivate(host)
            val secure = when (typedScheme) {
                "http" -> if (private) false else throw ServerAddressException(ServerAddressException.Reason.PlainHttpOnPublicAddress)
                "https" -> true
                else -> !private
            }
            return ServerAddress(secure, host, uri.port.takeIf { it != -1 })
        }
    }
}

/** Host names and IP addresses that only reach this phone or its own network. */
object PrivateAddress {
    fun isPrivate(host: String): Boolean {
        val lowered = host.lowercase().removeSurrounding("[", "]")
        if (lowered == "localhost" || lowered.endsWith(".localhost") || lowered.endsWith(".local")) return true
        ipv4(lowered)?.let { return isPrivateIpv4(it) }
        if (':' in lowered) return isPrivateIpv6(lowered)
        return false
    }

    private fun ipv4(host: String): IntArray? {
        val parts = host.split('.')
        if (parts.size != 4) return null
        val bytes = parts.map { part -> part.toIntOrNull()?.takeIf { part.isNotEmpty() && it in 0..255 } ?: return null }
        return bytes.toIntArray()
    }

    private fun isPrivateIpv4(b: IntArray): Boolean = when {
        b[0] == 10 || b[0] == 127 -> true
        b[0] == 172 && b[1] in 16..31 -> true
        b[0] == 192 && b[1] == 168 -> true
        b[0] == 169 && b[1] == 254 -> true
        // Shared address space; VPNs such as Tailscale hand these out to a person's own devices.
        b[0] == 100 && b[1] in 64..127 -> true
        else -> false
    }

    private fun isPrivateIpv6(host: String): Boolean {
        if (host == "::1") return true
        val first = host.substringBefore(':').ifEmpty { return false }.toIntOrNull(16) ?: return false
        return first and 0xfe00 == 0xfc00 || first and 0xffc0 == 0xfe80
    }
}
