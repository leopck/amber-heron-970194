package com.agenthub.android.ui.chat

import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.AssistChip
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import com.agenthub.android.app
import com.agenthub.android.ui.BackBar
import com.agenthub.android.ui.Navigation
import com.agenthub.android.ui.Screen
import com.agenthub.android.ui.rememberReach
import com.agenthub.kit.AttachmentTray
import com.agenthub.kit.ChatRow
import com.agenthub.kit.ChatRowId
import com.agenthub.kit.ConversationState
import com.agenthub.kit.CoreApi
import com.agenthub.kit.model.Part

@Composable
fun ChatScreen(core: CoreApi, screen: Screen.Chat, navigation: Navigation) {
    val app = LocalContext.current.app
    val model = viewModel(key = screen.conversationId) { ChatViewModel(app, core, screen.conversationId) }
    val state by model.state.collectAsStateWithLifecycle()
    val error by model.error.collectAsStateWithLifecycle()

    // Notifications for the conversation on screen are not posted.
    DisposableEffect(screen.conversationId) {
        app.connection.visibleConversation = screen.conversationId
        onDispose { if (app.connection.visibleConversation == screen.conversationId) app.connection.visibleConversation = null }
    }

    val reach = rememberReach(core)
    Scaffold(
        topBar = { BackBar(screen.title.ifEmpty { "Conversation" }, navigation) },
        bottomBar = { Composer(model, sendingOff = reach.message) },
    ) { padding ->
        ChatList(core, state, model, Modifier.padding(padding))
    }
    error?.let { message ->
        AlertDialog(
            onDismissRequest = model::dismissError,
            confirmButton = { TextButton(onClick = model::dismissError) { Text("OK") } },
            text = { Text(message) },
        )
    }
}

/**
 * One row per Markdown block, newest at the bottom. The list is laid out from the bottom (reverse layout), so a
 * growing answer stays anchored where the person reads and scrolling up to read is never pulled back down.
 */
@Composable
fun ChatList(core: CoreApi, state: ConversationState, model: ChatViewModel, modifier: Modifier = Modifier) {
    val rows = state.rows.asReversed()
    val listState = rememberLazyListState()
    FollowNewest(listState, newestKey = rows.firstOrNull()?.id?.toString())
    LazyColumn(
        modifier.fillMaxSize().testTag("chat"),
        state = listState,
        reverseLayout = true,
        verticalArrangement = Arrangement.spacedBy(6.dp),
        contentPadding = androidx.compose.foundation.layout.PaddingValues(horizontal = 16.dp, vertical = 12.dp),
    ) {
        items(rows, key = { it.id.toString() }, contentType = { it.id::class }) { row ->
            ChatRowView(core, state, row, model)
        }
    }
}

/**
 * Rows added below the newest one (a sent prompt, an answer starting) come into view while the person stays at the
 * bottom. The list keeps its first visible row in place by key, so without this they would appear off-screen;
 * someone who scrolled up to read stays where they are. Whether to follow is decided when a scroll ends (by hand or
 * by this), never by the insertion itself.
 */
@Composable
private fun FollowNewest(listState: LazyListState, newestKey: String?) {
    var follow by remember { mutableStateOf(true) }
    LaunchedEffect(listState) {
        // In a reversed list "backward" is towards the newest row at the bottom.
        snapshotFlow { listState.isScrollInProgress }.collect { scrolling -> if (!scrolling) follow = !listState.canScrollBackward }
    }
    LaunchedEffect(newestKey) {
        if (follow && newestKey != null) listState.scrollToItem(0)
    }
}

