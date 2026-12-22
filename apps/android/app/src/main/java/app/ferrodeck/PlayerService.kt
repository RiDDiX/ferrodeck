package app.ferrodeck

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.res.Configuration
import android.graphics.Bitmap
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.media.MediaMetadata
import android.media.session.MediaSession
import android.media.session.PlaybackState
import android.net.ConnectivityManager
import android.net.Uri
import android.os.Binder
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.ContextCompat
import kotlinx.coroutines.*
import kotlinx.coroutines.android.asCoroutineDispatcher
import uniffi.ferrodeck_ffi.Chapter
import uniffi.ferrodeck_ffi.DownloadStatus
import uniffi.ferrodeck_ffi.MusicLibrary
import uniffi.ferrodeck_ffi.MusicTrack
import uniffi.ferrodeck_ffi.Playback
import uniffi.ferrodeck_ffi.PlaybackListener
import uniffi.ferrodeck_ffi.PlaybackStatus

class PlayerService : Service() {
    inner class LocalBinder : Binder() {
        val service get() = this@PlayerService
    }

    override fun onBind(intent: Intent): IBinder = LocalBinder()
    private val thread = HandlerThread("Playback")
    private lateinit var worker: Handler
    private var channelName: String? = null
    private lateinit var session: MediaSession
    internal val mediaToken get() = session.sessionToken
    @Volatile internal var car: CarBrowser? = null
    private val controls = PlaybackState.ACTION_PLAY_PAUSE or PlaybackState.ACTION_PLAY or PlaybackState.ACTION_PAUSE or
        PlaybackState.ACTION_STOP or PlaybackState.ACTION_PLAY_FROM_MEDIA_ID or PlaybackState.ACTION_PLAY_FROM_SEARCH
    private val manager by lazy { getSystemService(AudioManager::class.java)!! }
    private val player = lazy {
        Playback().apply {
            setListener(object : PlaybackListener {
                override fun finished() { worker.post(tick) }
            })
            setReporting(options.report)
            setLoudness(options.loudness)
        }
    }
    private val audio get() = player.value
    @Volatile private var opened: Track? = null
    internal val file get() = opened?.path
    private val shelf = lazy { MusicLibrary(filesDir.path, cacheDir.path) }
    internal val library get() = shelf.value
    // A newer native request cancels an older one still running and discards its late result.
    internal suspend fun <T> libraryRequest(action: MusicLibrary.() -> T) =
        withContext(Dispatchers.IO) { library.action() }
    private val network = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private var tracks by mutableStateOf(emptyList<MusicTrack>(), androidx.compose.runtime.referentialEqualityPolicy())
    internal var queue: List<MusicTrack>
        get() = tracks
        private set(value) {
            tracks = value
            car?.queueChanged(value)
        }
    internal var playlistRevision by mutableIntStateOf(0)
    /** Grows when favorites or downloads change. */
    internal var markRevision by mutableIntStateOf(0)
        private set
    internal var downloads by mutableStateOf(DownloadStatus(0u, 0uL, 0u, null))
        private set
    private var watching: Job? = null
    internal var notice by mutableStateOf<Notice?>(null)
        private set
    internal var options by mutableStateOf(Options())
        private set
    private var chosen = emptySet<Uri>()
    internal var authorization by mutableStateOf<Notice?>(null)
        private set
    internal var chapters by mutableStateOf(emptyList<Chapter>())
        private set
    internal var current by mutableStateOf<MusicTrack?>(null)
        private set
    private var position = -1
    @Volatile private var closed = false
    @Volatile internal var analyzing = false
    internal var spectrum by mutableStateOf(emptyList<Float>())
        private set
    @Volatile internal var refreshMs = 0L
        set(value) {
            if (field == value) return
            field = value
            if (value > 0) worker.post(tick)
        }
    internal var tags by mutableStateOf<Tags?>(null)
        private set
    internal var status by mutableStateOf<PlaybackStatus?>(null)
        private set
    internal var error by mutableStateOf<Notice?>(null)
        private set
    internal var loading by mutableStateOf(false)
        private set
    internal var hasPrevious by mutableStateOf(false)
        private set
    internal var hasNext by mutableStateOf(false)
        private set
    internal var bands by mutableStateOf(List(10) { 0f })
        private set
    internal var preamp by mutableStateOf(0f)
        private set
    internal var bypass by mutableStateOf(false)
        private set
    internal var volume by mutableStateOf(0.75f)
        private set

