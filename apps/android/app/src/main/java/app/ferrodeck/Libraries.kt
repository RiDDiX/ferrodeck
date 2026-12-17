package app.ferrodeck

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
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
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.*
import uniffi.ferrodeck_ffi.MediaLibrary
import uniffi.ferrodeck_ffi.MusicTrack
import uniffi.ferrodeck_ffi.TrackPage

internal data class LibraryResults(
    val selection: MediaLibrary?,
    val query: String,
    val tracks: List<MusicTrack> = emptyList(),
    val hasMore: Boolean = false
)

internal class LibraryBrowser(
    private val scope: CoroutineScope,
    private val list: suspend (Boolean) -> List<MediaLibrary>,
    private val browse: suspend (MediaLibrary?, String, Boolean) -> TrackPage
) {
    var libraries by mutableStateOf(emptyList<MediaLibrary>())
        private set
    var results by mutableStateOf<LibraryResults?>(null)
        private set
    var loading by mutableStateOf(false)
        private set
    var error by mutableStateOf<Notice?>(null)
        private set
    private var request: Job? = null

    fun overview() {
        request?.cancel()
        loading = false
        error = null
        results = null
    }

    fun refresh(force: Boolean) = run {
        val available = list(force)
        currentCoroutineContext().ensureActive()
        libraries = available
        results = null
    }

    fun search(selection: MediaLibrary?, query: String) {
        val first = LibraryResults(selection, query.trim())
        results = first
        fetch(first, false)
    }

    fun more() {
        val previous = results ?: return
        if (previous.hasMore && !loading) fetch(previous, true)
    }

    private fun fetch(previous: LibraryResults, more: Boolean) = run {
        val page = browse(previous.selection, previous.query, more)
        currentCoroutineContext().ensureActive()
        results = previous.copy(tracks = previous.tracks + page.tracks, hasMore = page.hasMore)
    }

    private fun run(action: suspend () -> Unit) {
        request?.cancel()
        error = null
        loading = true
        request = scope.launch {
            try { action() }
            catch (e: CancellationException) { throw e }
            catch (e: Exception) { if (isActive) error = e.notice(R.string.library_failed) }
            finally { if (isActive) loading = false }
        }
    }
}

@Composable
internal fun Libraries(player: PlayerService, dismiss: () -> Unit, connect: () -> Unit) {
    val scope = rememberCoroutineScope()
    val browser = remember(player) {
        LibraryBrowser(scope, { force ->
            player.libraryRequest { if (force) refreshLibraries() else libraries() }
        }) { selection, query, more ->
            player.libraryRequest { browse(selection, query, more) }
        }
    }
    LaunchedEffect(browser) { browser.refresh(false) }
    var draft by rememberSaveable { mutableStateOf("") }
    val focus = LocalFocusManager.current
    val results = browser.results
    val selection = results?.selection
    val available = browser.libraries
    val services = remember(available) { available.associate { it.provider to it.service } }
    val grouped = remember(available) { available.groupBy { it.service } }
    val all = stringResource(R.string.all_libraries)
    val scroll = rememberLazyListState()
    LaunchedEffect(selection, results?.query) { scroll.scrollToItem(0) }
    fun submit(library: MediaLibrary?) {
        focus.clearFocus()
        browser.search(library, draft)
    }
    fun overview() {
        focus.clearFocus()
        browser.overview()
    }
    BackHandler(enabled = results != null, onBack = ::overview)
    Column {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            if (results != null) {
                TextButton(::overview) { Text(stringResource(R.string.back)) }
                Text(selection?.let { "${it.service} · ${it.name}" } ?: all, Modifier.weight(1f),
                    style = MaterialTheme.typography.titleMedium, maxLines = 2)
            } else {
                Text(stringResource(R.string.libraries), Modifier.weight(1f), style = MaterialTheme.typography.titleLarge)
                TextButton({ browser.refresh(true) }, enabled = !browser.loading) { Text(stringResource(R.string.refresh)) }
            }
        }
        if (browser.loading) LinearProgressIndicator(Modifier.fillMaxWidth())
        LazyColumn(state = scroll) {
            if (available.isNotEmpty()) item {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    OutlinedTextField(draft, { draft = it }, Modifier.weight(1f), singleLine = true,
                        label = { Text(stringResource(if (selection == null) R.string.search_all else R.string.search_library)) },
                        keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                        keyboardActions = KeyboardActions(onSearch = { submit(selection) }))
                    TextButton({ submit(selection) }) { Text(stringResource(R.string.search)) }
                }
            }
            if (results == null) {
                if (available.isEmpty() && !browser.loading) item {
                    if (browser.error == null) Text(stringResource(R.string.no_libraries))
                    Button(connect) { Text(stringResource(R.string.connect_sources)) }
                }
                if (available.isNotEmpty()) {
                    item {
                        FilledTonalButton({ submit(null) }, Modifier.fillMaxWidth().padding(vertical = 8.dp)) { Text(all) }
                    }
                    for ((service, group) in grouped) {
                        item { Text(service, style = MaterialTheme.typography.titleMedium, color = MaterialTheme.colorScheme.primary) }
                        items(group) { library ->
                            ListItem(headlineContent = { Text(library.name) },
                                modifier = Modifier.clickable(role = Role.Button) { submit(library) })
                        }
                    }
                }
            } else {
                if (results.query.isNotEmpty()) item {
                    Text(stringResource(R.string.results_for, results.query), Modifier.padding(vertical = 8.dp))
                }
                if (results.tracks.isEmpty() && !browser.loading && browser.error == null && !results.hasMore) item {
                    Text(stringResource(R.string.no_tracks), Modifier.padding(vertical = 12.dp))
                }
                itemsIndexed(results.tracks) { index, track ->
                    val details = listOfNotNull(track.artist, track.album, services[track.provider])
                        .filter(String::isNotBlank).joinToString(" · ")
                    ListItem(
                        headlineContent = { Text(track.title.ifBlank { stringResource(R.string.unknown_track) }) },
                        supportingContent = { Text(details) },
                        modifier = Modifier.clickable(role = Role.Button) {
                            player.chooseTracks(results.tracks, index)
                            dismiss()
                        }
                    )
                }
            }
            browser.error?.let { notice ->
                item { Text(notice.localized(), color = MaterialTheme.colorScheme.error) }
            }
            if (results?.hasMore == true) item {
                OutlinedButton(browser::more, Modifier.fillMaxWidth(), enabled = !browser.loading) {
                    Text(stringResource(R.string.load_more))
                }
            }
        }
    }
}
