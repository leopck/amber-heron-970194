package com.agenthub.android.ui

import android.annotation.SuppressLint
import android.content.Intent
import android.webkit.CookieManager
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import com.agenthub.android.app
import com.agenthub.kit.CoreApi
import com.agenthub.kit.CoreException
import com.agenthub.kit.model.SearchHit
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

@Composable
fun SearchScreen(core: CoreApi, navigation: Navigation) {
    var query by rememberSaveable { mutableStateOf("") }
    var hits by remember { mutableStateOf<List<SearchHit>>(emptyList()) }
    var error by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(query) {
        if (query.isBlank()) { hits = emptyList(); return@LaunchedEffect }
        delay(SEARCH_DELAY_MS) // typing on: only the last query is asked
        try {
            hits = core.search(query.trim())
            error = null
        } catch (e: CoreException) {
            error = e.message
        }
    }
    Scaffold(topBar = { BackBar("Search", navigation) }) { padding ->
        Column(Modifier.padding(padding)) {
            OutlinedTextField(query, { query = it }, Modifier.fillMaxWidth().padding(12.dp).testTag("search"), placeholder = { Text("Conversations and messages") }, singleLine = true)
            error?.let { Text(it, Modifier.padding(12.dp)) }
            LazyColumn(Modifier.fillMaxSize()) {
                items(hits, key = { it.conversationId }) { hit ->
                    ListRow(hit.title, hit.projectName, parseColor(hit.color)) {
                        navigation.open(Screen.Chat(hit.projectId, hit.conversationId, hit.title))
                    }
                }
            }
        }
    }
}

private const val SEARCH_DELAY_MS = 300L

/**
 * The House: the server's own web page in a web view, with the login cookie. It stays on the server; any other
 * address opens in the browser.
 */
@Composable
fun HouseScreen(core: CoreApi, navigation: Navigation) {
    Scaffold(topBar = { BackBar("The House", navigation) }) { padding ->
        ServerWebView(core, core.houseUrl(), Modifier.padding(padding), onPageCookies = null)
    }
}

/**
 * Cloudflare Access in front of the server wants a login: it happens in a web view, and the Access cookie it sets is
 * handed to the core.
 */
@Composable
fun AccessLoginScreen(core: CoreApi, url: String) {
    val scope = rememberCoroutineScope()
    Scaffold { padding ->
        ServerWebView(core, url, Modifier.padding(padding)) { cookies ->
            val access = cookies.split(';').map(String::trim).firstOrNull { it.startsWith("CF_Authorization=") } ?: return@ServerWebView
            scope.launch {
                try {
                    core.setAccessCookie(access.removePrefix("CF_Authorization="))
                } catch (e: CoreException) {
                    android.util.Log.i("AgentHub", "Access cookie refused: ${e.message}")
                }
            }
        }
    }
}

/** Removes every cookie of the app's web views (the login among them). */
fun clearWebLogin() {
    CookieManager.getInstance().removeAllCookies(null)
    CookieManager.getInstance().flush()
}

@SuppressLint("SetJavaScriptEnabled") // The House is the person's own server's web app.
@Composable
private fun ServerWebView(core: CoreApi, url: String, modifier: Modifier, onPageCookies: ((String) -> Unit)?) {
    val app = androidx.compose.ui.platform.LocalContext.current.app
    val server = app.settings.server
    // The login lives in the Keystore through the core; the web view's copy of it goes when the view does.
    DisposableEffect(Unit) { onDispose { clearWebLogin() } }
    AndroidView(
        modifier = modifier.fillMaxSize(),
        factory = { context ->
            val cookies = CookieManager.getInstance()
            for (cookie in core.webCookies()) {
                val origin = (if (cookie.secure) "https://" else "http://") + cookie.domain.trimStart('.')
                cookies.setCookie(origin, "${cookie.name}=${cookie.value}; Path=${cookie.path}" + (if (cookie.secure) "; Secure" else "") + (if (cookie.httpOnly) "; HttpOnly" else ""))
            }
            WebView(context).apply {
                settings.javaScriptEnabled = true
                settings.domStorageEnabled = true
                webViewClient = object : WebViewClient() {
                    /** Only http(s); the House stays on the server and other web pages open in the browser. */
                    override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
                        val target = request.url.toString()
                        val scheme = request.url.scheme?.lowercase()
                        if (scheme != "https" && scheme != "http") return true
                        if (onPageCookies != null || server?.isSameOrigin(target) == true) return false
                        context.startActivity(Intent(Intent.ACTION_VIEW, request.url))
                        return true
                    }

                    // The Access cookie counts only once the login has led back to the server itself.
                    override fun onPageFinished(view: WebView, finishedUrl: String) {
                        if (server?.isSameOrigin(finishedUrl) != true) return
                        onPageCookies?.invoke(CookieManager.getInstance().getCookie(finishedUrl).orEmpty())
                    }
                }
                loadUrl(url)
            }
        },
    )
}
