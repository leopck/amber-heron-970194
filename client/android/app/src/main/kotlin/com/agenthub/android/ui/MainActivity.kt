package com.agenthub.android.ui

import android.Manifest
import android.content.Intent
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
import androidx.compose.foundation.layout.Box
import androidx.compose.runtime.Composable
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTagsAsResourceId
import androidx.compose.runtime.getValue
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.agenthub.android.app
import com.agenthub.android.device.DeviceConnectionService
import com.agenthub.android.device.Notifications
import com.agenthub.android.ui.chat.ChatScreen
import com.agenthub.android.ui.remote.RemoteDeviceScreen
import com.agenthub.kit.AppRoute
import com.agenthub.kit.model.ConnectionState

class MainActivity : ComponentActivity() {
    private val navigation: Navigation by viewModels()
    private val askNotifications = registerForActivityResult(ActivityResultContracts.RequestPermission()) { }

    @OptIn(ExperimentalComposeUiApi::class)
    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU && !Notifications.canPost(this)) {
            askNotifications.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
        if (savedInstanceState == null) openFrom(intent)
        setContent {
            AgentHubTheme {
                // Test tags double as resource ids, so the end-to-end tests and the benchmark find the same elements.
                Box(Modifier.semantics { testTagsAsResourceId = true }) { App(navigation) }
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        openFrom(intent)
    }

    override fun onStart() {
        super.onStart()
        // A start from the background may have been refused; with the app in front it is allowed.
        if (app.settings.keepConnected && app.connection.core.value != null) DeviceConnectionService.start(this)
        app.connection.core.value?.refreshNotifications()
    }

    /** A tapped notification leads to its conversation or the House. */
    private fun openFrom(intent: Intent?) {
        val path = intent?.getStringExtra(Notifications.EXTRA_PATH) ?: return
        when (val route = AppRoute.parse(path)) {
            is AppRoute.Conversation -> navigation.open(Screen.Chat(route.project, route.conversation, title = ""))
            AppRoute.House -> navigation.open(Screen.House)
            AppRoute.Home -> Unit
        }
    }
}

@Composable
private fun App(navigation: Navigation) {
    val connection = androidx.compose.ui.platform.LocalContext.current.app.connection
    val core by connection.core.collectAsStateWithLifecycle()
    val signedIn by connection.signedIn.collectAsStateWithLifecycle()
    val screen by navigation.current.collectAsStateWithLifecycle()
    val state by connection.state.collectAsStateWithLifecycle()
    val api = core
    val access = state as? ConnectionState.NeedsAccessLogin
    if (api != null && access != null) {
        AccessLoginScreen(api, access.url)
        return
    }
    if (api == null || !signedIn) {
        SignInScreen(onSignedIn = navigation::home)
        return
    }
    BackHandler(enabled = navigation.canGoBack) { navigation.back() }
    when (val s = screen) {
        Screen.Home -> HomeScreen(api, navigation)
        is Screen.Conversations -> ConversationsScreen(api, s, navigation)
        is Screen.Chat -> ChatScreen(api, s, navigation)
        Screen.Search -> SearchScreen(api, navigation)
        Screen.House -> HouseScreen(api, navigation)
        Screen.Devices -> DevicesScreen(api, navigation)
        is Screen.Remote -> RemoteDeviceScreen(api, s, navigation)
        Screen.Settings -> SettingsScreen(api, navigation)
    }
}
