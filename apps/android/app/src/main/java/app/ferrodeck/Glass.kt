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
import uniffi.ferrodeck_ffi.coverPalette

@Composable
internal fun palette(cover: Bitmap?) = remember(cover) {
    cover?.let {
        val pixels = IntArray(32 * 32)
        it.scale(32, 32, false).getPixels(pixels, 0, 32, 0, 0, 32, 32)
        coverPalette(pixels.map { pixel -> pixel.toUInt() })
    }
}

@Composable
internal fun Modifier.tint(shade: Color, dark: Boolean, opaque: Boolean): Modifier {
    if (opaque) return this
    val gradient = remember(shade, dark) {
        val tint = shade.copy(alpha = if (dark) .24f else .12f)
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
