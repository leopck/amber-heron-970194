package com.agenthub.android.ui.remote

import android.graphics.Bitmap
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalViewConfiguration
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import com.agenthub.android.app
import com.agenthub.android.ui.BackBar
import com.agenthub.android.ui.Navigation
import com.agenthub.android.ui.Screen
import com.agenthub.kit.AssistState
import com.agenthub.kit.CoreApi
import com.agenthub.kit.CoreEvent
import com.agenthub.kit.CoreException
import com.agenthub.kit.InputBatcher
import com.agenthub.kit.PixelSize
import com.agenthub.kit.RemoteInput
import com.agenthub.kit.RemoteScreen
import com.agenthub.kit.RemoteViewport
import com.agenthub.kit.ScreenPatch
import com.agenthub.kit.SoftKeyboard
import com.agenthub.kit.ViewSize
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * Another device's screen: pictures as they change, touches turned into its mouse and keyboard (when controlling),
 * and the live assistant working on it, with its Stop button always on screen while it may act.
 */
@Composable
fun RemoteDeviceScreen(core: CoreApi, screen: Screen.Remote, navigation: Navigation) {
    val app = LocalContext.current.app
    var remote by remember { mutableStateOf<RemoteScreen?>(null) }
    var ended by remember { mutableStateOf<String?>(null) }
    val frame = remember { mutableIntStateOf(0) }
    var bitmap by remember { mutableStateOf<Bitmap?>(null) }
    val batcher = remember { InputBatcher() }

    LaunchedEffect(screen) {
        try {
            val opened = core.openDevice(screen.deviceId, screen.control)
            bitmap = Bitmap.createBitmap(opened.screen.width, opened.screen.height, Bitmap.Config.ARGB_8888)
            remote = opened
        } catch (e: CoreException) {
            ended = e.message
        }
    }
    DisposableEffect(Unit) { onDispose { remote?.close() } }

    // Pictures: patches are converted off the main thread and copied into the bitmap on it, then acknowledged.
    LaunchedEffect(remote) {
        val opened = remote ?: return@LaunchedEffect
        app.connection.events.collect { event ->
            when {
                event is CoreEvent.Picture && event.session == opened.session -> {
                    val patches = withContext(Dispatchers.Default) { opened.takeChanges().map(::toArgb) }
                    val target = bitmap ?: return@collect
                    for ((patch, pixels) in patches) target.setPixels(pixels, 0, patch.width, patch.x, patch.y, patch.width, patch.height)
                    frame.intValue += 1
                    opened.presented()
                }
                event is CoreEvent.ScreenResized && event.session == opened.session ->
                    bitmap = Bitmap.createBitmap(event.screen.width, event.screen.height, Bitmap.Config.ARGB_8888)
                event is CoreEvent.SessionClosed && event.session == opened.session -> ended = event.reason
            }
        }
    }

    // Input: gathered between frames and sent once per frame.
    LaunchedEffect(remote) {
        val opened = remote ?: return@LaunchedEffect
        while (true) {
            androidx.compose.runtime.withFrameNanos { }
            if (!batcher.isEmpty) opened.input(batcher.drain())
        }
    }

    Scaffold(topBar = { BackBar(screen.deviceName, navigation) }) { padding ->
        Column(Modifier.padding(padding).fillMaxSize()) {
            Box(Modifier.weight(1f).fillMaxWidth().background(Color.Black)) {
                val shown = bitmap
                val opened = remote
                when {
                    ended != null -> Text("Ended: $ended", Modifier.align(Alignment.Center), color = Color.White)
                    shown == null || opened == null -> Text("Connecting to ${screen.deviceName}…", Modifier.align(Alignment.Center), color = Color.White)
                    else -> RemoteCanvas(shown, frame.intValue, opened, batcher)
                }
            }
            val opened = remote
            if (opened != null && opened.control && ended == null) KeyboardBar(batcher)
            AssistPanel(core, screen.deviceId)
        }
    }
}

/** BGRA bytes are ARGB ints in little-endian order, which is what Bitmap.setPixels takes. */
private fun toArgb(patch: ScreenPatch): Pair<ScreenPatch, IntArray> {
    val pixels = IntArray(patch.width * patch.height)
    ByteBuffer.wrap(patch.bgra).order(ByteOrder.LITTLE_ENDIAN).asIntBuffer().get(pixels)
    return patch to pixels
}

