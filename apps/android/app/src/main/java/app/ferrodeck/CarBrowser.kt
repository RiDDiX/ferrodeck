package app.ferrodeck

import android.content.ComponentName
import android.content.Intent
import android.content.ServiceConnection
import android.content.pm.PackageManager
import android.media.MediaDescription
import android.media.browse.MediaBrowser.MediaItem
import android.media.session.MediaSession
import android.os.Build
import android.os.Bundle
import android.os.IBinder
import android.service.media.MediaBrowserService
import androidx.compose.runtime.snapshotFlow
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.collectLatest
import uniffi.ferrodeck_ffi.MusicTrack
import uniffi.ferrodeck_ffi.SavedList
import java.util.UUID

// Production signing certificates from android/uamp's allowed_media_browser_callers.xml.
internal fun carHost(name: String, uid: Int, packages: Array<String>?, signed: (ByteArray) -> Boolean): Boolean {
    if (uid < 0 || packages == null || name !in packages) return false
    val keys = when (name) {
        "com.google.android.projection.gearhead" -> listOf(
            "fdb00c43dbde8b51cb312aa81d3b5fa17713adb94b28f598d77f8eb89daceedf",
            "1ca8dcc0bed3cbd872d2cb791200c0292ca9975768a82d676b8b424fb65b5295"
        )
        "com.google.android.googlequicksearchbox" -> listOf(
            "f0fd6c5b410f25cb25c3b53346c8972fae30f8ee7411df910480ad6b2d60db83"
        )
        else -> return false
    }
    return keys.any { key -> signed(ByteArray(32) { key.substring(it * 2, it * 2 + 2).toInt(16).toByte() }) }
}

internal class CarCatalog(private var queue: List<MusicTrack>, private val lists: List<SavedList>) {
    data class Row(val id: String, val title: String, val artist: String = "", val playable: Boolean = false)
    data class Choice(val tracks: List<MusicTrack>, val index: Int, val queued: Boolean)

    // Opaque per-snapshot IDs prevent stale taps from playing a different entry.
    private val prefix = UUID.randomUUID().toString()
    private var queueKey = UUID.randomUUID().toString()

    fun replaceQueue(next: List<MusicTrack>) {
        queue = next
        queueKey = UUID.randomUUID().toString()
    }

    fun children(parent: String, unknown: String, more: String): List<Row> {
        val group = parent.substringBefore('/')
        if (group != "lists" && group != "queue" && !group.startsWith("$prefix:")) return emptyList()
        val tracks = when (group) {
            "lists" -> null
            "queue" -> queue
            else -> lists.getOrNull(group.substringAfter(':').toIntOrNull() ?: return emptyList())?.tracks
                ?: return emptyList()
        }
        val start = parent.substringAfter('/', "0").toIntOrNull() ?: return emptyList()
        val count = tracks?.size ?: lists.size
        if (start !in 0 until count) return emptyList()
        val end = start + minOf(48, count - start)
        return buildList {
            for (i in start until end) {
                if (tracks == null) add(Row("$prefix:$i", lists[i].name))
                else {
                    val track = tracks[i]
                    val id = if (group == "queue") "$queueKey:q" else group
                    add(Row("$id:$i", track.title.ifBlank { "${i + 1}. $unknown" }, track.artist, true))
                }
            }
            if (end < count) add(Row("$group/$end", more))
        }
    }

    fun select(id: String): Choice? {
        val parts = id.split(':', limit = 3)
        if (parts.size != 3) return null
        val queued = parts[1] == "q"
        if (parts[0] != (if (queued) queueKey else prefix)) return null
        val tracks = if (queued) queue else lists.getOrNull(parts[1].toIntOrNull() ?: return null)?.tracks ?: return null
        val index = parts[2].toIntOrNull() ?: return null
        return if (index in tracks.indices) Choice(tracks, index, queued) else null
    }