    private val focus by lazy {
        AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
            .setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA)
                .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC).build())
            .setWillPauseWhenDucked(true)
            .setOnAudioFocusChangeListener({ if (it < 0) pause() }, Handler(mainLooper))
            .build()
    }
    private val unplug = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) = pause()
    }

    override fun onCreate() {
        super.onCreate()
        options = readOptions()
        thread.start()
        worker = Handler(thread.looper)
        refreshLanguage()
        session = MediaSession(this, getString(R.string.app_name)).apply {
            setPlaybackState(PlaybackState.Builder().setActions(controls)
                .setState(PlaybackState.STATE_STOPPED, 0, 0f).build())
            setCallback(object : MediaSession.Callback() {
                override fun onPlay() {
                    if (current != null) play() else car?.play(session)
                }
                override fun onPlayFromMediaId(mediaId: String, extras: Bundle?) { car?.play(session, id = mediaId) }
                override fun onPlayFromSearch(query: String, extras: Bundle?) { car?.play(session, query = query) }
                override fun onPause() = pause()
                override fun onStop() = pause()
                override fun onSeekTo(pos: Long) = seek(pos / 1000.0)
                override fun onSkipToPrevious() = skip(-1)
                override fun onSkipToNext() = skip(1)
            })
        }
        ContextCompat.registerReceiver(this, unplug, IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY),
            ContextCompat.RECEIVER_NOT_EXPORTED)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            "previous" -> skip(-1)
            "next" -> skip(1)
            "pause" -> pause()
        }
        return START_NOT_STICKY
    }

    // System controls and both player views share this serial queue.
    private fun command(poll: Boolean = false, action: () -> Unit) {
        worker.post {
            if (closed || (poll && status?.playing != true)) return@post
            try {
                if (!poll) error = null
                action()
            } catch (e: Exception) {
                error = e.notice(R.string.playback_failed)
                worker.removeCallbacks(tick)
                if (player.isInitialized()) {
                    runCatching { audio.pause() }
                    status = runCatching { audio.status() }.getOrNull()
                }
                finishPlayback()
            } finally {
                loading = false
            }
        }
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        refreshLanguage()
    }

    internal fun refreshLanguage() {
        val name = localized().getString(R.string.playback)
        if (name == channelName) return
        channelName = name
        getSystemService(NotificationManager::class.java)!!.createNotificationChannel(
            NotificationChannel("music", name, NotificationManager.IMPORTANCE_LOW)
        )
        worker.post { if (!closed && status?.playing == true) notification() }
    }

    private fun notification() {
        val strings = localized()
        val immutable = PendingIntent.FLAG_IMMUTABLE
        val launch = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), immutable)
        fun action(id: String, icon: Int, name: String) = Notification.Action.Builder(
            android.graphics.drawable.Icon.createWithResource(this, icon), name,
            PendingIntent.getService(this, 0, Intent(this, PlayerService::class.java).setAction(id), immutable)
        ).build()
        val note = Notification.Builder(this, "music")
            .setSmallIcon(R.drawable.ic_deck)
            .setContentTitle(tags?.title ?: strings.getString(R.string.app_name))
            .setContentText(tags?.artist)
            .setContentIntent(launch)
            .setOnlyAlertOnce(true)
            .setOngoing(true)
            .setStyle(Notification.MediaStyle().setMediaSession(session.sessionToken)
                .setShowActionsInCompactView(0, 1, 2))
            .addAction(action("previous", android.R.drawable.ic_media_previous, strings.getString(R.string.previous)))
            .addAction(action("pause", android.R.drawable.ic_media_pause, strings.getString(R.string.pause)))
            .addAction(action("next", android.R.drawable.ic_media_next, strings.getString(R.string.next)))
            .build()
        startForeground(1, note)
    }

    private fun requestPlayback() {
        startForegroundService(Intent(this, PlayerService::class.java))
        notification()
        if (manager.requestAudioFocus(focus) != AudioManager.AUDIOFOCUS_REQUEST_GRANTED) {
            throw PlayerFailure(R.string.audio_unavailable)
        }
        session.isActive = true
    }

    private fun finishPlayback() {
        manager.abandonAudioFocusRequest(focus)
        session.isActive = false
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    // Mark the list before queueing. A search started while the worker is busy may drop its tracks.
    internal fun choose(uris: List<Uri>) {
        if (closed || uris.isEmpty()) return
        val marked = runCatching { if (shelf.isInitialized()) library.setCatalogQueue(false) }
        command {
            marked.getOrThrow()
            chosen = uris.toSet()
            queue = uris.map { uri -> MusicTrack("", "", uri.toString(), "", "", "", null) }
            load(0)
        }
    }
    internal fun chooseTracks(tracks: List<MusicTrack>, index: Int, fromCatalog: Boolean = false) {
        if (closed || index !in tracks.indices) return
        val marked = runCatching { library.setCatalogQueue(fromCatalog) }
        command {
            marked.getOrThrow()
            queue = tracks
            load(index)
        }
    }

    internal fun completeLogin(callback: String) {
        network.launch {
            authorization = try {
                val login = library.finishLogin(callback)
                Credentials(this@PlayerService).save(login.service, login.token)
                Notice.Local(R.string.service_connected, login.service)
            } catch (_: Exception) { Notice.Local(R.string.login_failed) }
        }
    }

    internal suspend fun disconnect(provider: String? = null) = withContext(worker.asCoroutineDispatcher()) {
        if (provider == null) authorization = null
        val playing = current?.provider.orEmpty()
        if (playing.isNotEmpty() && (provider == null || library.sourceMatches(provider, playing))) {
            worker.removeCallbacks(tick)
            audio.stop()
            tags = null
            current = null
            status = null
            queue = emptyList()
            chapters = emptyList()
            hasPrevious = false
            hasNext = false
            finishPlayback()
        }
        if (provider == null) library.disconnect() else library.disconnectSource(provider)
    }

    /** Change favorites or downloads, even if the view closes meanwhile. */
    internal fun change(action: MusicLibrary.() -> Unit) {
        notice = null
        network.launch {
            try { library.action() }
            catch (e: Exception) { notice = e.notice(R.string.operation_failed) }
            markRevision++
            watchDownloads()
        }
    }

    @Synchronized
    internal fun watchDownloads() {
        watching?.cancel()
        watching = network.launch {
            do {
                val next = runCatching { library.downloadStatus() }.getOrNull() ?: return@launch
                if (next.tracks != downloads.tracks) markRevision++
                downloads = next
                delay(1000)
            } while (next.waiting > 0u)
        }
    }

    internal fun configure(next: Options) {
        options = next
        saveOptions(next)
        worker.post {
            if (closed || !player.isInitialized()) return@post
            runCatching {
                audio.setReporting(next.report)
                audio.setLoudness(next.loudness)
            }
            if (status?.playing == true) extend()
        }
    }

    // Ask while the last track plays, so that the next one can follow at once.
    private fun extend() {
        val tracks = queue
        val last = current ?: return
        if (!options.endless || position != tracks.lastIndex || last.provider.isEmpty() || last.live) return
        network.launch {
            val further = runCatching { library.further(last, tracks) }.getOrNull().orEmpty()
            if (further.isEmpty()) return@launch
            worker.post {
                if (closed || !options.endless || queue !== tracks || error != null) return@post
                queue = tracks + further
                command {
                    hasNext = position < queue.lastIndex
                    if (status?.finished == true && hasNext) load(position + 1) else update()
                }
            }
        }
    }

    internal fun rememberFile(track: MusicTrack) {
        if (track.path.isEmpty()) return
        val uri = Uri.parse(track.path)
        require(uri.scheme == "content" && uri.query == null && uri.fragment == null)
        contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION)
    }

    internal fun skip(delta: Int) = command {
        val index = position + delta
        if (index in queue.indices) load(index)
    }

    internal fun select(snapshot: List<MusicTrack>, index: Int) = command {
        if (queue === snapshot && index in queue.indices) load(index)
    }

    private fun load(index: Int) {
        loading = true
        saveProgress()
        worker.removeCallbacks(tick)
        audio.stop()
        opened?.close()
        opened = null
        position = index
        hasPrevious = index > 0
        hasNext = index < queue.lastIndex
        status = null
        spectrum = emptyList()
        tags = null
        requestPlayback()
        current = null
        chapters = emptyList()
        val item = queue[index]
        audio.setVolume(volume)
        if (item.provider.isNotEmpty()) {
            val book = runCatching { library.book(item) }.getOrNull()
            chapters = book?.chapters.orEmpty()
            val metered = getSystemService(ConnectivityManager::class.java)!!.isActiveNetworkMetered
            audio.openStream(library, item, book?.resume ?: 0.0, options.limit(metered))
            tags = Tags(item.title, item.artist, item.album, item.provider.substringBefore('-'))
            current = item
            network.launch {
                // Lists of saved tracks do not know the favorites.
                if (runCatching { library.favorite(item) }.isSuccess) markRevision++
            }
            network.launch {
                val image = runCatching { artwork(library.cover(item)) }.getOrNull() ?: return@launch
                worker.post {
                    if (!closed && current == item) {
                        tags = tags?.copy(cover = image)
                        publish()
                    }
                }
            }
        } else {
            val uri = Uri.parse(item.path)
            if (uri !in chosen && contentResolver.persistedUriPermissions.none { it.uri == uri && it.isReadPermission }) {
                throw PlayerFailure(R.string.file_permission)
            }
            val track = Track.open(this, uri)
            try {
                check(!closed)
                audio.open(track.path)
                val info = runCatching { track.tags(localized(), uri) }
                    .getOrElse { Tags(localized().getString(R.string.unknown_track)) }
                opened = track
                tags = info
                current = item.copy(title = info.title, artist = info.artist, album = info.album,
                    duration = audio.status().durationSeconds?.toUInt())
            } catch (e: Exception) {
                track.close()
                throw e
            }
        }
        update()
        publish()
        extend()
    }

    private fun publish() {
        val metadata = MediaMetadata.Builder()
            .putString(MediaMetadata.METADATA_KEY_TITLE, tags?.title)
            .putString(MediaMetadata.METADATA_KEY_ARTIST, tags?.artist)
            .putString(MediaMetadata.METADATA_KEY_ALBUM, tags?.album)
        status?.durationSeconds?.let { metadata.putLong(MediaMetadata.METADATA_KEY_DURATION, (it * 1000).toLong()) }
        tags?.cover?.let { cover ->
            val ratio = 256f / maxOf(cover.width, cover.height)
            val art = if (ratio >= 1) cover else Bitmap.createScaledBitmap(
                cover, (cover.width * ratio).toInt().coerceAtLeast(1),
                (cover.height * ratio).toInt().coerceAtLeast(1), true
            )
            metadata.putBitmap(MediaMetadata.METADATA_KEY_ART, art)
        }
        session.setMetadata(metadata.build())
        if (status?.playing == true) notification()
    }

    private fun saveProgress() {
        val item = current ?: return
        if (!item.provider.startsWith("Audiobookshelf-")) return
        val progress = audio.bookProgress() ?: return
        network.launch {
            runCatching { progress.use { it.save() } }
                .onFailure { error = Notice.Local(R.string.progress_failed) }
        }
    }

    private val tick: Runnable = Runnable { command(poll = true) { update(poll = true) } }

    private fun update(poll: Boolean = false) {
        worker.removeCallbacks(tick)
        val starting = status == null
        val current = audio.status()
        status = current
        current.liveTitle?.takeIf { it != tags?.title }?.let { title ->
            tags = tags?.copy(title = title, artist = this.current?.title.orEmpty())
            publish()
        }
        if (current.playing && analyzing) {
            audio.spectrum().takeIf { it.isNotEmpty() }?.let { spectrum = it }
        } else spectrum = emptyList()
        if (current.interrupted) error = Notice.Local(R.string.stream_interrupted)
        else if (current.deviceFailed) error = Notice.Local(R.string.output_interrupted)
        else if ((poll || starting) && current.finished && hasNext) {
            if (poll) return load(position + 1)
            // A short file can finish during metadata extraction. Avoid recursive loads.
            return command { if (status === current) load(position + 1) }
        }
        if (!poll || !current.playing) {
            val actions = controls or
                (if (hasNext) PlaybackState.ACTION_SKIP_TO_NEXT else 0L) or
                (if (hasPrevious) PlaybackState.ACTION_SKIP_TO_PREVIOUS else 0L) or
                (if (current.durationSeconds != null) PlaybackState.ACTION_SEEK_TO else 0L)
            session.setPlaybackState(PlaybackState.Builder().setActions(actions).setState(
                if (current.playing) PlaybackState.STATE_PLAYING else PlaybackState.STATE_PAUSED,
                (current.positionSeconds * 1000).toLong(), if (current.playing) 1f else 0f
            ).build())
        }
        if (current.playing) {
            val delay = refreshMs
            if (delay > 0) worker.postDelayed(tick, delay)
        } else {
            saveProgress()
            finishPlayback()
        }
    }

    internal fun play() = command {
        if (current != null) {
            requestPlayback()
            audio.play()
            update()
        }
    }

    internal fun pause() = command {
        if (current != null) {
            audio.pause()
            update()
        }
    }

    internal fun seek(seconds: Double) = command {
        audio.seek(seconds)
        update()
    }

    internal fun volume(value: Float) = command {
        audio.setVolume(value)
        volume = value
    }

    internal fun equalizer(index: Int, gain: Float) = command {
        if (index < 0) preamp = gain else bands = bands.toMutableList().apply { set(index, gain) }
        applyEq()
    }

    internal fun bypass(value: Boolean) = command { bypass = value; applyEq() }
    internal fun reset() = command {
        bands = List(10) { 0f }
        preamp = 0f
        applyEq()
    }

    private fun applyEq() {
        if (bypass) audio.setEq(List(10) { 0f }, 0f) else audio.setEq(bands, preamp)
    }

    override fun onDestroy() {
        closed = true
        unregisterReceiver(unplug)
        network.cancel()
        worker.removeCallbacksAndMessages(null)
        worker.post {
            if (player.isInitialized()) audio.close()
            if (shelf.isInitialized()) library.close()
            opened?.close()
            session.release()
            manager.abandonAudioFocusRequest(focus)
            thread.quitSafely()
        }
        super.onDestroy()
    }
}
