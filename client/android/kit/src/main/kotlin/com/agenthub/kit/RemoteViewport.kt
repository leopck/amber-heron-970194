package com.agenthub.kit

import kotlin.math.floor
import kotlin.math.max
import kotlin.math.min

/** A point in the local view, in pixels of this phone's screen. */
data class ViewPoint(val x: Float, val y: Float)

data class ViewSize(val width: Float, val height: Float)

data class ViewRect(val left: Float, val top: Float, val width: Float, val height: Float) {
    val right: Float get() = left + width
    val bottom: Float get() = top + height
    operator fun contains(point: ViewPoint): Boolean = point.x in left..right && point.y in top..bottom
}

/**
 * Where a remote screen is drawn inside a view: fitted to the view, then zoomed and moved by the person's fingers.
 * Maps view points to pixels of the remote screen.
 */
data class RemoteViewport(
    val screen: PixelSize,
    val bounds: ViewSize,
    val zoom: Float = 1f,
    /** How far the picture is moved from its centred position, in view pixels. */
    val offset: ViewPoint = ViewPoint(0f, 0f),
) {
    /** View pixels per remote pixel. */
    val scale: Float
        get() {
            if (screen.width <= 0 || screen.height <= 0) return 1f
            return min(bounds.width / screen.width, bounds.height / screen.height) * zoom
        }

    /** The remote picture in view coordinates. */
    val pictureFrame: ViewRect
        get() {
            val width = screen.width * scale
            val height = screen.height * scale
            return ViewRect((bounds.width - width) / 2 + offset.x, (bounds.height - height) / 2 + offset.y, width, height)
        }

    operator fun contains(viewPoint: ViewPoint): Boolean = viewPoint in pictureFrame

    /** The remote pixel under a view point, clamped to the screen so a drag past the edge stays on it. */
    fun remotePoint(viewPoint: ViewPoint): RemotePoint {
        val frame = pictureFrame
        val x = floor((viewPoint.x - frame.left) / scale).toInt()
        val y = floor((viewPoint.y - frame.top) / scale).toInt()
        return RemotePoint(x.coerceIn(0, screen.width - 1), y.coerceIn(0, screen.height - 1))
    }

    /** A distance in view pixels as remote pixels. */
    fun remoteLength(viewPixels: Float): Float = viewPixels / scale

    /** Zooms by `factor` keeping the remote pixel under `anchor` where it is. */
    fun zoomed(factor: Float, anchor: ViewPoint): RemoteViewport {
        val before = pictureFrame
        val pixelX = (anchor.x - before.left) / scale
        val pixelY = (anchor.y - before.top) / scale
        val next = copy(zoom = (zoom * factor).coerceIn(1f, MAX_ZOOM))
        val width = screen.width * next.scale
        val height = screen.height * next.scale
        val offset = ViewPoint(
            anchor.x - pixelX * next.scale - (bounds.width - width) / 2,
            anchor.y - pixelY * next.scale - (bounds.height - height) / 2,
        )
        return next.copy(offset = offset).clampedOffset()
    }

    fun panned(dx: Float, dy: Float): RemoteViewport = copy(offset = ViewPoint(offset.x + dx, offset.y + dy)).clampedOffset()

    /** A picture larger than the view may move until its edge reaches the view's edge; a smaller one stays centred. */
    private fun clampedOffset(): RemoteViewport {
        val slackX = max(0f, (screen.width * scale - bounds.width) / 2)
        val slackY = max(0f, (screen.height * scale - bounds.height) / 2)
        return copy(offset = ViewPoint(offset.x.coerceIn(-slackX, slackX), offset.y.coerceIn(-slackY, slackY)))
    }

    companion object {
        const val MAX_ZOOM = 6f
    }
}