    fun search(query: String): Choice? {
        val term = query.trim()
        if (term.isNotEmpty()) lists.firstOrNull { it.tracks.isNotEmpty() && it.name.equals(term, true) }
            ?.let { return Choice(it.tracks, 0, false) }
        fun find(tracks: List<MusicTrack>, queued: Boolean): Choice? {
            val index = tracks.indexOfFirst {
                it.title.contains(term, true) || it.artist.contains(term, true) || it.album.contains(term, true)
            }
            return if (index < 0) null else Choice(tracks, index, queued)
        }
        return find(queue, true) ?: lists.firstNotNullOfOrNull { find(it.tracks, false) }
    }
}

class CarBrowser : MediaBrowserService(), ServiceConnection {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var bound = false
    private var player: PlayerService? = null
    private var catalog: CarCatalog? = null
    private var revision = -1

    private fun allowed(name: String, uid: Int) = Build.VERSION.SDK_INT >= 28 &&
        carHost(name, uid, packageManager.getPackagesForUid(uid)) {
            packageManager.hasSigningCertificate(name, it, PackageManager.CERT_INPUT_SHA256)
        }

    override fun onGetRoot(name: String, uid: Int, hints: Bundle?): BrowserRoot? {
        if (!allowed(name, uid)) return null
        if (!bound) bound = bindService(Intent(this, PlayerService::class.java), this, BIND_AUTO_CREATE)
        return if (bound) BrowserRoot("root", null) else null
    }

    override fun onServiceConnected(name: ComponentName, binder: IBinder) {
        val service = (binder as PlayerService.LocalBinder).service
        player = service
        service.car = this
        scope.launch {
            snapshotFlow { service.playlistRevision }.collectLatest { version ->
                val lists = try { service.libraryRequest { lists() } }
                catch (e: CancellationException) { throw e }
                catch (_: Exception) { emptyList() }
                revision = version
                catalog = CarCatalog(service.queue, lists)
                if (sessionToken == null) sessionToken = service.mediaToken
                notifyChildrenChanged("lists")
                notifyChildrenChanged("queue")
            }
        }
    }

    override fun onServiceDisconnected(name: ComponentName) { player = null }

    // The car can change the queue without a phone UI observing Compose snapshots.
    internal fun queueChanged(tracks: List<MusicTrack>) {
        scope.launch {
            catalog?.replaceQueue(tracks)
            notifyChildrenChanged("queue")
        }
    }

    override fun onLoadChildren(parentId: String, result: Result<MutableList<MediaItem>>) {
        val strings = localized()
        val rows = if (parentId == "root") listOf(
            CarCatalog.Row("lists", strings.getString(R.string.playlists)),
            CarCatalog.Row("queue", strings.getString(R.string.queue))
        ) else catalog?.children(parentId, strings.getString(R.string.unknown_track),
            strings.getString(R.string.next_page)).orEmpty()
        result.sendResult(rows.mapTo(ArrayList()) { row ->
            val description = MediaDescription.Builder().setMediaId(row.id)
                .setTitle(row.title.take(256)).setSubtitle(row.artist.take(256)).build()
            MediaItem(description, if (row.playable) MediaItem.FLAG_PLAYABLE else MediaItem.FLAG_BROWSABLE)
        })
    }

    internal fun play(session: MediaSession, id: String? = null, query: String = "") {
        if (Build.VERSION.SDK_INT < 28) return
        val caller = session.currentControllerInfo
        if (!allowed(caller.packageName, caller.uid)) return
        val service = player ?: return
        val items = catalog ?: return
        if (revision != service.playlistRevision) return
        val choice = if (id != null) items.select(id) else items.search(query)
        if (choice == null) return
        if (choice.queued) service.select(choice.tracks, choice.index)
        else service.chooseTracks(choice.tracks, choice.index)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        stopSelf(startId)
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        scope.cancel()
        player?.car = null
        if (bound) unbindService(this)
        super.onDestroy()
    }
}