@Composable
private fun RemoteCanvas(bitmap: Bitmap, frame: Int, remote: RemoteScreen, batcher: InputBatcher) {
    val image = remember(bitmap) { bitmap.asImageBitmap() }
    var viewport by remember(bitmap) { mutableStateOf(RemoteViewport(PixelSize(bitmap.width, bitmap.height), ViewSize(1f, 1f))) }
    val touchSlop = LocalViewConfiguration.current.touchSlop
    Canvas(
        Modifier.fillMaxSize().testTag("remote-screen")
            .onSizeChanged { viewport = viewport.copy(bounds = ViewSize(it.width.toFloat(), it.height.toFloat())) }
            .remoteGestures(
                control = remote.control,
                touchSlopPx = touchSlop,
                viewport = { viewport },
                onViewport = { viewport = it },
                onInput = batcher::appendAll,
            ),
    ) {
        frame // read so that a new picture draws again
        val rect = viewport.pictureFrame
        drawImage(
            image,
            srcOffset = IntOffset.Zero,
            srcSize = IntSize(bitmap.width, bitmap.height),
            dstOffset = IntOffset(rect.left.toInt(), rect.top.toInt()),
            dstSize = IntSize(rect.width.toInt(), rect.height.toInt()),
        )
    }
}

/** Typing on the remote device: text goes over as text, Return, Tab and Backspace as keys. */
@Composable
private fun KeyboardBar(batcher: InputBatcher) {
    var text by rememberSaveable { mutableStateOf("") }
    Row(Modifier.fillMaxWidth().padding(8.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        OutlinedTextField(text, { text = it }, Modifier.weight(1f), placeholder = { OneLine("Type on the device") }, singleLine = true)
        Button(onClick = { batcher.appendAll(SoftKeyboard.events(text)); text = "" }) { Text("Type") }
        KeyButton("⏎", "Return") { batcher.appendAll(RemoteInput.press("Enter")) }
        KeyButton("⌫", "Backspace") { batcher.appendAll(SoftKeyboard.deleteBackward) }
    }
}

/** A key as a compact button, so the text field keeps most of a phone's width. */
@Composable
private fun KeyButton(glyph: String, name: String, onClick: () -> Unit) {
    IconButton(onClick = onClick, modifier = Modifier.semantics { contentDescription = name }) {
        Text(glyph, style = MaterialTheme.typography.titleLarge)
    }
}

@Composable
private fun OneLine(text: String) = Text(text, maxLines = 1, overflow = TextOverflow.Ellipsis)

/** The live assistant on that device: instructions, what it says and does, and a Stop button while it may act. */
@Composable
private fun AssistPanel(core: CoreApi, deviceId: String) {
    val app = LocalContext.current.app
    val scope = rememberCoroutineScope()
    var assistId by remember { mutableStateOf<String?>(null) }
    var state by remember { mutableStateOf(AssistState()) }
    var instruction by rememberSaveable { mutableStateOf("") }
    var error by remember { mutableStateOf<String?>(null) }

    LaunchedEffect(Unit) {
        app.connection.events.collect { event ->
            if (event is CoreEvent.Assist && event.assist == assistId) state = state.on(event.event)
        }
    }
    DisposableEffect(Unit) { onDispose { assistId?.let { id -> runCatchingCore { core.assistStop(id) } } } }

    Column(Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surfaceVariant).navigationBarsPadding().imePadding().padding(8.dp)) {
        val active = assistId != null && state.canStop
        if (assistId != null) {
            Text(
                when (state.phase) {
                    AssistState.Phase.Starting -> "The assistant is starting…"
                    AssistState.Phase.Working -> "The assistant is working" + (state.lastAction?.let { " ($it)" } ?: "")
                    AssistState.Phase.Listening -> "The assistant waits for your next instruction"
                    AssistState.Phase.Stopped -> "The assistant stopped" + (state.stopReason?.let { ": $it" } ?: "")
                },
                style = MaterialTheme.typography.labelMedium,
            )
            if (state.said.isNotEmpty()) Text(state.said.takeLast(400), style = MaterialTheme.typography.bodySmall, maxLines = 4)
        }
        (error ?: state.error)?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            OutlinedTextField(instruction, { instruction = it }, Modifier.weight(1f), placeholder = { OneLine("Tell the assistant what to do") }, singleLine = true)
            Button(onClick = {
                val text = instruction.trim()
                if (text.isEmpty()) return@Button
                instruction = ""
                scope.launch {
                    try {
                        val current = assistId
                        if (current != null && state.canStop) core.assistSay(current, text)
                        else {
                            state = AssistState()
                            assistId = core.assistStart(deviceId, text)
                        }
                        state = state.instructed()
                        error = null
                    } catch (e: CoreException) {
                        error = e.message
                    }
                }
            }) { Text("Ask") }
            if (active) {
                Button(
                    onClick = { assistId?.let { id -> runCatchingCore { core.assistStop(id) } } },
                    colors = androidx.compose.material3.ButtonDefaults.buttonColors(containerColor = MaterialTheme.colorScheme.error),
                    modifier = Modifier.testTag("assist-stop"),
                ) { Text("Stop") }
            }
        }
    }
}

private inline fun runCatchingCore(block: () -> Unit) {
    try {
        block()
    } catch (e: CoreException) {
        android.util.Log.i("AgentHub", "Assistant: ${e.message}")
    }
}
