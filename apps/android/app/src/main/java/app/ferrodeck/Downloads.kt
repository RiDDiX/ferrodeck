package app.ferrodeck

import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import kotlinx.coroutines.CancellationException
import uniffi.ferrodeck_ffi.MusicTrack

internal val MusicTrack.live get() = provider == "Radio-stations"

/** One entry per track. Null means that the source has no favorites. */
internal class TrackMarks(val liked: List<Boolean?> = emptyList(), val stored: List<Boolean> = emptyList()) {
    fun prefix(index: Int) = (if (liked.getOrNull(index) == true) "♥\uFE0E " else "") +
        if (stored.getOrNull(index) == true) "↓ " else ""
}

@Composable
internal fun trackMarks(player: PlayerService, tracks: List<MusicTrack>): TrackMarks {
    var marks by remember(tracks) { mutableStateOf(TrackMarks()) }
    LaunchedEffect(tracks, player.markRevision) {
        if (tracks.isNotEmpty()) {
            try { marks = player.libraryRequest { TrackMarks(favorites(tracks), downloaded(tracks)) } }
            catch (e: CancellationException) { throw e }
            catch (_: Exception) { marks = TrackMarks() }
        }
    }
    return marks
}

@Composable
internal fun Heart(player: PlayerService, track: MusicTrack, liked: Boolean?) {
    if (liked == null) return
    val label = stringResource(if (liked) R.string.favorite_remove else R.string.favorite_add) + " · " + track.label()
    IconButton({ player.change { setFavorite(track, !liked) } }, Modifier.description(label)) {
        Text(if (liked) "♥\uFE0E" else "♡", style = MaterialTheme.typography.headlineSmall,
            color = MaterialTheme.colorScheme.primary)
    }
}

@Composable
internal fun TrackMenu(player: PlayerService, track: MusicTrack, marks: TrackMarks, index: Int) {
    if (track.provider.isEmpty()) return
    val liked = marks.liked.getOrNull(index)
    if (track.live) return Heart(player, track, liked)
    val stored = marks.stored.getOrNull(index) == true
    var expanded by remember { mutableStateOf(false) }
    val label = stringResource(R.string.more_actions) + " · " + track.label()
    Box {
        IconButton({ expanded = true }, Modifier.description(label)) {
            Text("⋮", style = MaterialTheme.typography.headlineSmall)
        }
        DropdownMenu(expanded, { expanded = false }) {
            if (liked != null) DropdownMenuItem(
                { Text(stringResource(if (liked) R.string.favorite_remove else R.string.favorite_add)) },
                { expanded = false; player.change { setFavorite(track, !liked) } })
            DropdownMenuItem({ Text(stringResource(if (stored) R.string.download_remove else R.string.download)) }, {
                expanded = false
                player.change { if (stored) removeDownloads(listOf(track)) else download(listOf(track)) }
            })
        }
    }
}

@Composable
internal fun Downloads(player: PlayerService, dismiss: () -> Unit) {
    var tracks by remember { mutableStateOf(emptyList<MusicTrack>()) }
    var clear by remember { mutableStateOf(false) }
    val status = player.downloads
    LaunchedEffect(player.markRevision) {
        try { tracks = player.libraryRequest { downloads() } }
        catch (e: CancellationException) { throw e }
        catch (_: Exception) { }
    }
    LazyColumn {
        item {
            Text(if (tracks.isEmpty()) stringResource(R.string.downloads_empty)
                else stringResource(R.string.downloads_used, tracks.size, status.size.toDouble() / 1e6))
            Row(Modifier.horizontalScroll(rememberScrollState())) {
                if (status.waiting > 0u) TextButton({ player.change { cancelDownloads() } }) {
                    Text(stringResource(R.string.downloads_stop))
                }
                if (tracks.isNotEmpty()) TextButton({ clear = true }) { Text(stringResource(R.string.downloads_clear)) }
            }
        }
        itemsIndexed(tracks) { i, track ->
            val label = stringResource(R.string.download_remove) + " · " + track.label()
            ListItem(
                headlineContent = { Text(track.title.ifBlank { stringResource(R.string.unknown_track) }) },
                supportingContent = { Text(listOf(track.artist, track.album).filter(String::isNotBlank).joinToString(" · ")) },
                trailingContent = {
                    TextButton({ player.change { removeDownloads(listOf(track)) } }, Modifier.description(label)) {
                        Text(stringResource(R.string.remove))
                    }
                },
                modifier = Modifier.clickable(role = Role.Button) { player.chooseTracks(tracks, i); dismiss() }
            )
        }
    }
    if (clear) Confirm(stringResource(R.string.confirm_downloads), { clear = false }) {
        player.change { cancelDownloads(); removeDownloads(downloads()) }
    }
}
