package app.ferrodeck

import android.net.Uri
import android.util.Base64
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.StringRes
import androidx.browser.customtabs.CustomTabsIntent
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlinx.coroutines.*
import uniffi.ferrodeck_ffi.*
import uniffi.ferrodeck_ffi.Transport

internal enum class LibraryPage(@StringRes val title: Int) {
    LIBRARIES(R.string.libraries), SOURCES(R.string.sources), PLAYLISTS(R.string.playlists),
    DOWNLOADS(R.string.downloads), RADIO(R.string.radio), PLAYBACK(R.string.playback), CACHE(R.string.cache),
    QUEUE(R.string.queue)
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun LibraryScreen(player: PlayerService, initial: LibraryPage, dismiss: () -> Unit) {
    var page by rememberSaveable { mutableStateOf(initial) }
    var error by remember { mutableStateOf<Notice?>(null) }
    var busy by remember { mutableStateOf(false) }
    var library by remember { mutableStateOf<MusicLibrary?>(null) }
    val scope = rememberCoroutineScope()
    fun run(action: suspend () -> Unit) {
        if (busy) return
        busy = true
        error = null
        scope.launch {
            try { action() }
            catch (e: CancellationException) { throw e }
            catch (e: Exception) { error = e.notice(R.string.operation_failed) }
            finally { busy = false }
        }
    }
    LaunchedEffect(player) {
        run { library = withContext(Dispatchers.IO) { player.library } }
        player.watchDownloads()
    }
    Dialog(dismiss, DialogProperties(usePlatformDefaultWidth = false)) {
        Surface(Modifier.fillMaxSize()) {
            Column(Modifier.fillMaxSize().safeDrawingPadding().imePadding().padding(horizontal = 12.dp)) {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    PrimaryScrollableTabRow(page.ordinal, Modifier.weight(1f), edgePadding = 0.dp) {
                        for (tab in LibraryPage.entries) {
                            Tab(page == tab, onClick = { page = tab; error = null }, enabled = !busy,
                                text = { Text(stringResource(tab.title), maxLines = 1) })
                        }
                    }
                    TextButton(onClick = dismiss) { Text(stringResource(R.string.done)) }
                }
                if (busy) LinearProgressIndicator(Modifier.fillMaxWidth())
                (error ?: player.notice ?: player.downloads.error?.let(Notice::Core))?.let {
                    Text(it.localized(), color = MaterialTheme.colorScheme.error)
                }
                val waiting = player.downloads.waiting.toInt()
                if (waiting > 0) Text(stringResource(R.string.downloads_waiting, waiting))
                library?.let { lib ->
                    when (page) {
                        LibraryPage.LIBRARIES -> Libraries(player, dismiss) { page = LibraryPage.SOURCES }
                        LibraryPage.SOURCES -> Sources(player, lib, ::run, busy) { page = LibraryPage.LIBRARIES }
                        LibraryPage.PLAYLISTS -> Playlists(player, lib, ::run, dismiss)
                        LibraryPage.DOWNLOADS -> Downloads(player, dismiss)
                        LibraryPage.RADIO -> Radio(player, ::run, busy, dismiss)
                        LibraryPage.PLAYBACK -> PlaybackOptions(player)
                        LibraryPage.CACHE -> CacheSettings(player, lib, ::run)
                        LibraryPage.QUEUE -> Queue(player, dismiss)
                    }
                }
            }
        }
    }
}

internal typealias Run = (suspend () -> Unit) -> Unit

