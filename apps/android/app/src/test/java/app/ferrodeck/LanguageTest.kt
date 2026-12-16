package app.ferrodeck

import org.junit.Assert.*
import org.junit.Test
import org.w3c.dom.Element
import uniffi.ferrodeck_ffi.PlaybackException
import java.io.File
import java.util.Locale
import javax.xml.parsers.DocumentBuilderFactory

class LanguageTest {
    private fun elements(path: String, tag: String): List<Element> {
        val xml = DocumentBuilderFactory.newInstance().newDocumentBuilder().parse(File("src/main/res/$path.xml"))
        val nodes = xml.getElementsByTagName(tag)
        return List(nodes.length) { nodes.item(it) as Element }
    }

    private fun strings(suffix: String) = elements("values$suffix/strings", "string")
        .filter { it.getAttribute("translatable") != "false" }
        .associate { it.getAttribute("name") to it.textContent }

    @Test
    fun nativeLanguagesMatchTheDefaultAndLocalizedResources() {
        val locales = elements("xml/locales_config", "locale").map { it.getAttribute("android:name") }
        assertEquals(listOf("en", "de", "ru"), locales)
        val english = strings("")
        val arguments = Regex("""%\d+\$(?:\.\d+)?[dfs]""")
        fun formats(text: String) = arguments.findAll(text).map { it.value }.sorted().toList()
        val action = mapOf("en" to "Choose music", "de" to "Musik auswählen", "ru" to "Выбрать музыку")
        for (locale in locales) {
            val translated = if (locale == "en") english else strings("-$locale")
            assertEquals(english.keys, translated.keys)
            assertEquals(action[locale], translated["choose_music"])
            for ((key, text) in translated) {
                assertTrue("$locale $key", text.isNotBlank())
                assertEquals("$locale $key", formats(english.getValue(key)), formats(text))
            }
        }
    }

    @Test
    fun regionalLanguagesAndUnsupportedSystemDefaults() {
        assertEquals("en", languageOf(Locale.CANADA))
        assertEquals("de", languageOf(Locale.forLanguageTag("de-AT")))
        assertEquals("ru", languageOf(Locale.forLanguageTag("ru-KZ")))
        assertEquals("en", languageOf(Locale.JAPAN))
        assertEquals("en", languageOf(Locale.ROOT))
    }

    @Test
    fun onlyCoreAudioMessagesGoThroughTheTranslator() {
        val fallback = R.string.playback_failed
        assertEquals(Notice.Core("reason"), PlaybackException.Audio("reason").notice(fallback))
        assertEquals(Notice.Local(fallback), PlaybackException.InvalidValue("field").notice(fallback))
        assertEquals(Notice.Local(fallback), PlaybackException.Unavailable().notice(fallback))
        assertEquals(Notice.Local(R.string.file_unavailable), PlayerFailure(R.string.file_unavailable).notice(fallback))
    }
}
