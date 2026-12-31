package com.agenthub.kit

/**
 * What the person typed into the sign-in screen. Android keeps a screen's saved state on disk when it stops the app;
 * only the server and username go there, never the password or the server's app key (which the core keeps in the
 * Android Keystore once set).
 */
data class SignInForm(val server: String, val username: String = "", val password: String = "", val appKey: String = "") {
    /** The fields that survive in Android's saved state. */
    fun saved(): List<String> = listOf(server, username)

    companion object {
        /** The form from [saved] state; the password is typed again. */
        fun restored(saved: List<String>): SignInForm = SignInForm(server = saved[0], username = saved[1])
    }
}
