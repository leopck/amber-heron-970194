package com.agenthub.android

import android.content.Context
import android.os.Build
import androidx.core.content.edit
import com.agenthub.kit.ServerAddress
import java.security.SecureRandom

/** What this phone remembers outside the core: the server, its device identity and the owner's choices. */
class Settings(context: Context) {
    private val prefs = context.getSharedPreferences("settings", Context.MODE_PRIVATE)

    var server: ServerAddress?
        get() = prefs.getString(KEY_SERVER, null)?.let(ServerAddress::parse)
        set(value) = prefs.edit { putString(KEY_SERVER, value?.origin) }

    /** Stable for the installation: 8 to 64 characters of `A-Z a-z 0-9 _ -` (docs/DEVICES.md). */
    val deviceId: String
        get() = prefs.getString(KEY_DEVICE_ID, null) ?: newDeviceId().also { prefs.edit { putString(KEY_DEVICE_ID, it) } }

    val deviceName: String
        get() = prefs.getString(KEY_DEVICE_NAME, null) ?: "${Build.MANUFACTURER.replaceFirstChar(Char::uppercase)} ${Build.MODEL}"

    /** The owner's other devices may watch and control this phone (still with consent for every screen session). */
    var allowControl: Boolean
        get() = prefs.getBoolean(KEY_ALLOW_CONTROL, false)
        set(value) = prefs.edit { putBoolean(KEY_ALLOW_CONTROL, value) }

    /** Agents working for the owner may use this phone. Off until the owner turns it on. */
    var allowAgents: Boolean
        get() = prefs.getBoolean(KEY_ALLOW_AGENTS, false)
        set(value) = prefs.edit { putBoolean(KEY_ALLOW_AGENTS, value) }

    /** Keep the connection (and with it notifications) while the app is in the background. */
    var keepConnected: Boolean
        get() = prefs.getBoolean(KEY_KEEP_CONNECTED, true)
        set(value) = prefs.edit { putBoolean(KEY_KEEP_CONNECTED, value) }

    /**
     * The web views may hold a copy of the login. Written at once (commit), so it is on disk before the cookies are
     * and survives Android ending the app.
     */
    var webLoginHeld: Boolean
        get() = prefs.getBoolean(KEY_WEB_LOGIN_HELD, false)
        set(value) = prefs.edit(commit = true) { putBoolean(KEY_WEB_LOGIN_HELD, value) }

    private fun newDeviceId(): String {
        val alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"
        val random = SecureRandom()
        return "android-" + (1..24).map { alphabet[random.nextInt(alphabet.length)] }.joinToString("")
    }

    private companion object {
        const val KEY_SERVER = "server"
        const val KEY_DEVICE_ID = "device_id"
        const val KEY_DEVICE_NAME = "device_name"
        const val KEY_ALLOW_CONTROL = "allow_control"
        const val KEY_ALLOW_AGENTS = "allow_agents"
        const val KEY_KEEP_CONNECTED = "keep_connected"
        const val KEY_WEB_LOGIN_HELD = "web_login_held"
    }
}
