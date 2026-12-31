package com.agenthub.android.ui.chat

import android.graphics.Bitmap
import android.util.LruCache
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp
import com.agenthub.kit.CoreApi
import com.agenthub.kit.CoreException
import java.nio.ByteBuffer
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * Pictures in answers: decoded by the core at the size they are shown, turned into bitmaps off the main thread, and
 * kept in a cache bounded by bytes, so scrolling back never decodes again and memory stays bounded.
 */
object ImageCache {
    private const val MAX_BYTES = 48 * 1024 * 1024

    private val cache = object : LruCache<String, ImageBitmap>(MAX_BYTES) {
        override fun sizeOf(key: String, value: ImageBitmap): Int = value.width * value.height * 4
    }

    fun cached(url: String, widthPx: Int): ImageBitmap? = cache.get(key(url, widthPx))

    suspend fun load(core: CoreApi, url: String, widthPx: Int): ImageBitmap {
        cached(url, widthPx)?.let { return it }
        val decoded = core.image(url, widthPx)
        val bitmap = withContext(Dispatchers.Default) {
            Bitmap.createBitmap(decoded.width, decoded.height, Bitmap.Config.ARGB_8888).apply {
                // ARGB_8888 is stored as premultiplied RGBA bytes, which is what the core gives.
                copyPixelsFromBuffer(ByteBuffer.wrap(decoded.rgba))
                prepareToDraw()
            }.asImageBitmap()
        }
        cache.put(key(url, widthPx), bitmap)
        return bitmap
    }

    private fun key(url: String, widthPx: Int) = "$widthPx $url"
}

@Composable
fun RemoteImage(core: CoreApi, url: String, alt: String) {
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val widthPx = with(LocalDensity.current) { maxWidth.roundToPx() }.coerceAtLeast(1)
        var image by remember(url, widthPx) { mutableStateOf(ImageCache.cached(url, widthPx)) }
        var failed by remember(url, widthPx) { mutableStateOf<String?>(null) }
        LaunchedEffect(url, widthPx) {
            if (image == null) {
                try {
                    image = ImageCache.load(core, url, widthPx)
                } catch (e: CoreException) {
                    failed = e.message
                }
            }
        }
        val shown = image
        when {
            shown != null -> Image(
                shown, contentDescription = alt.ifEmpty { null },
                modifier = Modifier.fillMaxWidth().aspectRatio(shown.width.toFloat() / shown.height),
                contentScale = ContentScale.Fit,
            )
            else -> Box(
                Modifier.fillMaxWidth().height(180.dp).background(MaterialTheme.colorScheme.surfaceVariant),
                contentAlignment = Alignment.Center,
            ) { Text(failed?.let { "Picture not shown: $it" } ?: alt, style = MaterialTheme.typography.bodySmall) }
        }
    }
}