@Composable
private fun CacheSettings(player: PlayerService, lib: MusicLibrary, run: Run) {
    var info by remember { mutableStateOf(lib.cacheInfo()) }
    var custom by remember { mutableStateOf((info.limit / 1_000_000uL).toString()) }
    var clear by remember { mutableStateOf(false) }
    val playing = player.status?.playing == true
    LaunchedEffect(playing) {
        do {
            info = withContext(Dispatchers.IO) { lib.cacheInfo() }
            if (playing) delay(1000)
        } while (playing)
    }
    fun set(limit: ULong, auto: Boolean = info.automatic) = run {
        withContext(Dispatchers.IO) { lib.configureCache(limit, auto) }
        info = lib.cacheInfo()
        custom = limit.toString()
    }
    Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(stringResource(R.string.cache_title), style = MaterialTheme.typography.titleLarge)
        Text(stringResource(R.string.cache_used,
            (info.audio + info.covers).toDouble() / 1e6, info.audio.toDouble() / 1e6, info.covers.toDouble() / 1e6))
        val limit = info.limit / 1_000_000uL
        listOf(0, 256, 512, 1000, 2000, 5000, 10000).chunked(3).forEach { group ->
            Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                for (n in group) FilterChip(limit == n.toULong(), { set(n.toULong()) }, {
                    Text(when {
                        n == 0 -> stringResource(R.string.disabled)
                        n < 1000 -> stringResource(R.string.size_mb, n)
                        else -> stringResource(R.string.size_gb, n / 1000)
                    })
                })
            }
        }
        Row(verticalAlignment = Alignment.CenterVertically) {
            OutlinedTextField(custom, { custom = it }, Modifier.weight(1f), singleLine = true,
                label = { Text(stringResource(R.string.custom_size)) }, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number))
            TextButton(onClick = { custom.toULongOrNull()?.let { set(it) } }, enabled = validCacheSize(custom)) {
                Text(stringResource(R.string.apply))
            }
        }
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(stringResource(R.string.automatic_cache), Modifier.weight(1f))
            Switch(info.automatic, { set(limit, it) }, enabled = limit > 0uL)
        }
        OutlinedButton(onClick = { clear = true }) { Text(stringResource(R.string.clear_cache)) }
        if (clear) Confirm(stringResource(R.string.confirm_clear), { clear = false }) {
            run { withContext(Dispatchers.IO) { lib.clearCache() }; info = lib.cacheInfo() }
        }
    }
}

internal fun validCacheSize(text: String) = text.toULongOrNull()?.let { it in 1uL..(ULong.MAX_VALUE / 1_000_000uL) } == true

@Composable
internal fun Confirm(title: String, close: () -> Unit, yes: () -> Unit) {
    AlertDialog(close, title = { Text(title) }, dismissButton = { TextButton(close) { Text(stringResource(R.string.cancel)) } },
        confirmButton = { TextButton({ close(); yes() }) { Text(stringResource(R.string.delete)) } })
}

