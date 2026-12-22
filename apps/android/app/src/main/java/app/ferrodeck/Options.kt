package app.ferrodeck

import android.content.Context
import androidx.annotation.StringRes
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import androidx.core.content.edit
import uniffi.ferrodeck_ffi.Loudness

/** The limits are in kbps. Zero keeps the original. */
internal data class Options(
    val report: Boolean = true,
    val endless: Boolean = false,
    val onlineLyrics: Boolean = false,
    val loudness: Loudness = Loudness.OFF,
    val wifi: Int = 0,
    val mobile: Int = 0,
) {
    fun limit(metered: Boolean) = (if (metered) mobile else wifi).coerceAtLeast(0).toUInt()
}

internal fun Context.readOptions() = settings.run {
    Options(getBoolean("report", true), getBoolean("endless", false), getBoolean("online_lyrics", false),
        Loudness.entries.getOrElse(getInt("loudness", 0)) { Loudness.OFF }, getInt("wifi_kbps", 0), getInt("mobile_kbps", 0))
}

internal fun Context.saveOptions(options: Options) = settings.edit {
    putBoolean("report", options.report)
    putBoolean("endless", options.endless)
    putBoolean("online_lyrics", options.onlineLyrics)
    putInt("loudness", options.loudness.ordinal)
    putInt("wifi_kbps", options.wifi)
    putInt("mobile_kbps", options.mobile)
}

@Composable
internal fun PlaybackOptions(player: PlayerService) {
    val options = player.options
    Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Option(R.string.report_plays, options.report) { player.configure(options.copy(report = it)) }
        Option(R.string.endless, options.endless) { player.configure(options.copy(endless = it)) }
        Option(R.string.online_lyrics, options.onlineLyrics) { player.configure(options.copy(onlineLyrics = it)) }
        Text(stringResource(R.string.online_lyrics_hint), style = MaterialTheme.typography.bodySmall)
        Choice(R.string.even_volume, Loudness.entries, options.loudness, {
            stringResource(when (it) {
                Loudness.OFF -> R.string.off
                Loudness.TRACK -> R.string.by_track
                Loudness.ALBUM -> R.string.by_album
            })
        }) { player.configure(options.copy(loudness = it)) }
        val rates = listOf(0, 256, 192, 128, 96, 64)
        val rate: @Composable (Int) -> String = {
            if (it == 0) stringResource(R.string.original) else stringResource(R.string.bitrate, it)
        }
        Choice(R.string.quality_wifi, rates, options.wifi, rate) { player.configure(options.copy(wifi = it)) }
        Choice(R.string.quality_mobile, rates, options.mobile, rate) { player.configure(options.copy(mobile = it)) }
        Text(stringResource(R.string.quality_hint), style = MaterialTheme.typography.bodySmall)
    }
}

@Composable
internal fun Option(@StringRes title: Int, on: Boolean, change: (Boolean) -> Unit) {
    Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).toggleable(on, role = Role.Switch, onValueChange = change),
        verticalAlignment = Alignment.CenterVertically) {
        Text(stringResource(title), Modifier.weight(1f))
        Switch(on, onCheckedChange = null)
    }
}

@Composable
private fun <T> Choice(@StringRes title: Int, values: List<T>, selected: T, label: @Composable (T) -> String, choose: (T) -> Unit) {
    Text(stringResource(title), style = MaterialTheme.typography.titleMedium)
    Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        for (value in values) FilterChip(value == selected, { choose(value) }, { Text(label(value)) })
    }
}
