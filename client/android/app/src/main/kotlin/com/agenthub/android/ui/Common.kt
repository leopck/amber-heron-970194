package com.agenthub.android.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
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
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.agenthub.kit.CoreException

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
        is Load.Failed -> Column(
            Modifier.fillMaxSize().padding(24.dp),
            verticalArrangement = Arrangement.Center,
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Text(load.message, color = MaterialTheme.colorScheme.error)
            TextButton(onClick = loader::retry) { Text("Try again") }
        }
        is Load.Ready -> content(load.value)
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
