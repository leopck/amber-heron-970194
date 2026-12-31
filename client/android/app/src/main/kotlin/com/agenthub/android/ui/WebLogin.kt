package com.agenthub.android.ui

import android.webkit.CookieManager
import com.agenthub.android.Settings

/**
 * The web views' copy of the login (their cookies). It exists only while a web view is open: it goes when the view
 * closes and at sign-out, and when the app starts after Android ended it with a view open.
 */
object WebLogin {
    /** Call before the login is handed to a web view. */
    fun opening(settings: Settings) {
        settings.webLoginHeld = true
    }

    fun clear(settings: Settings) {
        CookieManager.getInstance().removeAllCookies(null)
        CookieManager.getInstance().flush()
        settings.webLoginHeld = false
    }

    /** At start: only when a copy was left behind, since loading the web view's cookie store costs start-up time. */
    fun clearLeftOver(settings: Settings) {
        if (settings.webLoginHeld) clear(settings)
    }
}
