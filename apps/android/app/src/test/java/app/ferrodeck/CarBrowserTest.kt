package app.ferrodeck

import org.junit.Assert.*
import org.junit.Test
import uniffi.ferrodeck_ffi.MusicTrack
import uniffi.ferrodeck_ffi.SavedList

class CarBrowserTest {
    private val first = MusicTrack("Plex-a", "7", "", "One", "Artist", "Album", null)
    private val second = MusicTrack("Emby-b", "7", "", "Two", "Band", "B", null)
    private val files = listOf(MusicTrack("", "", "content://private/file", "", "", "", null))
    private val favorites = listOf(SavedList("Favorites", listOf(first, second)))

    @Test
    fun requireMatchingPackageUidAndProductionCertificate() {
        val name = "com.google.android.projection.gearhead"
        val owner = arrayOf(name)
        assertFalse(carHost(name, 100, null) { true })
        assertFalse(carHost(name, 100, arrayOf("other")) { true })
        assertFalse(carHost("other", 100, arrayOf("other")) { true })
        assertFalse(carHost(name, 100, owner) { false })
        val keys = mutableListOf<ByteArray>()
        assertTrue(carHost(name, 100, owner) { keys.add(it); keys.size == 2 })
        assertTrue(keys.all { it.size == 32 })
        assertFalse(keys.first().contentEquals(keys.last()))
    }

    @Test
    fun browseOpaqueEntriesAndRejectReplacedOrInvalidSelections() {
        val catalog = CarCatalog(files, favorites)
        val local = catalog.children("queue", "Unknown", "More").single()
        assertFalse(local.toString().contains("private"))
        assertTrue(catalog.select(local.id)!!.queued)
        val folder = catalog.children("lists", "", "").single()
        assertFalse(folder.playable)
        val entry = catalog.children(folder.id, "", "")[1]
        assertTrue(entry.playable)
        val choice = catalog.select(entry.id)!!
        assertEquals(second, choice.tracks[choice.index])
        assertFalse(choice.queued)
        catalog.replaceQueue(choice.tracks)
        assertNull(catalog.select(local.id))
        assertEquals(choice, catalog.select(entry.id))
        assertTrue(catalog.select(catalog.children("queue", "", "")[1].id)!!.queued)
        assertNull(CarCatalog(files, favorites).select(entry.id))
        assertNull(catalog.select(folder.id))
        assertNull(catalog.select("${folder.id}:-1"))
        assertNull(catalog.select("${folder.id}:2"))
        assertTrue(catalog.children("queue/-1", "", "").isEmpty())
        assertTrue(catalog.children("queue/2147483647", "", "").isEmpty())
    }

    @Test
    fun pageWithoutSkippingAndLimitVoiceSearchToVisibleSources() {
        val queue = List(48) { first } + second
        val catalog = CarCatalog(queue, favorites)
        val page = catalog.children("queue", "", "More")
        assertEquals(48, page.count { it.playable })
        val last = catalog.children(page.last().id, "", "").single()
        assertEquals(48, catalog.select(last.id)?.index)
        assertEquals(48, catalog.search(" band ")?.index)
        assertFalse(catalog.search("favorites")!!.queued)
        assertEquals(0, catalog.search("")?.index)
        assertNull(catalog.search("Plex-a"))
        assertNull(catalog.search("content://private/file"))
    }
}