@Composable
private fun Playlists(player: PlayerService, lib: MusicLibrary, run: Run, dismiss: () -> Unit) {
    var lists by remember { mutableStateOf(emptyList<SavedList>()) }
    var selected by rememberSaveable { mutableIntStateOf(0) }
    var name by remember { mutableStateOf("") }
    var deleting by remember { mutableStateOf(false) }
    var json by rememberSaveable { mutableStateOf(false) }
    val resolver = LocalContext.current.contentResolver
    val importName = stringResource(R.string.import_list)
    val current = player.current
    fun edit(action: () -> Unit) = run {
        lists = withContext(Dispatchers.IO) { action(); lib.lists() }
        player.playlistRevision++
        selected = selected.coerceIn(0, maxOf(0, lists.lastIndex))
        name = ""
    }
    LaunchedEffect(lib) { edit {} }
    val index = selected.toUInt()
    val list = lists.getOrNull(selected)
    val load = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) edit {
            val bytes = requireNotNull(resolver.openInputStream(uri)).use { input ->
                val buffer = ByteArray(2 * 1024 * 1024 + 1)
                var n = 0
                while (n < buffer.size) {
                    val count = input.read(buffer, n, buffer.size - n)
                    if (count < 0) break
                    require(count > 0)
                    n += count
                }
                require(n < buffer.size)
                buffer.decodeToString(0, n, throwOnInvalidSequence = true)
            }
            selected = lib.importList(bytes, importName, json, listOfNotNull(current)).toInt()
        }
    }
    val save = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("text/plain")) { uri ->
        if (uri != null) run {
            withContext(Dispatchers.IO) {
                val data = lib.exportList(index, json)
                requireNotNull(resolver.openOutputStream(uri, "wt")).bufferedWriter().use { it.write(data) }
            }
        }
    }
    LazyColumn {
        item {
            Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                lists.forEachIndexed { i, item ->
                    FilterChip(selected == i, { selected = i; name = "" }, { Text(item.name) })
                }
            }
            OutlinedTextField(name, { name = it }, Modifier.fillMaxWidth(), singleLine = true, label = { Text(stringResource(R.string.playlist_name)) })
            Row(Modifier.horizontalScroll(rememberScrollState())) {
                TextButton({ edit { selected = lib.createList(name).toInt() } }, enabled = name.isNotBlank()) { Text(stringResource(R.string.create)) }
                if (list != null) {
                    TextButton({ edit { lib.renameList(index, name) } }, enabled = name.isNotBlank()) { Text(stringResource(R.string.rename)) }
                    TextButton({ deleting = true }) { Text(stringResource(R.string.delete)) }
                    TextButton({ edit { lib.moveList(index, index - 1u); selected-- } }, enabled = selected > 0) {
                        Text(stringResource(R.string.playlist_up))
                    }
                    TextButton({ edit { lib.moveList(index, index + 1u); selected++ } }, enabled = selected < lists.lastIndex) {
                        Text(stringResource(R.string.playlist_down))
                    }
                }
            }
            Row(Modifier.horizontalScroll(rememberScrollState())) {
                FilterChip(!json, { json = false }, { Text(stringResource(R.string.format_m3u8)) })
                FilterChip(json, { json = true }, { Text(stringResource(R.string.format_json)) })
                TextButton({ load.launch(arrayOf("*/*")) }) { Text(stringResource(R.string.import_list)) }
                if (list?.tracks?.any { it.provider.isNotEmpty() } == true) {
                    TextButton({ player.change { download(list.tracks) } }) { Text(stringResource(R.string.download)) }
                }
                if (list != null) TextButton({ save.launch(list.name + if (json) ".json" else ".m3u8") }) { Text(stringResource(R.string.export_list)) }
            }
            if (list != null && current?.live == false) Button({ edit { player.rememberFile(current); lib.addTrack(index, current) } }) {
                Text(stringResource(R.string.add_track, current.title))
            }
        }
        if (list != null) itemsIndexed(list.tracks) { i, song ->
            val p = i.toUInt()
            TextButton({ player.chooseTracks(list.tracks, i); dismiss() }) { Text(song.label()) }
            Row(Modifier.horizontalScroll(rememberScrollState())) {
                TextButton({ edit { lib.moveTrack(index, p, p - 1u) } }, enabled = i > 0) { Text(stringResource(R.string.up)) }
                TextButton({ edit { lib.moveTrack(index, p, p + 1u) } }, enabled = i < list.tracks.lastIndex) { Text(stringResource(R.string.down)) }
                TextButton({ edit { lib.removeTrack(index, p) } }) { Text(stringResource(R.string.remove)) }
            }
        }
    }
    if (deleting && list != null) Confirm(stringResource(R.string.confirm_delete, list.name), { deleting = false }) { edit { lib.deleteList(index) } }
}

internal fun MusicTrack.label() = listOf(title.ifBlank { path.substringAfterLast('/') }, artist,
    provider.substringBefore('-')).filter(String::isNotBlank).joinToString(" · ")

