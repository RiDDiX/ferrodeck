package app.ferrodeck

import android.app.UiModeManager
import android.graphics.Bitmap
import android.os.Build
import androidx.compose.foundation.background
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.core.graphics.scale

internal fun coverColor(pixels: IntArray): Int {
    var red = 0
    var green = 0
    var blue = 0
    var count = 0
    for (pixel in pixels) {
        val r = pixel ushr 16 and 255
        val g = pixel ushr 8 and 255
        val b = pixel and 255
        if (pixel ushr 24 < 128 || maxOf(r, g, b) - minOf(r, g, b) < 20) continue
        red += r
        green += g
        blue += b
        count++
    }
    if (count == 0) return 0xff62d2c1.toInt()
    return 0xff000000.toInt() or (red / count shl 16) or (green / count shl 8) or (blue / count)
}

@Composable
internal fun Modifier.tint(cover: Bitmap?, dark: Boolean, opaque: Boolean): Modifier {
    if (opaque) return this
    val gradient = remember(cover, dark) {
        val pixels = IntArray(32 * 32)
        cover?.scale(32, 32, false)?.getPixels(pixels, 0, 32, 0, 0, 32, 32)
        val tint = Color(coverColor(pixels)).copy(alpha = if (dark) .14f else .07f)
        Brush.linearGradient(listOf(tint, Color.Transparent))
    }
    return background(gradient)
}

@Composable
internal fun highContrast(): Boolean = Build.VERSION.SDK_INT >= 34 &&
    (LocalContext.current.getSystemService(UiModeManager::class.java)?.contrast ?: 0f) > 0f

internal fun Modifier.glass(dark: Boolean, opaque: Boolean, deck: Boolean = false): Modifier {
    val panel = when {
        deck -> Color(0xe606090a)
        dark -> Color(0xcc202a35)
        else -> Color(0xd6ffffff)
    }
    return clip(RoundedCornerShape(16.dp))
        .background(if (opaque) panel.copy(alpha = 1f) else panel)
        .drawWithContent {
            drawContent()
            val inset = 16.dp.toPx()
            drawLine(Color.White.copy(alpha = if (dark) .16f else .65f), Offset(inset, .5f),
                Offset(size.width - inset, .5f), 1f)
        }
}
