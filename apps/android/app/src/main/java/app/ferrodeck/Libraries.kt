package app.ferrodeck

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Image
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.*
import uniffi.ferrodeck_ffi.CatalogPage
import uniffi.ferrodeck_ffi.LibraryItem
import uniffi.ferrodeck_ffi.LibraryView
import uniffi.ferrodeck_ffi.MediaLibrary
import uniffi.ferrodeck_ffi.MusicTrack

private val LibraryView.label get() = when (this) {
    LibraryView.ARTISTS -> R.string.artists
    LibraryView.ALBUMS -> R.string.albums
    LibraryView.TRACKS -> R.string.tracks
    LibraryView.GENRES, LibraryView.GENRE -> R.string.genres
    LibraryView.FAVORITES -> R.string.favorites
    LibraryView.PLAYLISTS, LibraryView.PLAYLIST -> R.string.playlists
}

private val searchable = listOf(LibraryView.ARTISTS, LibraryView.ALBUMS, LibraryView.TRACKS)
private val tabs = searchable + listOf(LibraryView.GENRES, LibraryView.FAVORITES, LibraryView.PLAYLISTS)

internal data class LibraryResults(
    val selection: MediaLibrary?,
    val query: String = "",
    val view: LibraryView = if (query.isEmpty() && selection?.isMusic == true)
        LibraryView.ALBUMS else LibraryView.TRACKS,
    val parent: LibraryItem? = null,
    val previous: LibraryResults? = null,
    val items: List<LibraryItem> = emptyList(),
    val tracks: List<MusicTrack> = emptyList(),
    val hasMore: Boolean = false,
    val continuation: ULong? = null
)

