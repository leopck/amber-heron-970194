package com.agenthub.kit.control

import com.agenthub.kit.MouseButton
import com.agenthub.kit.RemoteInput
import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min

class UnknownElementException(id: Int) : Exception("There is no element $id on the screen any more; look again")

/** Touch timings. A tap must stay well below the long-press timeout (500 ms); a long press well above it. */
object Touch {
    const val TAP_MS = 50L
    const val DOUBLE_TAP_GAP_MS = 90L
    const val LONG_PRESS_MS = 800L
    const val DRAG_MS = 450L
    /** Slow enough that a list follows the finger without flinging far. */
    const val SWIPE_PX_PER_MS = 1.5f
    const val MIN_SWIPE_MS = 200L
    /** A scroll longer than this share of the screen is done in several swipes, each from inside the screen. */
    const val MAX_SWIPE_SHARE = 0.6f
}

/**
 * Turns an agent's actions into what the phone does. `elementCentre` finds an element of the last look in display
 * pixels; it throws [UnknownElementException] when the id is not known.
 */
class AgentActionPlanner(private val geometry: CaptureGeometry, private val elementCentre: (Int) -> DisplayPoint) {
    fun plan(action: AgentAction): List<DeviceStep> = when (action) {
        is AgentAction.Click -> listOf(click(point(action.at), action.button, action.count))
        // A touch screen has no pointer to move; hover does not exist.
        is AgentAction.Move -> emptyList()
        is AgentAction.Drag -> listOf(drag(point(action.at), geometry.toDisplay(action.toX, action.toY)))
        is AgentAction.Scroll -> swipes(point(action.at), geometry.toDisplayLength(action.dx), geometry.toDisplayLength(action.dy))
        is AgentAction.Type -> listOf(DeviceStep.TypeText(action.text))
        is AgentAction.Key -> listOf(KeyPlans.forAgent(action.keys))
        is AgentAction.Open -> listOf(DeviceStep.Open(action.target))
        is AgentAction.Wait -> listOf(DeviceStep.Pause(action.ms.toLong()))
    }

    fun point(target: Target): DisplayPoint = when (target) {
        is Target.Element -> elementCentre(target.id)
        is Target.Point -> geometry.toDisplay(target.x, target.y)
    }

    private fun click(at: DisplayPoint, button: MouseButton, count: Int): DeviceStep.Gesture {
        if (button == MouseButton.Right) return DeviceStep.Gesture(listOf(Stroke(listOf(at), 0, Touch.LONG_PRESS_MS)))
        val strokes = (0 until count.coerceIn(1, 3)).map { i -> Stroke(listOf(at), i * (Touch.TAP_MS + Touch.DOUBLE_TAP_GAP_MS), Touch.TAP_MS) }
        return DeviceStep.Gesture(strokes)
    }

    private fun drag(from: DisplayPoint, to: DisplayPoint): DeviceStep.Gesture =
        DeviceStep.Gesture(listOf(Stroke(listOf(from, to), 0, Touch.DRAG_MS)))

    /** Content follows the finger: scrolling down (positive dy) moves the finger up. */
    private fun swipes(at: DisplayPoint, dx: Float, dy: Float): List<DeviceStep> {
        val display = geometry.display
        val maxX = display.width * Touch.MAX_SWIPE_SHARE
        val maxY = display.height * Touch.MAX_SWIPE_SHARE
        val count = max(1, max(kotlin.math.ceil(abs(dx) / maxX).toInt(), kotlin.math.ceil(abs(dy) / maxY).toInt()))
        val stepX = dx / count
        val stepY = dy / count
        val start = DisplayPoint(
            startCoordinate(at.x, stepX, display.width.toFloat()),
            startCoordinate(at.y, stepY, display.height.toFloat()),
        )
        val end = DisplayPoint(start.x - stepX, start.y - stepY)
        val duration = max(Touch.MIN_SWIPE_MS, (hypot(stepX, stepY) / Touch.SWIPE_PX_PER_MS).toLong())
        return List(count) { DeviceStep.Gesture(listOf(Stroke(listOf(start, end), 0, duration))) }
    }

    /** Where a swipe of `step` starts so that it stays on the screen, as near `at` as possible. */
    private fun startCoordinate(at: Float, step: Float, size: Float): Float {
        val low = max(0f, step)
        val high = min(size - 1, size - 1 + step)
        return at.coerceIn(low, high)
    }
}

/**
 * Turns a viewer's input stream into touches. A held left button is one finger that stays down across input frames;
 * the right button is a long press; the wheel swipes. Keys go to the focused field, with the modifiers held.
 */
class ViewerInputPlanner(private val geometry: CaptureGeometry) {
    private var finger: DisplayPoint? = null
    private var fingerSinceMs = 0L
    private var meta = 0

    fun plan(event: RemoteInput, nowMs: Long): List<DeviceStep> = when (event) {
        is RemoteInput.Down -> if (event.button == MouseButton.Left) press(display(event.at.x, event.at.y), nowMs) else emptyList()
        is RemoteInput.Move -> finger?.let { moveTo(display(event.at.x, event.at.y), nowMs, keepDown = true) }.orEmpty()
        is RemoteInput.Up -> when (event.button) {
            MouseButton.Left -> finger?.let { moveTo(display(event.at.x, event.at.y), nowMs, keepDown = false) }.orEmpty()
            MouseButton.Right -> listOf(DeviceStep.Gesture(listOf(Stroke(listOf(display(event.at.x, event.at.y)), 0, Touch.LONG_PRESS_MS))))
            MouseButton.Middle -> emptyList()
        }
        is RemoteInput.Wheel -> AgentActionPlanner(geometry) { throw UnknownElementException(it) }
            .plan(AgentAction.Scroll(Target.Point(event.at.x, event.at.y), event.dx, event.dy))
        is RemoteInput.Key -> key(event.code, event.down)
        is RemoteInput.Text -> listOf(DeviceStep.TypeText(event.text))
    }

    /** The viewer went away with the button held: the finger is lifted where it is. */
    fun release(nowMs: Long): List<DeviceStep> = finger?.let { moveTo(it, nowMs, keepDown = false) }.orEmpty()

    private fun display(x: Int, y: Int) = geometry.toDisplay(x, y)

    private fun press(at: DisplayPoint, nowMs: Long): List<DeviceStep> {
        val lifted = release(nowMs)
        finger = at
        fingerSinceMs = nowMs
        return lifted + DeviceStep.Segment(StrokeSegment(at, at, SEGMENT_MIN_MS, isFirst = true, willContinue = true))
    }

    private fun moveTo(to: DisplayPoint, nowMs: Long, keepDown: Boolean): List<DeviceStep> {
        val from = finger ?: return emptyList()
        val duration = (nowMs - fingerSinceMs).coerceIn(SEGMENT_MIN_MS, SEGMENT_MAX_MS)
        finger = if (keepDown) to else null
        fingerSinceMs = nowMs
        return listOf(DeviceStep.Segment(StrokeSegment(from, to, duration, isFirst = false, willContinue = keepDown)))
    }

    private fun key(code: String, down: Boolean): List<DeviceStep> {
        val modifier = KeyPlans.modifierOf(code)
        if (modifier != null) {
            meta = if (down) meta or modifier else meta and modifier.inv()
            return emptyList()
        }
        if (!down) return emptyList()
        return listOfNotNull(KeyPlans.forViewer(code, meta))
    }

    companion object {
        /** A continued stroke needs some duration; a viewer's moves arrive about once per frame. */
        const val SEGMENT_MIN_MS = 8L
        const val SEGMENT_MAX_MS = 100L
    }
}
