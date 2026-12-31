package com.agenthub.kit

class TooManyAttachmentsException(val limit: Int) : Exception("A message can carry at most $limit files.")

/**
 * The files chosen for the next message, each uploading, uploaded or failed. A message can be sent once nothing is
 * still uploading; failed files are left out and stay visible until removed.
 */
data class AttachmentTray(val items: List<Item> = emptyList()) {
    sealed interface State {
        data class Uploading(val sentBytes: Long) : State
        data class Uploaded(val attachmentId: String) : State
        data class Failed(val message: String) : State
    }

    /** `key` is chosen by the app (for example the picked file's content URI) and names the item while it exists. */
    data class Item(val key: String, val name: String, val sizeBytes: Long, val state: State)

    val isUploading: Boolean get() = items.any { it.state is State.Uploading }

    val attachmentIds: List<String> get() = items.mapNotNull { (it.state as? State.Uploaded)?.attachmentId }

    fun added(key: String, name: String, sizeBytes: Long): AttachmentTray {
        if (items.size >= LIMIT) throw TooManyAttachmentsException(LIMIT)
        return copy(items = items + Item(key, name, sizeBytes, State.Uploading(0)))
    }

    fun progressed(key: String, sentBytes: Long) = updated(key) {
        if (it.state is State.Uploading) it.copy(state = State.Uploading(sentBytes)) else it
    }

    fun uploaded(key: String, attachmentId: String) = updated(key) { it.copy(state = State.Uploaded(attachmentId)) }

    fun failed(key: String, message: String) = updated(key) { it.copy(state = State.Failed(message)) }

    fun removed(key: String) = copy(items = items.filterNot { it.key == key })

    fun withoutSent() = copy(items = items.filterNot { it.state is State.Uploaded })

    private fun updated(key: String, change: (Item) -> Item) = copy(items = items.map { if (it.key == key) change(it) else it })

    companion object {
        /** The server's limit per message (README, "Chat attachments and downloads"). */
        const val LIMIT = 10
    }
}