@Composable
private fun Queue(player: PlayerService, dismiss: () -> Unit) {
    val tracks = player.queue
    val star = playlistStar(player, tracks)
    val marks = trackMarks(player, tracks)
    LazyColumn {
        if (tracks.isEmpty()) item { Text(stringResource(R.string.no_results)) }
        itemsIndexed(tracks) { i, track ->
            ListItem(
                headlineContent = { Text(track.label()) },
                leadingContent = { Text((i + 1).toString()) },
                supportingContent = marks.prefix(i).takeIf(String::isNotEmpty)?.let { { Text(it) } },
                trailingContent = {
                    Row {
                        if (!track.live) star(i)
                        TrackMenu(player, track, marks, i)
                    }
                },
                modifier = Modifier.clickable(role = Role.Button) { player.select(tracks, i); dismiss() }
            )
        }
    }
}

@Composable
internal fun playlistStar(player: PlayerService, tracks: List<MusicTrack>): @Composable (Int) -> Unit {
    var pending by remember { mutableStateOf<MusicTrack?>(null) }
    var saved by remember(tracks) { mutableStateOf(emptyList<Boolean>()) }
    LaunchedEffect(tracks, player.playlistRevision) {
        if (tracks.isNotEmpty()) {
            try { saved = player.libraryRequest { playlistMembership(tracks) } }
            catch (e: CancellationException) { throw e }
            catch (_: Exception) { saved = emptyList() }
        }
    }
    pending?.let { PlaylistPicker(player, it) { pending = null } }
    return { i ->
        val track = tracks[i]
        val included = saved.getOrNull(i) == true
        val label = stringResource(R.string.add_to_playlist) + " · " + track.label() +
            if (included) " · " + stringResource(R.string.already_added) else ""
        IconButton({ pending = track }, Modifier.description(label)) {
            Text(if (included) "★" else "☆", style = MaterialTheme.typography.headlineSmall,
                color = MaterialTheme.colorScheme.primary)
        }
    }
}

