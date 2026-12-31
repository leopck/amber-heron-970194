package com.agenthub.android.ui

import androidx.lifecycle.ViewModel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

sealed interface Screen {
    data object Home : Screen
    data class Conversations(val projectId: String, val projectName: String) : Screen
    data class Chat(val projectId: String, val conversationId: String, val title: String) : Screen
    data object Search : Screen
    data object House : Screen
    data object Devices : Screen
    data class Remote(val deviceId: String, val deviceName: String, val control: Boolean) : Screen
    data object Settings : Screen
}

/** Where the person is in the app: a stack of screens, kept across configuration changes. */
class Navigation : ViewModel() {
    private val stack = ArrayDeque<Screen>(listOf(Screen.Home))
    private val _current = MutableStateFlow<Screen>(Screen.Home)
    val current: StateFlow<Screen> = _current.asStateFlow()

    val canGoBack: Boolean get() = stack.size > 1

    fun open(screen: Screen) {
        if (stack.last() == screen) return
        stack.addLast(screen)
        _current.value = screen
    }

    fun back() {
        if (stack.size > 1) stack.removeLast()
        _current.value = stack.last()
    }

    fun home() {
        stack.clear()
        stack.addLast(Screen.Home)
        _current.value = Screen.Home
    }
}
