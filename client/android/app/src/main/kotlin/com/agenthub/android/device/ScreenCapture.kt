package com.agenthub.android.device

import android.content.Context
import android.graphics.PixelFormat
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.ImageReader
import android.media.projection.MediaProjection
import android.os.Handler
import android.os.HandlerThread
import android.os.SystemClock
import com.agenthub.kit.FrameSink
import com.agenthub.kit.control.CaptureGeometry
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * This phone's screen through MediaProjection, scaled to the capture size, handed to the core as BGRA frames on a
 * thread of its own. At most [MAX_FPS] frames a second: a viewer sees no difference above that and the phone stays cool.
 */
class ScreenCapture(
    context: Context,
    private val projection: MediaProjection,
    private val geometry: CaptureGeometry,
    private val sink: FrameSink,
    private val onStopped: () -> Unit,
) {
    private val thread = HandlerThread("screen-capture").apply { start() }
    private val handler = Handler(thread.looper)
    private val reader = ImageReader.newInstance(geometry.capture.width, geometry.capture.height, PixelFormat.RGBA_8888, 2)
    private val densityDpi = context.resources.displayMetrics.densityDpi
    private var display: VirtualDisplay? = null
    private var lastFrameMs = 0L
    private var bgra: ByteBuffer = ByteBuffer.allocateDirect(0)

    private val callback = object : MediaProjection.Callback() {
        // The person ended sharing from the system's own controls (or the system did).
        override fun onStop() {
            release()
            onStopped()
        }
    }

    fun start() {
        projection.registerCallback(callback, handler)
        reader.setOnImageAvailableListener({ deliverNewest() }, handler)
        display = projection.createVirtualDisplay(
            "agenthub-share", geometry.capture.width, geometry.capture.height, densityDpi,
            DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR, reader.surface, null, handler,
        )
    }

    fun stop() {
        projection.stop()
        release()
    }

    private fun release() {
        display?.release()
        display = null
        reader.setOnImageAvailableListener(null, null)
        projection.unregisterCallback(callback)
        thread.quitSafely()
    }

    private fun deliverNewest() {
        val image = reader.acquireLatestImage() ?: return
        image.use {
            val now = SystemClock.uptimeMillis()
            if (now - lastFrameMs < 1000 / MAX_FPS) return
            lastFrameMs = now
            val plane = it.planes[0]
            val stride = plane.rowStride
            sink.push(it.width, it.height, stride, toBgra(plane.buffer, stride * it.height))
        }
    }

    /** ImageReader gives RGBA; the core's encoder takes BGRA: red and blue swap places, in a reused buffer. */
    private fun toBgra(rgba: ByteBuffer, size: Int): ByteBuffer {
        if (bgra.capacity() < size) bgra = ByteBuffer.allocateDirect(size).order(ByteOrder.nativeOrder())
        val source = rgba.duplicate().order(ByteOrder.LITTLE_ENDIAN).asIntBuffer()
        bgra.clear()
        val target = bgra.order(ByteOrder.LITTLE_ENDIAN).asIntBuffer()
        val count = minOf(size / 4, source.remaining())
        for (i in 0 until count) {
            val p = source.get(i) // little endian: 0xAABBGGRR
            target.put(i, (p and 0xFF00FF00.toInt()) or ((p and 0xFF) shl 16) or ((p ushr 16) and 0xFF))
        }
        bgra.limit(count * 4)
        return bgra
    }

    companion object {
        const val MAX_FPS = 20
    }
}