@Composable
private fun PlaylistPicker(player: PlayerService, track: MusicTrack, dismiss: () -> Unit) {
    val scope = rememberCoroutineScope()
    var busy by remember { mutableStateOf(true) }
    var error by remember { mutableStateOf<Notice?>(null) }
    var choices by remember { mutableStateOf(emptyList<PlaylistChoice>()) }
    var name by remember { mutableStateOf("") }
    var added by remember { mutableStateOf<UInt?>(null) }
    var created by remember { mutableStateOf(false) }
    val service = remember(track) { playlistService(track.provider, track.id) }
    var server by remember { mutableStateOf(false) }
    var lists by remember { mutableStateOf(emptyList<ServerPlaylist>()) }
    var confirm by remember { mutableStateOf<Int?>(null) }
    var sent by remember { mutableStateOf<String?>(null) }
    var uncertain by remember { mutableStateOf(false) }
    LaunchedEffect(track, server) {
        try {
            if (server) lists = player.libraryRequest { serverPlaylists(track) }
            else choices = player.libraryRequest { playlistChoices(track) }
        }
        catch (e: CancellationException) { throw e }
        catch (e: Exception) { error = e.notice(R.string.operation_failed) }
        finally { busy = false }
    }
    fun save(index: UInt?) {
        if (busy) return
        busy = true
        error = null
        val undo = added
        val title = name.trim()
        scope.launch {
            try {
                val target = player.libraryRequest {
                    if (undo != null) {
                        undoPlaylistAdd(undo, track, created)
                        return@libraryRequest null
                    }
                    player.rememberFile(track)
                    if (index == null) createListWithTrack(title, track)
                    else { addTrack(index, track); index }
                }
                player.playlistRevision++
                if (undo != null) dismiss() else {
                    created = index == null
                    added = target
                }
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) { error = e.notice(R.string.operation_failed) }
            finally { busy = false }
        }
    }
    fun send(index: Int) {
        if (busy) return
        val list = lists.getOrNull(index)
        val title = list?.name ?: name.trim()
        busy = true
        scope.launch {
            try {
                player.libraryRequest { saveToServer(track, list, if (list == null) title else "") }
                sent = title
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) { error = e.notice(R.string.operation_failed); uncertain = true }
            finally { busy = false }
        }
    }
    AlertDialog(
        onDismissRequest = { if (!busy) dismiss() },
        title = { Text(if (server) stringResource(R.string.server_playlists) + " · " + service
            else stringResource(R.string.add_to_playlist)) },
        text = {
            LazyColumn {
                item {
                    Text(track.label(), maxLines = 2)
                    if (busy) LinearProgressIndicator(Modifier.fillMaxWidth())
                    error?.let { Text(it.localized(), color = MaterialTheme.colorScheme.error) }
                }
                val completed = added
                val pending = confirm
                val savedName = sent
                if (server && error != null) {
                    if (uncertain) item { Text(stringResource(R.string.check_server)) }
                } else if (savedName != null) item {
                    Text(stringResource(R.string.added_to, savedName))
                } else if (pending != null) item {
                    Text(lists.getOrNull(pending)?.name ?: name.trim())
                    Button({ send(pending) }, enabled = !busy) { Text(stringResource(R.string.save_to_server)) }
                } else if (completed != null) item {
                    Text(stringResource(R.string.added_to, if (created) name.trim() else choices[completed.toInt()].name))
                    TextButton({ save(null) }, enabled = !busy) { Text(stringResource(R.string.undo)) }
                } else {
                    item {
                        if (!server && service.isNotEmpty()) TextButton({
                            busy = true
                            error = null
                            name = ""
                            server = true
                        }, enabled = !busy) { Text(stringResource(R.string.server_playlists) + " · " + service) }
                        OutlinedTextField(name, { name = it }, Modifier.fillMaxWidth(), singleLine = true,
                            enabled = !busy, label = { Text(stringResource(R.string.new_playlist)) })
                        TextButton({ if (server) confirm = -1 else save(null) }, enabled = !busy && name.isNotBlank()) {
                            Text(stringResource(R.string.create_add))
                        }
                    }
                    if (server) itemsIndexed(lists) { i, list ->
                        TextButton({ confirm = i }, Modifier.fillMaxWidth(), enabled = !busy) { Text(list.name) }
                    } else itemsIndexed(choices) { i, choice ->
                        TextButton({ save(i.toUInt()) }, Modifier.fillMaxWidth(), enabled = !busy) {
                            Text(choice.name, Modifier.weight(1f))
                            if (choice.included) Text("✓ " + stringResource(R.string.add_again))
                        }
                    }
                }
            }
        },
        confirmButton = {
            TextButton(dismiss, enabled = !busy) { Text(stringResource(if (added == null && sent == null) R.string.cancel else R.string.done)) }
        }
    )
}

