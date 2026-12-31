package com.agenthub.android.core

import android.content.Context
import android.content.Intent
import com.agenthub.android.Settings
import com.agenthub.android.device.DeviceConnectionService
import com.agenthub.android.device.Notifications
import com.agenthub.android.device.PhoneHostImpl
import com.agenthub.kit.CoreApi
import com.agenthub.kit.CoreEvent
import com.agenthub.kit.CoreException
import com.agenthub.kit.HostingBlock
import com.agenthub.kit.NotificationVersions
import com.agenthub.kit.Reach
import com.agenthub.kit.ServerAddress
import com.agenthub.kit.control.HostingIndicator
import com.agenthub.kit.model.ConnectionState
import com.agenthub.kit.model.Device
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow

/**
 * The one core client of the app, for the server the person signed in to, and what it last told: the connection,
 * the person's devices and who uses this phone. Events that only matter to an open screen go through [events].
 */
class CoreConnection(private val context: Context, private val settings: Settings) {
    private val _core = MutableStateFlow<CoreApi?>(null)
    val core: StateFlow<CoreApi?> = _core.asStateFlow()

    private val _state = MutableStateFlow<ConnectionState>(ConnectionState.Disabled)
    val state: StateFlow<ConnectionState> = _state.asStateFlow()

    private val _devices = MutableStateFlow<List<Device>>(emptyList())
    val devices: StateFlow<List<Device>> = _devices.asStateFlow()

    private val _hosting = MutableStateFlow<HostingIndicator>(HostingIndicator.Nobody)
    val hosting: StateFlow<HostingIndicator> = _hosting.asStateFlow()

    private val _signedIn = MutableStateFlow(false)
    /** A login is in place; without one the app shows the sign-in screen. */
    val signedIn: StateFlow<Boolean> = _signedIn.asStateFlow()

    private val _reach = MutableStateFlow<Reach>(Reach.Reachable)
    /** Whether the chat's requests get to the server; while not, the lists shown are the stored ones. */
    val reach: StateFlow<Reach> = _reach.asStateFlow()

    // Every turn event carries the whole turn, so one dropped under a burst is healed by the next.
    private val _events = MutableSharedFlow<CoreEvent>(extraBufferCapacity = 512, onBufferOverflow = BufferOverflow.DROP_OLDEST)
    private val notificationVersions = NotificationVersions()
    val events: SharedFlow<CoreEvent> = _events.asSharedFlow()

    /** The conversation on screen; its notifications are not posted. */
    @Volatile
    var visibleConversation: String? = null

    val host = PhoneHostImpl(context, settings)

    private val keyguard = context.getSystemService(android.app.KeyguardManager::class.java)
    private val hostingBlock = HostingBlock(locked = keyguard.isKeyguardLocked)

    init {
        // Screen off and the user switches are only sent to receivers registered at run time.
        val filter = android.content.IntentFilter().apply {
            addAction(Intent.ACTION_SCREEN_OFF)
            addAction(Intent.ACTION_SCREEN_ON)
            addAction(Intent.ACTION_USER_PRESENT)
            addAction(Intent.ACTION_USER_BACKGROUND)
            addAction(Intent.ACTION_USER_FOREGROUND)
        }
        val receiver = object : android.content.BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) {
                when (intent.action) {
                    Intent.ACTION_SCREEN_OFF -> hostingBlock.locked()
                    // Without a screen lock no USER_PRESENT may follow on some phones: the keyguard says it directly.
                    Intent.ACTION_SCREEN_ON -> if (!keyguard.isKeyguardLocked) hostingBlock.unlocked()
                    Intent.ACTION_USER_PRESENT -> hostingBlock.unlocked()
                    Intent.ACTION_USER_BACKGROUND -> hostingBlock.otherUserInFront()
                    Intent.ACTION_USER_FOREGROUND -> hostingBlock.ownUserInFront()
                }
                _core.value?.setHostingBlocked(hostingBlock.reason)
            }
        }
        androidx.core.content.ContextCompat.registerReceiver(context, receiver, filter, androidx.core.content.ContextCompat.RECEIVER_NOT_EXPORTED)
    }

    /** Starts the core for `server`, restoring a saved login. Returns the running core. */
    fun start(server: ServerAddress): CoreApi {
        _core.value?.let { return it }
        val core = CoreBridge.create(
            context = context,
            server = server,
            device = DeviceDescription(settings.deviceId, settings.deviceName, settings.allowControl, settings.allowAgents),
            secrets = KeystoreSecretStore(context),
            host = host,
            onEvent = ::onEvent,
        )
        core.setPowerSaving(context.getSystemService(android.os.PowerManager::class.java).isPowerSaveMode)
        core.setHostingBlocked(hostingBlock.reason)
        _core.value = core
        _signedIn.value = core.isSignedIn()
        if (settings.keepConnected) DeviceConnectionService.start(context)
        return core
    }

    fun signedIn() {
        _signedIn.value = true
        _reach.value = Reach.Reachable
    }

    /**
     * `request` to the server, which must be one the core never answers from the store (its answer or failure is
     * what [reach] becomes).
     */
    suspend fun <T> reaching(request: suspend () -> T): T {
        try {
            return request().also { _reach.value = Reach.Reachable }
        } catch (e: CoreException) {
            _reach.value = Reach.of(e)
            throw e
        }
    }

    /** Asks the server for its meta, which the core never answers from the store, to update [reach]. */
    suspend fun checkReach(core: CoreApi) {
        try {
            reaching { core.meta() }
        } catch (_: CoreException) {
            // The failure is what reach says now; whoever shows reach shows it.
        }
    }

    /** Signed out or the server changed: the core is dropped with its connection. */
    fun stop() {
        (_core.value as? AutoCloseable)?.close()
        _core.value = null
        _signedIn.value = false
        _state.value = ConnectionState.Disabled
        _reach.value = Reach.Reachable
        DeviceConnectionService.stop(context)
    }

    private fun onEvent(event: CoreEvent) {
        when (event) {
            is CoreEvent.Connection -> {
                _state.value = event.state
                Reach.of(event.state)?.let { _reach.value = it }
            }
            is CoreEvent.DevicesChanged -> _devices.value = event.devices
            is CoreEvent.Hosting -> {
                _hosting.value = HostingIndicator.of(event.sessions)
                DeviceConnectionService.update(context)
            }
            // The same notification comes again when its status changes (read, answered, dismissed elsewhere).
            is CoreEvent.NotificationArrived -> when {
                !notificationVersions.note(event.notification) -> Unit
                event.notification.read -> Notifications.cancel(context, event.notification.id.hashCode())
                event.notification.conversationId == null || event.notification.conversationId != visibleConversation ->
                    Notifications.post(context, event.notification)
            }
            CoreEvent.SignedOut -> _signedIn.value = false
            else -> Unit
        }
        _events.tryEmit(event)
    }
}

/** This phone as the `hello` frame describes it. */
data class DeviceDescription(val id: String, val name: String, val allowControl: Boolean, val allowAgents: Boolean)
