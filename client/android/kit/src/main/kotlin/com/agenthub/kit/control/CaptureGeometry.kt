package com.agenthub.kit.control

import com.agenthub.kit.PixelSize
import kotlin.math.max
import kotlin.math.roundToInt

/** A pixel of this phone's own display, where gestures are dispatched. */
data class DisplayPoint(val x: Float, val y: Float)

/**
 * The phone's display and the smaller picture MediaProjection captures of it. Viewers and agents see, and give
 * coordinates in, pixels of the captured picture; gestures need pixels of the display.
 */
data class CaptureGeometry(val display: PixelSize, val capture: PixelSize) {
    fun toDisplay(x: Int, y: Int): DisplayPoint = DisplayPoint(
        ((x + 0.5f) * display.width / capture.width).coerceIn(0f, display.width - 1f),
        ((y + 0.5f) * display.height / capture.height).coerceIn(0f, display.height - 1f),
    )

    /** A distance in captured pixels as display pixels; the scale is the same on both axes. */
    fun toDisplayLength(length: Int): Float = length.toFloat() * display.width / capture.width

    /** Where a display pixel is in the captured picture, for element positions. */
    fun toCapture(point: DisplayPoint): Pair<Int, Int> = Pair(
        (point.x * capture.width / display.width).toInt().coerceIn(0, capture.width - 1),
        (point.y * capture.height / display.height).toInt().coerceIn(0, capture.height - 1),
    )

    companion object {
        /** Large enough to read small text on a phone; small enough to encode quickly on a weak one. */
        const val MAX_LONG_SIDE = 1280

        /** The capture size for a display: aspect kept, the long side at most `maxLongSide`, both sides even. */
        fun forDisplay(display: PixelSize, maxLongSide: Int = MAX_LONG_SIDE): CaptureGeometry {
            val longSide = max(display.width, display.height)
            val factor = if (longSide > maxLongSide) maxLongSide.toFloat() / longSide else 1f
            val capture = PixelSize(even((display.width * factor).roundToInt()), even((display.height * factor).roundToInt()))
            return CaptureGeometry(display, capture)
        }

        /** Video encoders and some ImageReader formats need even sides. */
        private fun even(value: Int): Int = max(2, value and 1.inv())
    }
}
