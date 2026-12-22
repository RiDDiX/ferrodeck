package app.ferrodeck

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.input.ImeAction
import uniffi.ferrodeck_ffi.MusicTrack

@Composable
internal fun Radio(player: PlayerService, run: Run, busy: Boolean, dismiss: () -> Unit) {
    var draft by rememberSaveable { mutableStateOf("") }
    var query by rememberSaveable { mutableStateOf("") }
    var stations by remember { mutableStateOf(emptyList<MusicTrack>()) }
    var more by remember { mutableStateOf(false) }
    var loaded by remember { mutableStateOf(false) }
    val marks = trackMarks(player, stations)
    val focus = LocalFocusManager.current
    fun load(text: String, next: Boolean = false) = run {
        focus.clearFocus()
        val page = player.libraryRequest { stations(text, next) }
        stations = if (next) stations + page.tracks else page.tracks
        query = text
        more = page.hasMore
        loaded = true
    }
    LaunchedEffect(Unit) { load(query) }
    LazyColumn {
        item {
            Row(verticalAlignment = Alignment.CenterVertically) {
                OutlinedTextField(draft, { draft = it }, Modifier.weight(1f), singleLine = true,
                    label = { Text(stringResource(R.string.radio_search)) },
                    keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                    keyboardActions = KeyboardActions(onSearch = { load(draft.trim()) }))
                TextButton({ load(draft.trim()) }, enabled = !busy) { Text(stringResource(R.string.search)) }
            }
            if (query.isEmpty()) Text(stringResource(R.string.radio_hint))
            else {
                Text(stringResource(R.string.results_for, query))
                if (loaded && stations.isEmpty()) Text(stringResource(R.string.no_results))
            }
        }
        itemsIndexed(stations) { i, station ->
            ListItem(
                headlineContent = { Text(station.title) },
                supportingContent = { Text(station.artist) },
                trailingContent = { Heart(player, station, marks.liked.getOrNull(i)) },
                modifier = Modifier.clickable(role = Role.Button) { player.chooseTracks(stations, i); dismiss() }
            )
        }
        if (more) item {
            OutlinedButton({ load(query, true) }, Modifier.fillMaxWidth(), enabled = !busy) {
                Text(stringResource(R.string.load_more))
            }
        }
    }
}