internal class LibraryBrowser(
    private val scope: CoroutineScope,
    private val list: suspend (Boolean) -> List<MediaLibrary>,
    private val browse: suspend (LibraryResults, Boolean) -> CatalogPage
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

    fun disconnect(action: suspend () -> Unit) = run {
        try { action() } finally { libraries = list(false) }
    }

    fun open(first: LibraryResults) {
        results = first
        fetch(first, false)
    }

    fun search(selection: MediaLibrary?, query: String, view: LibraryView = LibraryView.TRACKS) {
        val text = query.trim()
        if (text.isEmpty() || selection?.isMusic == false) open(LibraryResults(selection, text))
        else open(LibraryResults(selection, text, view))
    }

    fun source(item: LibraryItem) = results?.selection ?: libraries.getOrNull(item.libraryIndex.toInt())

    fun enter(item: LibraryItem) {
        val current = results ?: return
        val library = source(item) ?: return
        val next = when (current.view) {
            LibraryView.ARTISTS -> LibraryView.ALBUMS
            LibraryView.ALBUMS, LibraryView.GENRE -> LibraryView.TRACKS
            LibraryView.GENRES -> LibraryView.GENRE
            LibraryView.PLAYLISTS -> LibraryView.PLAYLIST
            LibraryView.TRACKS, LibraryView.FAVORITES, LibraryView.PLAYLIST -> return
        }
        open(LibraryResults(library, view = next, parent = item,
            previous = current.copy(items = emptyList(), tracks = emptyList(), hasMore = false)))
    }

    fun back() {
        results?.previous?.let(::open) ?: overview()
    }

    fun more() {
        val previous = results ?: return
        if (!previous.hasMore || loading) return
        // A failed batch cannot be continued.
        if (previous.continuation != null) open(previous) else fetch(previous, true)
    }

    private fun fetch(previous: LibraryResults, more: Boolean) = run {
        var current = if (more) previous else previous.copy(items = emptyList(), tracks = emptyList(), continuation = null)
        do {
            val page = browse(current, more)
            currentCoroutineContext().ensureActive()
            current = current.copy(items = current.items + page.items, tracks = current.tracks + page.tracks,
                hasMore = page.hasMore, continuation = page.continuation)
            results = current
        } while (current.continuation != null)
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

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun Libraries(player: PlayerService, dismiss: () -> Unit, connect: () -> Unit) {
    val scope = rememberCoroutineScope()
    val browser = remember(player) {
        LibraryBrowser(scope, { force ->
            player.libraryRequest { if (force) refreshLibraries() else libraries() }
        }) { request, more ->
            player.libraryRequest {
                request.continuation?.let { continueCatalog(it) }
                    ?: catalog(request.selection, request.view, request.parent?.id.orEmpty(), request.query, more)
            }
        }
    }
    LaunchedEffect(browser) { browser.refresh(false) }
    var draft by rememberSaveable { mutableStateOf("") }
    var target by rememberSaveable { mutableStateOf(LibraryView.TRACKS) }
    val focus = LocalFocusManager.current
    val results = browser.results
    val star = playlistStar(player, results?.tracks.orEmpty())
    val marks = trackMarks(player, results?.tracks.orEmpty())
    val selection = results?.selection
    var removing by remember { mutableStateOf<MediaLibrary?>(null) }
    removing?.let { library ->
        AlertDialog(onDismissRequest = { removing = null }, title = { Text(stringResource(R.string.disconnect_server)) },
            text = { Text(library.service + " · " + library.name) },
            dismissButton = { TextButton({ removing = null }) { Text(stringResource(R.string.cancel)) } },
            confirmButton = { TextButton({
                removing = null
                browser.disconnect { player.disconnect(library.provider) }
            }) { Text(stringResource(R.string.disconnect_server)) } })
    }
    val available = browser.libraries
    val music = selection?.isMusic ?: available.any { it.isMusic }
    val services = remember(available) { available.associate { it.provider to it.service } }
    val grouped = remember(available) { available.groupBy { it.service } }
    val all = stringResource(R.string.all_libraries)
    val scroll = rememberLazyListState()
    LaunchedEffect(selection, results?.query, results?.view, results?.parent) { scroll.scrollToItem(0) }
    fun submit(library: MediaLibrary?) {
        focus.clearFocus()
        browser.search(library, draft, if (music) target else LibraryView.TRACKS)
    }
    fun back() {
        focus.clearFocus()
        browser.back()
        draft = browser.results?.query.orEmpty()
        browser.results?.takeIf { it.query.isNotEmpty() }?.let { target = it.view }
    }
    BackHandler(enabled = results != null, onBack = ::back)
    Column {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            if (results != null) {
                TextButton(::back) { Text(stringResource(R.string.back)) }
                Text(results.parent?.title ?: selection?.let { "${it.service} · ${it.name}" } ?: all, Modifier.weight(1f),
                    style = MaterialTheme.typography.titleMedium, maxLines = 2)
            } else {
                Text(stringResource(R.string.libraries), Modifier.weight(1f), style = MaterialTheme.typography.titleLarge)
                TextButton({ browser.refresh(true) }, enabled = !browser.loading) { Text(stringResource(R.string.refresh)) }
            }
        }
        if (browser.loading) LinearProgressIndicator(Modifier.fillMaxWidth())
        LazyColumn(state = scroll) {
            if (results != null && selection?.isMusic == true && results.parent == null) item {
                Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    for (tab in tabs) FilterChip(results.view == tab, {
                        focus.clearFocus()
                        draft = ""
                        browser.open(LibraryResults(selection, view = tab))
                    }, { Text(stringResource(tab.label)) })
                }
            }
            if (available.isNotEmpty() && results?.parent == null) item {
                OutlinedTextField(draft, { draft = it }, Modifier.fillMaxWidth(), singleLine = true,
                    label = { Text(stringResource(if (selection == null) R.string.search_all else R.string.search_library)) },
                    keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                    keyboardActions = KeyboardActions(onSearch = { submit(selection) }))
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    if (music) Box(Modifier.weight(1f)) {
                        var expanded by remember { mutableStateOf(false) }
                        val label = stringResource(target.label)
                        val description = "${stringResource(R.string.search)} · $label"
                        OutlinedButton({ expanded = true }, Modifier.semantics { contentDescription = description }) {
                            Text(label)
                            ExposedDropdownMenuDefaults.TrailingIcon(expanded)
                        }
                        DropdownMenu(expanded, { expanded = false }) {
                            for (view in searchable) {
                                DropdownMenuItem(text = { Text(stringResource(view.label)) },
                                    leadingIcon = { RadioButton(view == target, onClick = null) },
                                    onClick = { target = view; expanded = false })
                            }
                        }
                    }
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
                                trailingContent = {
                                    TextButton({ removing = library }, enabled = !browser.loading) {
                                        Text(stringResource(R.string.disconnect_server))
                                    }
                                },
                                modifier = Modifier.clickable(role = Role.Button) { submit(library) })
                        }
                    }
                }
            } else {
                if (results.query.isNotEmpty()) item {
                    Text(stringResource(R.string.results_for, results.query), Modifier.padding(vertical = 8.dp))
                }
                if (results.tracks.isEmpty() && results.items.isEmpty() && !browser.loading && browser.error == null && !results.hasMore) item {
                    Text(stringResource(R.string.no_results), Modifier.padding(vertical = 12.dp))
                }
                items(results.items) { item ->
                    val library = browser.source(item) ?: return@items
                    val details = if (selection != null) item.subtitle else
                        listOf(item.subtitle, library.service, library.name).filter(String::isNotBlank).joinToString(" · ")
                    ListItem(
                        headlineContent = { Text(item.title) },
                        supportingContent = if (details.isBlank()) null else ({ Text(details) }),
                        leadingContent = if (results.view == LibraryView.GENRES) null else ({
                            Thumbnail(player, library, item, results.view == LibraryView.ARTISTS)
                        }),
                        trailingContent = {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                val label = stringResource(R.string.download) + " · " + item.title
                                if (results.view != LibraryView.GENRES) IconButton(
                                    { player.change { downloadGroup(library, results.view, item.id) } },
                                    Modifier.description(label)
                                ) { Text("↓", style = MaterialTheme.typography.titleLarge) }
                                Text("›", style = MaterialTheme.typography.titleLarge)
                            }
                        },
                        modifier = Modifier.clickable(role = Role.Button) {
                            focus.clearFocus()
                            draft = ""
                            browser.enter(item)
                        }
                    )
                }
                itemsIndexed(results.tracks) { index, track ->
                    val details = listOfNotNull(track.artist, track.album, services[track.provider])
                        .filter(String::isNotBlank).joinToString(" · ")
                    ListItem(
                        headlineContent = { Text(track.title.ifBlank { stringResource(R.string.unknown_track) }) },
                        supportingContent = { Text(marks.prefix(index) + details) },
                        trailingContent = { Row { star(index); TrackMenu(player, track, marks, index) } },
                        modifier = Modifier.clickable(role = Role.Button) {
                            player.chooseTracks(results.tracks, index, fromCatalog = true)
                            dismiss()
                        }
                    )
                }
            }
            browser.error?.let { notice ->
                item { Text(notice.localized(), color = MaterialTheme.colorScheme.error) }
                if (results != null && !results.hasMore) item {
                    TextButton({ browser.open(results) }) { Text(stringResource(R.string.retry)) }
                }
            }
            if (results?.hasMore == true) item {
                OutlinedButton(browser::more, Modifier.fillMaxWidth(), enabled = !browser.loading) {
                    Text(stringResource(R.string.load_more))
                }
            }
        }
    }
}

@Composable
private fun Thumbnail(player: PlayerService, library: MediaLibrary, item: LibraryItem, artist: Boolean) {
    val cover = item.coverId
    var bitmap by remember(library, cover) { mutableStateOf<ImageBitmap?>(null) }
    LaunchedEffect(library, cover) {
        if (cover != null) {
            bitmap = player.libraryRequest {
                runCatching {
                    val bytes = artwork(library, cover)
                    artwork(bytes, 160)?.asImageBitmap()
                }.getOrNull()
            }
        }
    }
    Surface(Modifier.size(48.dp), shape = if (artist) CircleShape else MaterialTheme.shapes.small,
        color = MaterialTheme.colorScheme.secondaryContainer) {
        val image = bitmap
        if (image != null) Image(image, null, contentScale = ContentScale.Crop)
        else Box(contentAlignment = Alignment.Center) { Text("♪") }
    }
}
