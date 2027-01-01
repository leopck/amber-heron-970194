package com.agenthub.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Home
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FloatingActionButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.agenthub.android.app
import com.agenthub.kit.CoreApi
import com.agenthub.kit.CoreException
import com.agenthub.kit.Reach
import com.agenthub.kit.model.ConnectionState
import kotlinx.coroutines.launch

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun HomeScreen(core: CoreApi, navigation: Navigation) {
    val connection = LocalContext.current.app.connection
    // The core never answers meta from the store: whether it comes is whether the server can be reached.
    val meta = rememberLoad(Unit) { connection.reaching { core.meta() } }
    val projects = rememberLoad(Unit) { core.projects() }
    val reachable = connection.reach.collectAsStateWithLifecycle().value == Reach.Reachable
    LaunchedEffect(reachable) {
        if (reachable && meta.value is Load.Failed) meta.retry()
    }
    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text((meta.value as? Load.Ready)?.value?.siteName ?: "AgentHub") },
                actions = {
                    IconButton(onClick = { navigation.open(Screen.Search) }) { Icon(Icons.Default.Search, "Search") }
                    if ((meta.value as? Load.Ready)?.value?.house == true) {
                        IconButton(onClick = { navigation.open(Screen.House) }) { Icon(Icons.Default.Home, "The House") }
                    }
                    IconButton(onClick = { navigation.open(Screen.Devices) }) { Icon(DevicesIcon, "Your devices") }
                    IconButton(onClick = { navigation.open(Screen.Settings) }) { Icon(Icons.Default.Settings, "Settings") }
                },
            )
        },
    ) { padding ->
        Column(Modifier.padding(padding)) {
            ConnectionLine()
            StoredListView(core, projects) { list ->
                LazyColumn(Modifier.fillMaxSize().testTag("projects")) {
                    items(list, key = { it.id }) { project ->
                        ListRow(
                            title = project.name,
                            subtitle = "${project.conversationCount} conversations",
                            color = parseColor(project.color),
                            onClick = { navigation.open(Screen.Conversations(project.id, project.name)) },
                        )
                    }
                }
            }
        }
    }
}

@Composable
fun ConversationsScreen(core: CoreApi, screen: Screen.Conversations, navigation: Navigation) {
    val conversations = rememberLoad(screen.projectId) { core.conversations(screen.projectId) }
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    Scaffold(
        topBar = { BackBar(screen.projectName, navigation) },
        floatingActionButton = {
            FloatingActionButton(onClick = {
                scope.launch {
                    try {
                        val created = core.createConversation(screen.projectId)
                        navigation.open(Screen.Chat(screen.projectId, created.id, created.title))
                    } catch (e: CoreException) {
                        android.widget.Toast.makeText(context, e.message, android.widget.Toast.LENGTH_LONG).show()
                    }
                }
            }) { Icon(Icons.Default.Add, "New conversation") }
        },
    ) { padding ->
        Box(Modifier.padding(padding)) {
            StoredListView(core, conversations) { list ->
                LazyColumn(Modifier.fillMaxSize().testTag("conversations")) {
                    items(list, key = { it.id }) { c ->
                        ListRow(
                            title = c.title,
                            subtitle = c.lastPrompt ?: "No messages yet",
                            color = null,
                            onClick = { navigation.open(Screen.Chat(screen.projectId, c.id, c.title)) },
                        )
                    }
                }
            }
        }
    }
}

@Composable
fun ListRow(title: String, subtitle: String?, color: Color?, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().clickable(onClick = onClick).padding(horizontal = 16.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (color != null) {
            Box(Modifier.size(12.dp).clip(CircleShape).background(color))
            Spacer(Modifier.width(12.dp))
        }
        Column(Modifier.weight(1f)) {
            Text(title, style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
            subtitle?.let { Text(it, style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis) }
        }
    }
    HorizontalDivider()
}

/**
 * A line under the title while the connection is not online, saying why. None while the server cannot be reached:
 * the notice above the stored list says so then.
 */
@Composable
fun ConnectionLine() {
    val connection = LocalContext.current.app.connection
    val state by connection.state.collectAsStateWithLifecycle()
    val reach by connection.reach.collectAsStateWithLifecycle()
    if (reach != Reach.Reachable) return
    val text = when (val s = state) {
        ConnectionState.Online, ConnectionState.Disabled -> return
        ConnectionState.Connecting -> "Connecting…"
        is ConnectionState.Offline -> "Offline: ${s.reason}. Trying again."
        is ConnectionState.NeedsAccessLogin -> "The server needs a Cloudflare Access login."
        is ConnectionState.CloudflareChallenge ->
            if (s.appKeySent) "Cloudflare does not accept the app key; check it in Settings."
            else "Cloudflare's browser check stops this app. Enter the server's app key in Settings."
        ConnectionState.Replaced -> "This phone's connection was taken over by another one."
        is ConnectionState.Refused -> "The server refused this phone: ${s.reason}"
        is ConnectionState.Unavailable -> "Chat works. Your devices and live notifications need a newer AgentHub server."
    }
    Text(
        text,
        Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.secondaryContainer).padding(horizontal = 16.dp, vertical = 6.dp),
        style = MaterialTheme.typography.bodySmall,
    )
}

fun parseColor(hex: String): Color? = try {
    Color(android.graphics.Color.parseColor(hex))
} catch (_: IllegalArgumentException) {
    null
}
