package app.ferrodeck

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import org.junit.Assert.*
import org.junit.Test
import uniffi.ferrodeck_ffi.CatalogPage
import uniffi.ferrodeck_ffi.LibraryItem
import uniffi.ferrodeck_ffi.LibraryView
import uniffi.ferrodeck_ffi.MediaLibrary
import uniffi.ferrodeck_ffi.MusicTrack
import kotlin.coroutines.Continuation
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException
import kotlin.coroutines.suspendCoroutine

class LibraryBrowserTest {
    private val scope = CoroutineScope(Dispatchers.Unconfined)
    private val music = MediaLibrary(provider = "account-A", service = "Jellyfin", id = "1", name = "Music", isMusic = true)
    private val jazz = MediaLibrary(provider = "account-B", service = "Plex", id = "1", name = "Jazz", isMusic = true)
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
        }) { _, _ -> error("Opening the overview must not fetch tracks") }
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
        val browser = LibraryBrowser(scope, { listOf(music, jazz) }) { request, more ->
            calls += Triple(request.selection, request.query, more)
            if (more || request.selection == jazz) CatalogPage(emptyList(), listOf(second), false)
            else CatalogPage(emptyList(), listOf(first), true)
        }
        browser.search(null, "  Ночь  ")
        browser.more()
        browser.more()
        val playing = browser.results!!.tracks
        browser.open(LibraryResults(jazz, view = LibraryView.TRACKS))
        assertEquals(listOf(Triple(null, "Ночь", false), Triple(null, "Ночь", true), Triple(jazz, "", false)), calls)
        assertEquals(listOf(first, second), playing)
        assertEquals(listOf(second), browser.results!!.tracks)
        assertEquals(jazz, browser.results!!.selection)
        assertFalse(browser.results!!.hasMore)
    }

    @Test
    fun visibleResultsDoNotWaitForOtherServersAndLateBatchesAreDiscarded() {
        lateinit var pending: Continuation<CatalogPage>
        val browser = LibraryBrowser(scope, { listOf(music, jazz) }) { request, _ ->
            when {
                request.continuation == 7uL -> suspendCoroutine { pending = it }
                request.selection == jazz -> CatalogPage(emptyList(), listOf(second), false)
                else -> CatalogPage(emptyList(), listOf(first), true, 7uL)
            }
        }
        browser.search(null, "Track")
        assertEquals(listOf(first), browser.results!!.tracks)
        assertTrue(browser.loading)
        pending.resume(CatalogPage(emptyList(), listOf(second), false))
        assertEquals(listOf(first, second), browser.results!!.tracks)
        assertFalse(browser.loading)
        browser.search(null, "Track")
        browser.search(jazz, "Two")
        pending.resume(CatalogPage(emptyList(), listOf(first), false))
        assertEquals(listOf(second), browser.results!!.tracks)
    }

    @Test
    fun failedBatchStartsTheSearchAgain() {
        var online = false
        val browser = LibraryBrowser(scope, { listOf(music) }) { request, more ->
            if (request.continuation != null) error("offline")
            assertFalse(more)
            if (online) CatalogPage(emptyList(), listOf(first, second), false)
            else CatalogPage(emptyList(), listOf(first), true, 7uL)
        }
        browser.search(null, "Track")
        assertNotNull(browser.error)
        assertEquals(listOf(first), browser.results!!.tracks)
        online = true
        browser.more()
        assertNull(browser.error)
        assertEquals(listOf(first, second), browser.results!!.tracks)
    }

    @Test
    fun onlyOneNextPageMayRunAndFailureLeavesItRetryable() {
        lateinit var pending: Continuation<CatalogPage>
        var requests = 0
        val browser = LibraryBrowser(scope, { listOf(music) }) { _, more ->
            if (more) {
                requests++
                suspendCoroutine { pending = it }
            } else CatalogPage(emptyList(), listOf(first), true)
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
        pending.resume(CatalogPage(emptyList(), listOf(second), false))
        assertEquals(2, requests)
        assertNull(browser.error)
        assertEquals(listOf(first, second), browser.results!!.tracks)
    }

    @Test
    fun latePagesAndErrorsCannotReplaceNewerResultsOrReopenTheOverview() {
        lateinit var pending: Continuation<CatalogPage>
        val browser = LibraryBrowser(scope, { listOf(music, jazz) }) { request, _ ->
            if (request.selection == jazz) CatalogPage(emptyList(), listOf(second), false)
            else suspendCoroutine { pending = it }
        }
        browser.search(music, "old")
        browser.search(jazz, "new")
        pending.resume(CatalogPage(emptyList(), listOf(first), true))
        assertEquals(LibraryResults(jazz, "new", tracks = listOf(second)), browser.results)
        browser.search(null, "old")
        browser.overview()
        pending.resumeWithException(IllegalStateException())
        assertNull(browser.results)
        assertNull(browser.error)
        assertFalse(browser.loading)
    }

    @Test
    fun artistSearchPagesAcrossLibrariesAndReturnsToTheOriginalQuery() {
        val firstArtist = LibraryItem("17", "Nord", "", null, 0u)
        val otherArtist = firstArtist.copy(libraryIndex = 1u)
        val album = LibraryItem("34", "Jazz", "Nord", "art", 1u)
        val browser = LibraryBrowser(scope, { listOf(music, jazz) }) { request, more ->
            when (request.view) {
                LibraryView.ARTISTS -> {
                    assertNull(request.selection)
                    assertEquals("Nord", request.query)
                    CatalogPage(listOf(if (more) otherArtist else firstArtist), emptyList(), !more)
                }
                LibraryView.ALBUMS -> {
                    assertEquals(jazz, request.selection)
                    assertEquals(otherArtist, request.parent)
                    assertTrue(request.query.isEmpty())
                    assertTrue(request.previous!!.items.isEmpty())
                    CatalogPage(listOf(album), emptyList(), false)
                }
                LibraryView.TRACKS -> {
                    assertEquals(jazz, request.selection)
                    assertEquals(album, request.parent)
                    CatalogPage(emptyList(), listOf(second), false)
                }
                else -> error("Unexpected view")
            }
        }
        browser.refresh(false)
        browser.search(null, " Nord ", LibraryView.ARTISTS)
        browser.more()
        val hits = browser.results!!.items
        assertEquals(listOf(music, jazz), hits.map(browser::source))
        browser.enter(hits.last())
        browser.enter(album)
        assertEquals(listOf(second), browser.results!!.tracks)
        browser.back()
        assertEquals(otherArtist, browser.results!!.parent)
        browser.back()
        assertEquals(LibraryResults(null, "Nord", LibraryView.ARTISTS, items = listOf(firstArtist), hasMore = true),
            browser.results)
    }

    @Test
    fun albumSearchRestoresSelectionAndBooksAndBlankQueriesKeepTheirDefaults() {
        val album = LibraryItem("34", "Jazz", "Nord", "art", 1u)
        val books = music.copy(name = "Books", isMusic = false)
        val browser = LibraryBrowser(scope, { listOf(books, jazz) }) { request, _ ->
            if (request.view == LibraryView.ALBUMS) CatalogPage(listOf(album), emptyList(), false)
            else CatalogPage(emptyList(), listOf(second), false)
        }
        browser.search(jazz, "Jazz", LibraryView.ALBUMS)
        browser.enter(album)
        assertEquals(album, browser.results!!.parent)
        browser.back()
        assertEquals(LibraryResults(jazz, "Jazz", LibraryView.ALBUMS, items = listOf(album)), browser.results)
        browser.search(books, "Book", LibraryView.ARTISTS)
        assertEquals(LibraryView.TRACKS, browser.results!!.view)
        browser.search(null, " ", LibraryView.ARTISTS)
        assertEquals(LibraryView.TRACKS, browser.results!!.view)
        browser.search(jazz, " ", LibraryView.ARTISTS)
        assertEquals(LibraryView.ALBUMS, browser.results!!.view)
    }

    @Test
    fun artistAlbumAndTrackNavigationKeepsTheSelectedPlexLibrary() {
        val artist = LibraryItem("17", "Nord", "", null, 1u)
        val album = LibraryItem("34", "Jazz", "Nord", "art", 1u)
        val other = album.copy(id = "35")
        val browser = LibraryBrowser(scope, { listOf(music, jazz) }) { request, more ->
            assertEquals(jazz, request.selection)
            when (request.view) {
                LibraryView.ARTISTS -> CatalogPage(listOf(artist), emptyList(), false)
                LibraryView.ALBUMS -> {
                    if (request.parent != null) assertEquals("17", request.parent.id)
                    CatalogPage(listOf(if (more) other else album), emptyList(), !more)
                }
                LibraryView.TRACKS -> {
                    assertEquals("35", request.parent!!.id)
                    CatalogPage(emptyList(), listOf(second), false)
                }
                else -> error("Unexpected view")
            }
        }
        browser.search(jazz, "")
        assertEquals(LibraryView.ALBUMS, browser.results!!.view)
        browser.open(LibraryResults(jazz, view = LibraryView.ARTISTS))
        browser.enter(artist)
        browser.more()
        assertEquals(listOf(album, other), browser.results!!.items)
        browser.enter(other)
        assertEquals(listOf(second), browser.results!!.tracks)
        browser.back()
        assertEquals(artist, browser.results!!.parent)
        browser.back()
        assertEquals(listOf(artist), browser.results!!.items)
        browser.back()
        assertNull(browser.results)
        assertEquals(LibraryView.TRACKS, LibraryResults(music.copy(name = "Books", isMusic = false)).view)
    }

    @Test
    fun genresOpenTheirAlbumsAndPlaylistsTheirTracks() {
        val entry = LibraryItem("5", "Jazz", "", null, 1u)
        val seen = mutableListOf<LibraryView>()
        val browser = LibraryBrowser(scope, { listOf(music, jazz) }) { request, _ ->
            seen += request.view
            val tracks = request.view in listOf(LibraryView.TRACKS, LibraryView.PLAYLIST, LibraryView.FAVORITES)
            CatalogPage(if (tracks) emptyList() else listOf(entry), if (tracks) listOf(second) else emptyList(), false)
        }
        browser.open(LibraryResults(jazz, view = LibraryView.GENRES))
        browser.enter(entry)
        browser.enter(entry)
        browser.back()
        assertEquals(LibraryView.GENRE, browser.results!!.view)
        browser.open(LibraryResults(jazz, view = LibraryView.PLAYLISTS))
        browser.enter(entry)
        browser.enter(entry)
        assertEquals(listOf(LibraryView.GENRES, LibraryView.GENRE, LibraryView.TRACKS, LibraryView.GENRE,
            LibraryView.PLAYLISTS, LibraryView.PLAYLIST), seen)
    }
}
