package app.ferrodeck

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import uniffi.ferrodeck_ffi.LyricLine
import uniffi.ferrodeck_ffi.Lyrics

/** The line that is sung now, or -1 before the first one. */
internal fun currentLine(lines: List<LyricLine>, seconds: Double) = lines.indexOfLast { it.seconds <= seconds }

@Composable
internal fun LyricsView(service: PlayerService) {
    val track = service.current ?: return Text(stringResource(R.string.no_lyrics))
    val online = service.options.onlineLyrics
    var lyrics by remember(track) { mutableStateOf<Lyrics?>(null) }
    var loading by remember(track, online) { mutableStateOf(true) }
    LaunchedEffect(track, online) {
        lyrics = try {
            val seconds = service.status?.durationSeconds ?: 0.0
            service.libraryRequest { lyrics(track, service.file, seconds, online) }
        } catch (e: CancellationException) { throw e }
        catch (_: Exception) { null }
        loading = false
    }
    val words = lyrics
    if (words == null) {
        Column(Modifier.widthIn(max = 640.dp), horizontalAlignment = Alignment.CenterHorizontally) {
            if (loading) return@Column LinearProgressIndicator()
            Text(stringResource(R.string.no_lyrics))
            if (!online) {
                Option(R.string.online_lyrics, false) { service.configure(service.options.copy(onlineLyrics = it)) }
                Text(stringResource(R.string.online_lyrics_hint), style = MaterialTheme.typography.bodySmall)
            }
        }
        return
    }
    val scroll = rememberLazyListState()
    val current by remember(words) {
        derivedStateOf { if (words.synced) currentLine(words.lines, service.status?.positionSeconds ?: 0.0) else -1 }
    }
    LaunchedEffect(words, current) {
        if (current >= 0 && !scroll.isScrollInProgress) {
            scroll.animateScrollToItem(current, -scroll.layoutInfo.viewportSize.height / 3)
        }
    }
    LazyColumn(Modifier.fillMaxSize(), scroll) {
        itemsIndexed(words.lines) { i, line ->
            val now = i == current
            Text(line.text.ifBlank { "♪" }, Modifier.fillMaxWidth().then(
                if (words.synced) Modifier.semantics { selected = now }
                    .clickable(role = Role.Button) { service.seek(line.seconds) } else Modifier
            ).padding(vertical = 8.dp),
                color = if (now) MaterialTheme.colorScheme.primary else LocalContentColor.current,
                fontWeight = if (now) FontWeight.Bold else FontWeight.Normal,
                style = MaterialTheme.typography.titleMedium)
        }
    }
}
