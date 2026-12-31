package com.agenthub.android.ui.chat

import android.app.Application
import android.net.Uri
import android.provider.OpenableColumns
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import com.agenthub.android.app
import com.agenthub.kit.AttachmentTray
import com.agenthub.kit.ConversationState
import com.agenthub.kit.CoreApi
import com.agenthub.kit.CoreEvent
import com.agenthub.kit.CoreException
import com.agenthub.kit.Reach
import com.agenthub.kit.TooManyAttachmentsException
import com.agenthub.kit.model.Account
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File

/**
 * One open conversation: its turns and rows (kit's ConversationState), the composer's attachments and accounts.
 * Turn events are folded in off the main thread; the list only re-lays out rows whose version changed.
 */
class ChatViewModel(application: Application, private val core: CoreApi, val conversationId: String) : AndroidViewModel(application) {
    private val _state = MutableStateFlow(ConversationState.empty(conversationId))
    val state: StateFlow<ConversationState> = _state.asStateFlow()

    private val _tray = MutableStateFlow(AttachmentTray())
    val tray: StateFlow<AttachmentTray> = _tray.asStateFlow()

    private val _accounts = MutableStateFlow<List<Account>>(emptyList())
    val accounts: StateFlow<List<Account>> = _accounts.asStateFlow()

    private val _selected = MutableStateFlow<Account?>(null)
    val selected: StateFlow<Account?> = _selected.asStateFlow()

    private val _error = MutableStateFlow<String?>(null)
    val error: StateFlow<String?> = _error.asStateFlow()

    private var loadingEarlier = false

    init {
        viewModelScope.launch(Dispatchers.Default) {
            application.app.connection.events.collect { event ->
                when (event) {
                    is CoreEvent.ConversationNewest -> if (event.conversationId == conversationId) _state.update { it.withNewest(event.page) }
                    is CoreEvent.TurnChanged -> if (event.conversationId == conversationId) _state.update { it.withTurn(event.turn) }
                    else -> Unit
                }
            }
        }
        guarded {
            val page = core.openConversation(conversationId)
            _state.update { it.withNewest(page) }
        }
        // The agents come with meta, which the core never answers from the store: asked again once the server can
        // be reached, and a failure for want of the server is said by the composer, not as an error.
        viewModelScope.launch {
            connection.reach.collect { reach -> if (reach == Reach.Reachable && _accounts.value.isEmpty()) loadAccounts() }
        }
    }

    private val connection get() = getApplication<Application>().app.connection

    private suspend fun loadAccounts() {
        try {
            val accounts = connection.reaching { core.meta() }.accounts
            _accounts.value = accounts
            if (_selected.value == null) _selected.value = accounts.firstOrNull()
        } catch (e: CoreException) {
            if (Reach.of(e) == Reach.Reachable) _error.value = e.message
        }
    }

    fun select(account: Account) {
        _selected.value = account
    }

    fun loadEarlier() {
        val first = _state.value.turns.firstOrNull() ?: return
        if (loadingEarlier || !_state.value.hasEarlier) return
        loadingEarlier = true
        viewModelScope.launch {
            try {
                val page = core.earlierTurns(conversationId, first.id)
                _state.update { it.withEarlier(page) }
            } catch (e: CoreException) {
                // Out of reach the core gives what is stored; beyond that the composer already says why.
                if (Reach.of(e) == Reach.Reachable) _error.value = e.message
            } finally {
                loadingEarlier = false
            }
        }
    }

    /** Sends the prompt with the uploaded files; false when there is nothing to send yet. */
    fun send(prompt: String): Boolean {
        val tray = _tray.value
        if (connection.reach.value != Reach.Reachable) return false
        if (tray.isUploading || (prompt.isBlank() && tray.attachmentIds.isEmpty())) return false
        val accounts = listOfNotNull(_selected.value)
        guarded {
            val turn = core.send(conversationId, prompt.trim(), accounts, tray.attachmentIds)
            _tray.update { it.withoutSent() }
            _state.update { it.withTurn(turn) }
        }
        return true
    }

    fun cancel(turnId: String) = guarded { core.cancel(turnId) }

    /** Adds picked files: each is copied into the app's cache (content URIs cannot be read by the core) and uploaded. */
    fun attach(uris: List<Uri>) {
        val resolver = getApplication<Application>().contentResolver
        for (uri in uris) {
            val (name, size) = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)?.use { c ->
                if (c.moveToFirst()) (c.getString(0) ?: "file") to c.getLong(1) else "file" to 0L
            } ?: ("file" to 0L)
            val key = uri.toString()
            try {
                _tray.update { it.added(key, name, size) }
            } catch (e: TooManyAttachmentsException) {
                _error.value = e.message
                return
            }
            viewModelScope.launch {
                try {
                    val file = withContext(Dispatchers.IO) { copyToCache(uri, name) }
                    val attachment = core.upload(conversationId, file.path) { sent -> _tray.update { it.progressed(key, sent) } }
                    _tray.update { it.uploaded(key, attachment.id) }
                    withContext(Dispatchers.IO) { file.delete() }
                } catch (e: CoreException) {
                    _tray.update { it.failed(key, e.message ?: "Upload failed") }
                } catch (e: java.io.IOException) {
                    _tray.update { it.failed(key, e.message ?: "The file could not be read") }
                }
            }
        }
    }

    fun removeAttachment(key: String) = _tray.update { it.removed(key) }

    fun dismissError() {
        _error.value = null
    }

    private fun copyToCache(uri: Uri, name: String): File {
        val dir = File(getApplication<Application>().cacheDir, "uploads").apply { mkdirs() }
        val target = File.createTempFile("up-", "-" + name.replace(Regex("[^A-Za-z0-9._-]"), "_"), dir)
        val input = getApplication<Application>().contentResolver.openInputStream(uri) ?: throw java.io.IOException("The file could not be opened")
        input.use { source -> target.outputStream().use { source.copyTo(it) } }
        return target
    }

    private fun guarded(block: suspend () -> Unit) {
        viewModelScope.launch {
            try {
                block()
            } catch (e: CoreException) {
                _error.value = e.message
            }
        }
    }
}
