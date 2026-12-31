package com.agenthub.android.ui.remote

import android.os.SystemClock
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.PointerInputChange
import androidx.compose.ui.input.pointer.pointerInput
import com.agenthub.kit.OneFingerGesture
import com.agenthub.kit.RemoteInput
import com.agenthub.kit.RemoteViewport
import com.agenthub.kit.ScrollAccumulator
import com.agenthub.kit.TwoFingerGesture
import com.agenthub.kit.ViewPoint

private const val HOLD_TICK_MS = 50L

/**
 * Touches on a remote screen. One finger clicks, holds for the right button and drags (when controlling; when only
 * watching it moves a zoomed picture). Two fingers scroll the remote screen or zoom the picture here, decided by
 * the first clear movement (kit's gesture logic).
 */
fun Modifier.remoteGestures(
    control: Boolean,
    touchSlopPx: Float,
    viewport: () -> RemoteViewport,
    onViewport: (RemoteViewport) -> Unit,
    onInput: (List<RemoteInput>) -> Unit,
): Modifier = pointerInput(control) {
    awaitEachGesture {
        val down = awaitFirstDown(requireUnconsumed = false)
        val finger = OneFingerGesture(touchSlopPx)
        finger.down(down.uptimeMillis, down.position.view())
        var last = down.position
        var two: TwoFingerGesture? = null
        var twoStart = Offset.Zero
        var twoStartSpread = 1f
        var twoLast = Offset.Zero
        var twoLastSpread = 1f
        val scroll = ScrollAccumulator()
        while (true) {
            val event = withTimeoutOrNull(HOLD_TICK_MS) { awaitPointerEvent() }
            if (event == null) {
                if (control && two == null) onInput(finger.hold(SystemClock.uptimeMillis(), viewport()))
                continue
            }
            val pressed = event.changes.filter { it.pressed }
            when {
                pressed.size >= 2 -> {
                    val centre = centroid(pressed)
                    val spread = spread(pressed, centre)
                    if (two == null) {
                        if (control) onInput(finger.cancel(viewport(), last.view()))
                        two = TwoFingerGesture()
                        twoStart = centre; twoStartSpread = spread; twoLast = centre; twoLastSpread = spread
                    }
                    val moved = centre - twoStart
                    when (two.update(spread / twoStartSpread, moved.x, moved.y, touchSlopPx)) {
                        TwoFingerGesture.Intent.Scroll -> if (control) {
                            val v = viewport()
                            val step = centre - twoLast
                            scroll.add(v.remoteLength(step.x), v.remoteLength(step.y))?.let { (dx, dy) ->
                                onInput(listOf(RemoteInput.Wheel(v.remotePoint(centre.view()), dx, dy)))
                            }
                        } else {
                            onViewport(viewport().panned((centre - twoLast).x, (centre - twoLast).y))
                        }
                        TwoFingerGesture.Intent.Zoom -> {
                            val pan = centre - twoLast
                            onViewport(viewport().zoomed(spread / twoLastSpread, centre.view()).panned(pan.x, pan.y))
                        }
                        TwoFingerGesture.Intent.Undecided -> Unit
                    }
                    twoLast = centre
                    twoLastSpread = spread
                    pressed.forEach(PointerInputChange::consume)
                }
                pressed.size == 1 && two == null -> {
                    val change = pressed.single()
                    if (control) onInput(finger.move(change.uptimeMillis, change.position.view(), viewport()))
                    else onViewport(viewport().panned((change.position - last).x, (change.position - last).y))
                    last = change.position
                    change.consume()
                }
                pressed.isEmpty() -> {
                    val change = event.changes.first()
                    if (control && two == null) onInput(finger.up(change.uptimeMillis, change.position.view(), viewport()))
                    break
                }
            }
        }
    }
}

private fun Offset.view() = ViewPoint(x, y)

private fun centroid(changes: List<PointerInputChange>): Offset =
    changes.fold(Offset.Zero) { sum, c -> sum + c.position } / changes.size.toFloat()

private fun spread(changes: List<PointerInputChange>, centre: Offset): Float =
    changes.map { (it.position - centre).getDistance() }.average().toFloat().coerceAtLeast(1f)
