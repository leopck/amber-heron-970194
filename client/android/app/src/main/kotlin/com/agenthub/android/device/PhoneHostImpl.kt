package com.agenthub.android.device

import android.content.Context
import android.graphics.Point
import android.hardware.display.DisplayManager
import android.os.SystemClock
import android.view.Display
import com.agenthub.android.Settings
import com.agenthub.android.app
import com.agenthub.kit.CallAnswer
import com.agenthub.kit.FrameSink
import com.agenthub.kit.PhoneHost
import com.agenthub.kit.PixelSize
import com.agenthub.kit.RemoteInput
import com.agenthub.kit.control.Call
import com.agenthub.kit.control.CaptureGeometry
import com.agenthub.kit.control.HostingIndicator
import com.agenthub.kit.control.InjectionRefusedException
import com.agenthub.kit.control.ViewerInputPlanner
import com.agenthub.kit.model.SessionInfo
import com.agenthub.kit.model.SessionKind
import java.util.concurrent.Executors

/**
 * This phone as a device of its owner (crates/core's DeviceHost): its screen through MediaProjection with consent for
 * every sharing session, input and agents' calls through the control service. Viewer input is carried out on a
 * thread of its own, in order, so a slow gesture never holds up the core.
 */
class PhoneHostImpl(context: Context, private val settings: Settings) : PhoneHost {
    private val context = context.applicationContext
    private val inputThread = Executors.newSingleThreadExecutor { Thread(it, "viewer-input") }
    private val agent = AgentWork(this.context)

    @Volatile
    private var geometry = CaptureGeometry.forDisplay(displaySize())

    @Volatile
    private var viewerInput = ViewerInputPlanner(geometry)

    private var capture: ScreenCapture? = null

    init {
        PersonTookOver.listen { atMs ->
            agent.personTookOver(atMs)
            context.app.connection.core.value?.stopAgents()
        }
    }

    override fun screen(): PixelSize {
        geometry = CaptureGeometry.forDisplay(displaySize())
        viewerInput = ViewerInputPlanner(geometry)
        return geometry.capture
    }

    override fun startCapture(sink: FrameSink) {
        if (!settings.allowControl) throw ScreenShareRefusedException("Allow control is off on this phone")
        val viewer = context.app.connection.core.value?.hostedSessions()?.lastOrNull { it.kind != SessionKind.Agent }?.from ?: "Another device"
        Gates.injection.shareScreen(askConsent = { ScreenShareConsent.request(context, viewer) }) { grant ->
            val projection = DeviceConnectionService.beginProjection(context, grant)
            val started = ScreenCapture(context, projection, geometry, sink) { onSharingEndedBySystem() }
            synchronized(this) { capture = started }
            started.start()
        }
    }

    override fun stopCapture() {
        Gates.injection.sharingEnded()
        val stopping = synchronized(this) { capture.also { capture = null } } ?: return
        // Not a mediaProjection service any more before the projection stops: Android refuses that type after.
        DeviceConnectionService.endProjection()
        stopping.stop()
    }

    override fun input(events: List<RemoteInput>) {
        val planner = viewerInput
        inputThread.execute {
            val service = ControlService.instance ?: return@execute
            for (event in events) {
                try {
                    Gates.injection.checkViewer()
                } catch (e: InjectionRefusedException) {
                    android.util.Log.i("AgentHub", "Viewer input refused: ${e.message}")
                    return@execute
                }
                for (step in planner.plan(event, SystemClock.uptimeMillis())) {
                    try {
                        service.perform(step)
                    } catch (e: ControlUnavailableException) {
                        android.util.Log.i("AgentHub", "Viewer input not carried out: ${e.message}")
                    } catch (e: InjectionRefusedException) {
                        android.util.Log.i("AgentHub", "Viewer input refused: ${e.message}")
                    }
                }
            }
        }
    }

    override fun call(call: Call, cancelled: () -> Boolean): CallAnswer = agent.run(call, geometry, cancelled)

    override fun sessionChanged(sessions: List<SessionInfo>) {
        // From the sessions themselves: the core updates CoreConnection's `hosting` only after this call returns.
        ControlService.instance?.updateOverlay(HostingIndicator.of(sessions))
        if (sessions.none { it.kind != SessionKind.Agent }) inputThread.execute { viewerInput.release(SystemClock.uptimeMillis()) }
    }

    /** The person ended sharing from Android's own controls: the viewers' sessions end too. */
    private fun onSharingEndedBySystem() {
        Gates.injection.sharingEnded()
        synchronized(this) { capture = null }
        DeviceConnectionService.endProjection()
        val core = context.app.connection.core.value ?: return
        core.hostedSessions().filter { it.kind != SessionKind.Agent }.forEach { core.endHostedSession(it.id) }
    }

    /**
     * The whole display as it is turned now, in the pixels gestures and window bounds use (which differ from the
     * panel's own when the person chose a lower resolution).
     */
    @Suppress("DEPRECATION") // getRealSize's replacement needs an activity; this runs without one.
    private fun displaySize(): PixelSize {
        val display = context.getSystemService(DisplayManager::class.java).getDisplay(Display.DEFAULT_DISPLAY)
        return Point().also(display::getRealSize).let { PixelSize(it.x, it.y) }
    }
}

/** A person touched the screen or pressed a key while the control service watched: agents stop at once. */
object PersonTookOver {
    private val listeners = java.util.concurrent.CopyOnWriteArrayList<(Long) -> Unit>()

    fun listen(listener: (atMs: Long) -> Unit) {
        listeners += listener
    }

    fun signal() {
        val now = SystemClock.uptimeMillis()
        listeners.forEach { it(now) }
    }
}
