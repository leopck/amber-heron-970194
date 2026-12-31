package com.agenthub.android.ui

import android.content.Context
import android.webkit.CookieManager
import android.webkit.WebStorage
import android.webkit.WebView
import com.agenthub.android.Settings

/**
 * What the web views keep of the person's server: the login (cookies), and the House's web storage and cache. It
 * exists only while a web view is open: it goes when the view closes and at sign-out, and when the app starts after
 * Android ended it with a view open. Called on the main thread.
 */
object WebLogin {
    /** Call before the login is handed to a web view. */
    fun opening(settings: Settings) {
        settings.webLoginHeld = true
    }

    fun clear(context: Context, settings: Settings) {
        CookieManager.getInstance().removeAllCookies(null)
        CookieManager.getInstance().flush()
        WebStorage.getInstance().deleteAllData()
        // The cache belongs to all web views of the app; any one of them clears it.
        WebView(context).apply {
            clearCache(true)
            destroy()
        }
        settings.webLoginHeld = false
    }

    /** At start: only when a copy was left behind, since loading the web view costs start-up time. */
    fun clearLeftOver(context: Context, settings: Settings) {
        if (settings.webLoginHeld) clear(context, settings)
    }
}
