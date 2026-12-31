package com.agenthub.kit

import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.truncate

/**
 * One finger on a remote screen. A short touch clicks, holding still clicks the right button, and moving past the
 * touch slop drags with the left button held. The press of a drag starts where the finger first touched, so text
 * selections and window drags begin at the right place.
 */
class OneFingerGesture(
    private val touchSlopPx: Float,
    private val longPressMs: Long = LONG_PRESS_MS,
) {
    private enum class Phase { Idle, Undecided, Dragging, Finished }

    private var phase = Phase.Idle
    private var start = ViewPoint(0f, 0f)
    private var startMs = 0L

    fun down(timeMs: Long, at: ViewPoint) {
        phase = Phase.Undecided
        start = at
        startMs = timeMs
    }

    fun move(timeMs: Long, at: ViewPoint, viewport: RemoteViewport): List<RemoteInput> = when (phase) {
        Phase.Undecided -> when {
            timeMs - startMs >= longPressMs -> rightClick(viewport)
            hypot(at.x - start.x, at.y - start.y) > touchSlopPx -> beginDrag(at, viewport)
            else -> emptyList()
        }
        Phase.Dragging -> listOf(RemoteInput.Move(viewport.remotePoint(at)))
        Phase.Idle, Phase.Finished -> emptyList()
    }

    /** Called on every frame while the finger rests, so a long press fires without waiting for movement. */
    fun hold(timeMs: Long, viewport: RemoteViewport): List<RemoteInput> =
        if (phase == Phase.Undecided && timeMs - startMs >= longPressMs) rightClick(viewport) else emptyList()

    fun up(timeMs: Long, at: ViewPoint, viewport: RemoteViewport): List<RemoteInput> {
        val events = when (phase) {
            Phase.Undecided ->
                if (timeMs - startMs >= longPressMs) rightClick(viewport)
                else RemoteInput.click(viewport.remotePoint(start))
            Phase.Dragging -> listOf(RemoteInput.Up(viewport.remotePoint(at), MouseButton.Left))
            Phase.Idle, Phase.Finished -> emptyList()
        }
        phase = Phase.Idle
        return events
    }

    /** A second finger arrived or the system took the touch: a drag in progress is released where it is. */
    fun cancel(viewport: RemoteViewport, at: ViewPoint): List<RemoteInput> {
        val events = if (phase == Phase.Dragging) listOf(RemoteInput.Up(viewport.remotePoint(at), MouseButton.Left)) else emptyList()
        phase = Phase.Idle
        return events
    }

    private fun beginDrag(at: ViewPoint, viewport: RemoteViewport): List<RemoteInput> {
        phase = Phase.Dragging
        val from = viewport.remotePoint(start)
        return listOf(RemoteInput.Move(from), RemoteInput.Down(from, MouseButton.Left), RemoteInput.Move(viewport.remotePoint(at)))
    }

    private fun rightClick(viewport: RemoteViewport): List<RemoteInput> {
        phase = Phase.Finished
        return RemoteInput.click(viewport.remotePoint(start), MouseButton.Right)
    }

    companion object {
        const val LONG_PRESS_MS = 500L
    }
}

/**
 * Two fingers either scroll the remote screen or zoom and move the local picture. The first clear movement
 * decides, and the decision holds until the fingers lift, so a scroll never turns into a zoom halfway.
 */
class TwoFingerGesture {
    enum class Intent { Undecided, Scroll, Zoom }

    var intent: Intent = Intent.Undecided
        private set

    /** `scale` and the translation are measured from the start of the gesture, in view pixels. */
    fun update(scale: Float, translationX: Float, translationY: Float, scrollThresholdPx: Float): Intent {
        if (intent != Intent.Undecided) return intent
        if (abs(scale - 1f) > ZOOM_THRESHOLD) intent = Intent.Zoom
        else if (hypot(translationX, translationY) > scrollThresholdPx) intent = Intent.Scroll
        return intent
    }

    companion object {
        const val ZOOM_THRESHOLD = 0.08f
    }
}

/** Turns finger movement into whole-pixel wheel steps without losing the fractions of slow movements. */
class ScrollAccumulator {
    private var pendingX = 0f
    private var pendingY = 0f

    /**
     * `dx`/`dy` are the finger movement since the last call, in remote pixels. Content follows the finger, as in any
     * phone list: moving the finger up scrolls down, which is a positive wheel delta.
     */
    fun add(dx: Float, dy: Float): Pair<Int, Int>? {
        pendingX -= dx
        pendingY -= dy
        val wholeX = truncate(pendingX).toInt()
        val wholeY = truncate(pendingY).toInt()
        if (wholeX == 0 && wholeY == 0) return null
        pendingX -= wholeX
        pendingY -= wholeY
        return wholeX to wholeY
    }
}

/**
 * Collects input between two display frames. Pointer moves and wheel steps that follow each other are merged, so a
 * fast finger sends one event per frame instead of one per touch sample; clicks, keys and text are kept in order.
 */
class InputBatcher {
    private val events = ArrayList<RemoteInput>()

    val isEmpty: Boolean get() = events.isEmpty()

    fun append(event: RemoteInput) {
        val last = events.lastOrNull()
        when {
            last is RemoteInput.Move && event is RemoteInput.Move -> events[events.lastIndex] = event
            last is RemoteInput.Wheel && event is RemoteInput.Wheel ->
                events[events.lastIndex] = RemoteInput.Wheel(event.at, last.dx + event.dx, last.dy + event.dy)
            else -> events.add(event)
        }
    }

    fun appendAll(newEvents: List<RemoteInput>) = newEvents.forEach(::append)

    /** The events gathered so far, oldest first; the batcher is empty afterwards. */
    fun drain(): List<RemoteInput> {
        val drained = events.toList()
        events.clear()
        return drained
    }
}