@Composable
private fun ChatRowView(core: CoreApi, state: ConversationState, row: ChatRow, model: ChatViewModel) {
    when (val id = row.id) {
        ChatRowId.Earlier -> {
            LaunchedEffect(state.turns.firstOrNull()?.id) { model.loadEarlier() }
            Text("Loading earlier messages…", Modifier.fillMaxWidth().padding(8.dp), style = MaterialTheme.typography.bodySmall)
        }
        is ChatRowId.Prompt -> state.turn(id.turn)?.let { turn ->
            Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.End) {
                Text(
                    turn.prompt,
                    Modifier.background(MaterialTheme.colorScheme.primaryContainer, RoundedCornerShape(14.dp)).padding(12.dp),
                    style = MaterialTheme.typography.bodyLarge,
                )
                turn.attachments.forEach { Text("📎 ${it.name}", style = MaterialTheme.typography.bodySmall) }
            }
        }
        is ChatRowId.Header -> state.response(id.turn, id.response)?.let { response ->
            Text(
                listOfNotNull(response.label, response.model, statusText(response.status)).joinToString(" · "),
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        is ChatRowId.Block -> state.block(id)?.let { block ->
            BlockView(core, block, state.isQuestionInteractive(id.turn)) { option -> model.send(option) }
        }
        is ChatRowId.Tool -> (state.response(id.turn, id.response)?.parts?.firstOrNull { it.id == id.part })?.let { ToolView(it) }
        is ChatRowId.Question -> Unit
        is ChatRowId.Footer -> state.response(id.turn, id.response)?.let { response ->
            val error = response.error
            if (error != null) {
                Text(error, color = MaterialTheme.colorScheme.error)
            } else {
                OutlinedButton(onClick = { model.cancel(id.turn) }, modifier = Modifier.testTag("stop")) { Text("Stop") }
            }
        }
        is ChatRowId.Files -> state.turn(id.turn)?.let { turn ->
            Text("Files: " + turn.files.joinToString(", "), style = MaterialTheme.typography.bodySmall)
        }
    }
}

@Composable
private fun ToolView(part: Part) {
    var open by rememberSaveable(part.id) { mutableStateOf(false) }
    Column(
        Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surfaceVariant, RoundedCornerShape(8.dp))
            .clickable { open = !open }.padding(8.dp),
    ) {
        when (part) {
            is Part.Tool -> {
                Text("${part.name} ${part.input}".trim(), style = MaterialTheme.typography.labelMedium, maxLines = if (open) Int.MAX_VALUE else 1)
                if (open && part.output.isNotEmpty()) Text(part.output, style = MaterialTheme.typography.bodySmall)
            }
            is Part.Thinking -> Text(part.text, style = MaterialTheme.typography.bodySmall, maxLines = if (open) Int.MAX_VALUE else 2)
            is Part.Other -> Text(part.summary, style = MaterialTheme.typography.bodySmall)
            is Part.Text -> Unit
        }
    }
}

private fun statusText(status: com.agenthub.kit.model.Status): String? = when (status) {
    com.agenthub.kit.model.Status.Running -> "answering…"
    com.agenthub.kit.model.Status.Queued -> "waiting"
    com.agenthub.kit.model.Status.Error -> "failed"
    com.agenthub.kit.model.Status.Cancelled -> "stopped"
    com.agenthub.kit.model.Status.Interrupted -> "interrupted"
    else -> null
}

/** `sendingOff`: why nothing can be sent now (the server is out of reach), or null. */
@Composable
private fun Composer(model: ChatViewModel, sendingOff: String?) {
    val tray by model.tray.collectAsStateWithLifecycle()
    val accounts by model.accounts.collectAsStateWithLifecycle()
    val selected by model.selected.collectAsStateWithLifecycle()
    var text by rememberSaveable { mutableStateOf("") }
    var choosing by remember { mutableStateOf(false) }
    val pick = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris -> model.attach(uris) }

    Column(Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surface).navigationBarsPadding().imePadding().padding(8.dp)) {
        sendingOff?.let {
            Text(
                it, Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 4.dp).testTag("sending-off"),
                color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall,
            )
        }
        if (tray.items.isNotEmpty()) TrayRow(tray, model::removeAttachment)
        Row(verticalAlignment = Alignment.CenterVertically) {
            IconButton(onClick = { pick.launch(arrayOf("*/*")) }) { Icon(Icons.Default.Add, "Attach files") }
            OutlinedTextField(
                text, { text = it }, Modifier.weight(1f).testTag("prompt"),
                placeholder = { Text("Message") }, maxLines = 6,
            )
            IconButton(
                onClick = { if (model.send(text)) text = "" },
                enabled = sendingOff == null && !tray.isUploading && (text.isNotBlank() || tray.attachmentIds.isNotEmpty()),
                modifier = Modifier.testTag("send"),
            ) { Icon(Icons.AutoMirrored.Filled.Send, "Send") }
        }
        if (accounts.size > 1) {
            Row {
                TextButton(onClick = { choosing = true }) { Text(selected?.label ?: "Choose an agent") }
                DropdownMenu(expanded = choosing, onDismissRequest = { choosing = false }) {
                    accounts.forEach { account ->
                        DropdownMenuItem(text = { Text(account.label) }, onClick = { model.select(account); choosing = false })
                    }
                }
            }
        }
    }
}

@Composable
private fun TrayRow(tray: AttachmentTray, onRemove: (String) -> Unit) {
    LazyRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        items(tray.items, key = { it.key }) { item ->
            Column {
                AssistChip(
                    onClick = { onRemove(item.key) },
                    label = {
                        Text(
                            when (val s = item.state) {
                                is AttachmentTray.State.Failed -> "${item.name}: ${s.message}"
                                else -> item.name
                            },
                            maxLines = 1,
                        )
                    },
                    trailingIcon = { Icon(Icons.Default.Close, "Remove") },
                )
                val uploading = item.state as? AttachmentTray.State.Uploading
                if (uploading != null && item.sizeBytes > 0) {
                    LinearProgressIndicator(progress = { uploading.sentBytes.toFloat() / item.sizeBytes })
                }
            }
        }
    }
}
