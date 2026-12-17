package app.ferrodeck

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import org.junit.Assert.*
import org.junit.Test
import uniffi.ferrodeck_ffi.MediaLibrary
import uniffi.ferrodeck_ffi.MusicTrack
import uniffi.ferrodeck_ffi.TrackPage
import kotlin.coroutines.Continuation
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException
import kotlin.coroutines.suspendCoroutine

class LibraryBrowserTest {
    private val scope = CoroutineScope(Dispatchers.Unconfined)
    private val music = MediaLibrary(provider = "account-A", service = "Jellyfin", id = "1", name = "Music")
    private val jazz = MediaLibrary(provider = "account-B", service = "Plex", id = "1", name = "Jazz")
    private val first = MusicTrack(music.provider, "1", "", "One", "Artist", "Album", null)
    private val second = MusicTrack(jazz.provider, "1", "", "Two", "Artist", "Album", null)

    @Test
    fun overviewUsesCachedLibrariesAndKeepsThemOnRefreshFailure() {
        var online = false
        val browser = LibraryBrowser(scope, { force ->
            if (!force) listOf(music) else {
                check(online)
                listOf(music, jazz)
            }
        }) { _, _, _ -> error("Opening the overview must not fetch tracks") }
        browser.refresh(false)
        assertEquals(listOf(music), browser.libraries)
        browser.refresh(true)
        assertEquals(listOf(music), browser.libraries)
        assertNotNull(browser.error)
        online = true
        browser.refresh(true)
        assertEquals(listOf(music, jazz), browser.libraries)
        assertNull(browser.error)
        assertNull(browser.results)
    }

    @Test
    fun searchAppendsPagesAndKeepsThePlayingQueueWhenSwitchingLibraries() {
        val calls = mutableListOf<Triple<MediaLibrary?, String, Boolean>>()
        val browser = LibraryBrowser(scope, { listOf(music, jazz) }) { library, query, more ->
            calls += Triple(library, query, more)
            if (more || library == jazz) TrackPage(listOf(second), false) else TrackPage(listOf(first), true)
        }
        browser.search(null, "  Ночь  ")
        browser.more()
        browser.more()
        val playing = browser.results!!.tracks
        browser.search(jazz, "")
        assertEquals(listOf(Triple(null, "Ночь", false), Triple(null, "Ночь", true), Triple(jazz, "", false)), calls)
        assertEquals(listOf(first, second), playing)
        assertEquals(listOf(second), browser.results!!.tracks)
        assertEquals(jazz, browser.results!!.selection)
        assertFalse(browser.results!!.hasMore)
    }

    @Test
    fun onlyOneNextPageMayRunAndFailureLeavesItRetryable() {
        lateinit var pending: Continuation<TrackPage>
        var requests = 0
        val browser = LibraryBrowser(scope, { listOf(music) }) { _, _, more ->
            if (more) {
                requests++
                suspendCoroutine { pending = it }
            } else TrackPage(listOf(first), true)
        }
        browser.search(music, "Artist")
        browser.more()
        browser.more()
        assertEquals(1, requests)
        pending.resumeWithException(IllegalStateException())
        assertFalse(browser.loading)
        assertNotNull(browser.error)
        assertEquals(listOf(first), browser.results!!.tracks)
        browser.more()
        pending.resume(TrackPage(listOf(second), false))
        assertEquals(2, requests)
        assertNull(browser.error)
        assertEquals(listOf(first, second), browser.results!!.tracks)
    }

    @Test
    fun latePagesAndErrorsCannotReplaceNewerResultsOrReopenTheOverview() {
        lateinit var pending: Continuation<TrackPage>
        val browser = LibraryBrowser(scope, { listOf(music, jazz) }) { library, _, _ ->
            if (library == jazz) TrackPage(listOf(second), false) else suspendCoroutine { pending = it }
        }
        browser.search(music, "old")
        browser.search(jazz, "new")
        pending.resume(TrackPage(listOf(first), true))
        assertEquals(LibraryResults(jazz, "new", listOf(second)), browser.results)
        browser.search(null, "old")
        browser.overview()
        pending.resumeWithException(IllegalStateException())
        assertNull(browser.results)
        assertNull(browser.error)
        assertFalse(browser.loading)
    }
}