@Composable
private fun Sources(player: PlayerService, lib: MusicLibrary, run: Run, busy: Boolean, showLibraries: () -> Unit) {
    val context = LocalContext.current
    val credentials = remember { Credentials(context.applicationContext) }
    var provider by rememberSaveable { mutableStateOf("Jellyfin") }
    var rememberPlex by remember { mutableStateOf(true) }
    var expanded by remember { mutableStateOf(false) }
    var server by remember(provider) { mutableStateOf("") }
    var user by remember(provider) { mutableStateOf("") }
    var secret by remember(provider) { mutableStateOf("") }
    var code by remember(provider) { mutableStateOf<String?>(null) }
    var notice by remember(provider) { mutableStateOf("") }
    var zones by remember { mutableStateOf(emptyList<Zone>()) }
    var assistantConnected by remember { mutableStateOf(false) }
    var selectedZone by remember { mutableStateOf<String?>(null) }
    val browser = remember { CustomTabsIntent.Builder().build() }
    val client = when (provider) {
        "Spotify" -> BuildConfig.FERRODECK_SPOTIFY_CLIENT_ID
        "TIDAL" -> BuildConfig.FERRODECK_TIDAL_CLIENT_ID
        else -> ""
    }
    suspend fun refreshZones() {
        val (available, assistant) = withContext(Dispatchers.IO) { lib.zones() to lib.assistantConnected() }
        zones = available
        assistantConnected = assistant
        if (!assistant || available.none { it.id == selectedZone }) selectedZone = null
    }
    LaunchedEffect(lib) { run { refreshZones() } }
    fun send(zone: Zone, action: Transport) = run {
        withContext(Dispatchers.IO) { lib.control(zone.id, action) }
        refreshZones()
    }
    val selected = zones.firstOrNull { it.id == selectedZone }
    if (selected != null && assistantConnected) {
        AssistantTracks(lib, selected, run, busy, { selectedZone = null }, { send(selected, it) }, ::refreshZones)
        return
    }
    LazyColumn(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        item {
            Box {
                OutlinedButton({ expanded = true }, enabled = !busy) { Text(stringResource(R.string.service, provider)) }
                DropdownMenu(expanded, { expanded = false }) {
                    for (name in listOf("Jellyfin", "Navidrome", "Airsonic", "Emby", "Plex",
                        "Audiobookshelf", "Volumio", "Roon Server", "Music Assistant", "MPD",
                        "Spotify", "TIDAL", "Apple Music", "Deezer", "OpenSubsonic", "WebDAV")) {
                        DropdownMenuItem({ Text(name) }, { expanded = false; provider = name })
                    }
                }
            }
            if (provider in listOf("Spotify", "TIDAL", "Apple Music", "Deezer")) {
                if (client.isEmpty()) Text(stringResource(R.string.no_native_login))
                else {
                    Text(stringResource(R.string.login_only))
                    Button({
                        run {
                            val redirect = "app.ferrodeck.android://auth/" + provider.lowercase()
                            browser.launchUrl(context, Uri.parse(lib.startLogin(provider, client, redirect)))
                        }
                    }) { Text(stringResource(R.string.sign_in)) }
                }
            } else {
                val openSubsonic = provider == "OpenSubsonic"
                val account = openSubsonic || provider in listOf("Airsonic", "Emby", "Audiobookshelf", "WebDAV")
                val assistant = provider == "Music Assistant"
                val token = provider == "Navidrome" || assistant || (openSubsonic && user.isEmpty())
                val http = assistant && server.trimStart().startsWith("http://", ignoreCase = true)
                val scope = "$provider\n${server.trim()}"
                val pin = code
                if (pin != null) {
                    Text(stringResource(R.string.confirm_code, pin, if (provider == "Plex") "plex.tv/link" else "Jellyfin"))
                    if (provider == "Plex") TextButton({ browser.launchUrl(context, Uri.parse("https://plex.tv/link")) }) {
                        Text(stringResource(R.string.open_plex))
                    }
                    Button({
                        run {
                            val approved = player.libraryRequest { confirmLogin() }
                            if (approved == null) notice = context.getString(R.string.pending)
                            else {
                                code = null
                                if (approved.isNotEmpty() && rememberPlex) {
                                    try {
                                        withContext(Dispatchers.IO) {
                                            credentials.save("Plex", Base64.encodeToString(approved, Base64.NO_WRAP))
                                        }
                                    } catch (e: CancellationException) { throw e }
                                    catch (_: Exception) {
                                        notice = context.getString(R.string.plex_save_error)
                                        return@run
                                    }
                                }
                                showLibraries()
                            }
                        }
                    }) { Text(stringResource(R.string.check_approval)) }
                    TextButton({ code = null; notice = "" }, enabled = !busy) { Text(stringResource(R.string.cancel)) }
                } else {
                    if (provider == "Plex") {
                        TextButton({ run {
                            val saved = withContext(Dispatchers.IO) { credentials.read("Plex") }
                            if (saved == null) notice = context.getString(R.string.no_saved_plex)
                            else {
                                player.libraryRequest { restorePlex(Base64.decode(saved, Base64.NO_WRAP)) }
                                showLibraries()
                            }
                        } }, enabled = !busy) { Text(stringResource(R.string.restore_plex)) }
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Checkbox(rememberPlex, { rememberPlex = it }, enabled = !busy)
                            Text(stringResource(R.string.remember_plex))
                        }
                    }
                    if (provider == "WebDAV") Text(stringResource(R.string.webdav_hint))
                    if (provider == "Roon Server") Text(stringResource(R.string.roon_hint))
                    if (provider == "MPD") Text(stringResource(R.string.mpd_hint))
                    if (provider == "Volumio") Text(stringResource(R.string.volumio_hint))
                    if (assistant) Text(stringResource(R.string.assistant_hint))
                    if (openSubsonic) Text(stringResource(R.string.opensubsonic_hint))
                    if (provider != "Plex") OutlinedTextField(server, { server = it; secret = "" }, Modifier.fillMaxWidth(),
                        placeholder = { if (assistant) Text(stringResource(R.string.assistant_address)) },
                        singleLine = true, label = { Text(stringResource(R.string.server_address)) })
                    if (account) OutlinedTextField(user, {
                        if (openSubsonic) secret = ""
                        user = it
                    }, Modifier.fillMaxWidth(), singleLine = true,
                        label = { Text(stringResource(R.string.username)) })
                    if (account || token) OutlinedTextField(secret, { secret = it }, Modifier.fillMaxWidth(), singleLine = true,
                        label = { Text(stringResource(when {
                            assistant -> R.string.profile_token
                            token -> R.string.api_key
                            else -> R.string.password
                        })) },
                        visualTransformation = PasswordVisualTransformation(),
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password))
                    if (token) Text(stringResource(R.string.token_hint))
                    if (http) Text(stringResource(R.string.http_warning), color = MaterialTheme.colorScheme.error)
                    Button({
                        val value = secret
                        secret = ""
                        notice = ""
                        val name = provider
                        val address = server.trim()
                        val username = user
                        run {
                            code = player.libraryRequest {
                                val key = if (token && value.isBlank()) credentials.read(scope).orEmpty() else value
                                val result = login(name, address, username, key)
                                if (token) credentials.save(scope, key)
                                result
                            }
                            if (code == null) {
                                if (name in listOf("Music Assistant", "Roon Server", "Volumio", "MPD")) {
                                    notice = context.getString(R.string.connected)
                                    refreshZones()
                                } else showLibraries()
                            }
                        }
                    }, enabled = !busy) { Text(stringResource(if (http) R.string.connect_http else R.string.connect)) }
                }
            }
            if (notice.isNotEmpty()) Text(notice)
            player.authorization?.let { Text(it.localized()) }
            Row(Modifier.horizontalScroll(rememberScrollState())) {
                TextButton({ run {
                    try { player.libraryRequest { refreshLibraries() } }
                    finally { refreshZones() }
                } }) { Text(stringResource(R.string.refresh)) }
                TextButton({
                    run {
                        code = null
                        notice = ""
                        zones = emptyList()
                        withContext(Dispatchers.IO + NonCancellable) {
                            try { player.disconnect() } finally { credentials.clear() }
                        }
                    }
                }) { Text(stringResource(R.string.disconnect_all)) }
            }
        }
        if (zones.isNotEmpty()) item {
            Text(stringResource(R.string.remote_control), style = MaterialTheme.typography.titleMedium)
        }
        itemsIndexed(zones) { _, zone ->
            ZoneControls(zone) { send(zone, it) }
            if (assistantConnected) {
                OutlinedButton({ selectedZone = zone.id }, enabled = !busy) {
                    Text(stringResource(R.string.browse_tracks))
                }
            }
        }
    }
}

