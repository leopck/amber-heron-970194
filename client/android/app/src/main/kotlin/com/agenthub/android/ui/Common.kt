package com.agenthub.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MutableIntState
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.agenthub.android.app
import com.agenthub.kit.CoreApi
import com.agenthub.kit.CoreException
import com.agenthub.kit.ListPage
import com.agenthub.kit.Reach
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** Something loaded from the core: still loading, there, or failed with a message a person can read. */
sealed interface Load<out T> {
    data object Loading : Load<Nothing>
    data class Ready<T>(val value: T) : Load<T>
    data class Failed(val message: String) : Load<Nothing>
}

/** Loads once per `key`, and again when `retry` is called. */
class Loader<T>(private val state: MutableState<Load<T>>, private val attempt: MutableIntState) {
    val value: Load<T> get() = state.value
    fun retry() {
        attempt.intValue += 1
    }
}

@Composable
fun <T> rememberLoad(key: Any?, load: suspend () -> T): Loader<T> {
    val state = remember(key) { mutableStateOf<Load<T>>(Load.Loading) }
    val attempt = remember(key) { mutableIntStateOf(0) }
    LaunchedEffect(key, attempt.intValue) {
        state.value = Load.Loading
        state.value = try {
            Load.Ready(load())
        } catch (e: CoreException) {
            Load.Failed(e.message ?: "AgentHub failed")
        }
    }
    return remember(key) { Loader(state, attempt) }
}

@Composable
fun <T> LoadView(loader: Loader<T>, content: @Composable (T) -> Unit) {
    when (val load = loader.value) {
        Load.Loading -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
        is Load.Failed -> MessagePage(load.message, loader::retry)
        is Load.Ready -> content(load.value)
    }
}

/** Only a message, with Try again under it. */
@Composable
fun MessagePage(message: String, onTryAgain: () -> Unit) {
    Column(
        Modifier.fillMaxSize().padding(24.dp),
        verticalArrangement = Arrangement.Center,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(message, color = MaterialTheme.colorScheme.error)
        TextButton(onClick = onTryAgain) { Text("Try again") }
    }
}

/** How often the server is asked whether it can be reached while it cannot (the desktop's PROBE_INTERVAL). */
private const val PROBE_INTERVAL_MS = 10_000L

/** Whether the server can be reached; while it cannot, it is asked again every [PROBE_INTERVAL_MS]. */
@Composable
fun rememberReach(core: CoreApi): Reach {
    val connection = LocalContext.current.app.connection
    val reach by connection.reach.collectAsStateWithLifecycle()
    LaunchedEffect(core, reach) {
        if (reach == Reach.Reachable) return@LaunchedEffect
        while (true) {
            delay(PROBE_INTERVAL_MS)
            connection.checkReach(core)
        }
    }
    return reach
}

/**
 * A list the core answers from the store while the server is out of reach: shown with the reason above it and Try
 * again beside it, or only the reason when nothing is stored. Loaded again once the server can be reached.
 */
@Composable
fun <T> StoredListView(core: CoreApi, loader: Loader<List<T>>, content: @Composable (List<T>) -> Unit) {
    val connection = LocalContext.current.app.connection
    val scope = rememberCoroutineScope()
    val reach = rememberReach(core)
    val reachable = reach == Reach.Reachable
    var wasReachable by remember { mutableStateOf(reachable) }
    LaunchedEffect(reachable) {
        if (reachable && !wasReachable) loader.retry()
        wasReachable = reachable
    }
    val tryAgain = {
        loader.retry()
        scope.launch { connection.checkReach(core) }
        Unit
    }
    LoadView(loader) { list ->
        when (val page = ListPage.of(list, reach)) {
            is ListPage.Message -> MessagePage(page.message, tryAgain)
            is ListPage.Items -> Column {
                page.notice?.let { ReachNotice(it, tryAgain) }
                content(page.items)
            }
        }
    }
}

/** Why the list is the stored one, with Try again beside it. */
@Composable
private fun ReachNotice(message: String, onTryAgain: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.errorContainer).padding(start = 16.dp, end = 4.dp, top = 4.dp, bottom = 4.dp)
            .testTag("reach-notice"),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(message, Modifier.weight(1f), color = MaterialTheme.colorScheme.onErrorContainer, style = MaterialTheme.typography.bodySmall)
        TextButton(onClick = onTryAgain, modifier = Modifier.testTag("reach-try-again")) { Text("Try again") }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun BackBar(title: String, navigation: Navigation, actions: @Composable () -> Unit = {}) {
    TopAppBar(
        title = { Text(title, maxLines = 1) },
        navigationIcon = {
            IconButton(onClick = navigation::back) { Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back") }
        },
        actions = { actions() },
    )
}