@Composable
private fun ZoneControls(zone: Zone, send: (Transport) -> Unit) {
    Text(stringResource(R.string.zone_track, zone.name, zone.title, zone.artist))
    Row(Modifier.horizontalScroll(rememberScrollState())) {
        TextButton({ send(Transport.PREVIOUS) }) { Text(stringResource(R.string.previous)) }
        TextButton({ send(if (zone.playing) Transport.PAUSE else Transport.PLAY) }) {
            Text(stringResource(if (zone.playing) R.string.pause else R.string.play))
        }
        TextButton({ send(Transport.NEXT) }) { Text(stringResource(R.string.next)) }
    }
    zone.volume?.let { volume ->
        Row(Modifier.horizontalScroll(rememberScrollState()), verticalAlignment = Alignment.CenterVertically) {
            TextButton({ send(Transport.VOLUME_DOWN) }, Modifier.description(stringResource(R.string.volume_down))) {
                Text(stringResource(R.string.decrease))
            }
            Text(stringResource(R.string.zone_volume, stringResource(R.string.volume), volume.toInt()))
            TextButton({ send(Transport.VOLUME_UP) }, Modifier.description(stringResource(R.string.volume_up))) {
                Text(stringResource(R.string.increase))
            }
        }
    }
}

@Composable
private fun AssistantTracks(
    lib: MusicLibrary, zone: Zone, run: Run, busy: Boolean, back: () -> Unit,
    send: (Transport) -> Unit, refresh: suspend () -> Unit
) {
    var draft by remember { mutableStateOf("") }
    var query by remember { mutableStateOf("") }
    var page by remember { mutableStateOf<RemotePage?>(null) }
    var number by remember { mutableStateOf(0u) }
    var queued by remember { mutableStateOf<ULong?>(null) }
    val scroll = rememberLazyListState()
    val focus = LocalFocusManager.current
    fun load(text: String, next: UInt) = run {
        focus.clearFocus()
        page = withContext(Dispatchers.IO) { lib.tracks(text, next) }
        query = text
        number = next
        queued = null
        scroll.scrollToItem(0)
    }
    fun play(track: RemoteTrack, append: Boolean) = run {
        queued = null
        withContext(Dispatchers.IO) { lib.playTrack(zone.id, track.id, append) }
        if (append) queued = track.id else refresh()
    }
    BackHandler(onBack = back)
    LaunchedEffect(zone.id) { load("", 0u) }
    Row(verticalAlignment = Alignment.CenterVertically) {
        TextButton(back) { Text(stringResource(R.string.back)) }
        Text(zone.name, style = MaterialTheme.typography.titleMedium)
    }
    LazyColumn(state = scroll) {
        item {
            ZoneControls(zone, send)
            Row(verticalAlignment = Alignment.CenterVertically) {
                OutlinedTextField(draft, { draft = it }, Modifier.weight(1f), enabled = !busy, singleLine = true,
                    label = { Text(stringResource(R.string.search_library)) },
                    keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                    keyboardActions = KeyboardActions(onSearch = { load(draft.trim(), 0u) }))
                TextButton({ load(draft.trim(), 0u) }, enabled = !busy) { Text(stringResource(R.string.search)) }
            }
            if (query.isNotEmpty()) Text(stringResource(R.string.results_for, query))
            if (page?.tracks?.isEmpty() == true) Text(stringResource(R.string.no_results))
        }
        itemsIndexed(page?.tracks.orEmpty()) { _, track ->
            ListItem(
                headlineContent = { Text(track.title) },
                supportingContent = { Text(track.artist) },
                trailingContent = {
                    Column {
                        TextButton({ play(track, false) }, enabled = !busy) { Text(stringResource(R.string.play)) }
                        TextButton({ play(track, true) }, enabled = !busy) {
                            Text(stringResource(if (queued == track.id) R.string.queued else R.string.add_to_queue))
                        }
                    }
                }
            )
        }
        if (number > 0u || page?.more == true) item {
            Row(Modifier.horizontalScroll(rememberScrollState())) {
                TextButton({ load(query, number - 1u) }, enabled = !busy && number > 0u) {
                    Text(stringResource(R.string.previous_page))
                }
                TextButton({ load(query, number + 1u) }, enabled = !busy && page?.more == true) {
                    Text(stringResource(R.string.next_page))
                }
            }
        }
    }
}
