package app.ferrodeck

import android.app.LocaleManager
import android.content.Context
import android.content.res.Configuration
import android.os.Build
import android.os.LocaleList
import androidx.activity.compose.LocalActivity
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Box
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.core.content.edit
import uniffi.ferrodeck_ffi.PlaybackException
import uniffi.ferrodeck_ffi.translateMessage
import java.util.Locale

internal fun languageOf(locale: Locale): String = when (locale.language) {
    "de", "ru" -> locale.language
    else -> "en"
}

internal val Context.settings get() = getSharedPreferences("settings", Context.MODE_PRIVATE)

internal fun Context.localized(): Context {
    val current = resources.configuration.locales[0]
    val choice = if (Build.VERSION.SDK_INT < 33) settings.getString("language", null) else null
    val language = choice ?: languageOf(current)
    if (language == current.language) return this
    return createConfigurationContext(Configuration(resources.configuration).apply {
        setLocale(Locale.forLanguageTag(language))
    })
}

@Composable
internal fun LanguageMenu() {
    val activity = LocalActivity.current ?: return
    val language = languageOf(LocalConfiguration.current.locales[0])
    val description = stringResource(R.string.language)
    var expanded by remember { mutableStateOf(false) }
    Box {
        IconButton({ expanded = true }, Modifier.semantics { contentDescription = description }) {
            Text(language.uppercase(), color = MaterialTheme.colorScheme.primary)
        }
        DropdownMenu(expanded, { expanded = false }) {
            val selected = if (Build.VERSION.SDK_INT >= 33) {
                activity.getSystemService(LocaleManager::class.java)!!.applicationLocales.toLanguageTags()
            } else activity.settings.getString("language", null).orEmpty()
            for ((code, label) in listOf("" to R.string.system_language, "en" to R.string.language_en,
                "de" to R.string.language_de, "ru" to R.string.language_ru)) {
                DropdownMenuItem(text = { Text(stringResource(label)) },
                    leadingIcon = { RadioButton(code == selected, onClick = null) },
                    onClick = {
                        expanded = false
                        if (selected != code) {
                            if (Build.VERSION.SDK_INT >= 33) {
                                activity.getSystemService(LocaleManager::class.java)!!.applicationLocales =
                                    LocaleList.forLanguageTags(code)
                            } else {
                                activity.settings.edit { putString("language", code.ifEmpty { null }) }
                                activity.recreate()
                            }
                        }
                    })
            }
        }
    }
}

internal class PlayerFailure(@StringRes val id: Int) : Exception()

internal sealed interface Notice {
    data class Local(@StringRes val id: Int, val argument: String? = null) : Notice
    data class Core(val reason: String) : Notice
}

internal fun Exception.notice(@StringRes fallback: Int): Notice = when (this) {
    is PlayerFailure -> Notice.Local(id)
    is PlaybackException.Audio -> Notice.Core(reason)
    else -> Notice.Local(fallback)
}

@Composable
internal fun Notice.localized(): String = when (this) {
    is Notice.Local -> if (argument == null) stringResource(id) else stringResource(id, argument)
    is Notice.Core -> {
        val language = languageOf(LocalConfiguration.current.locales[0])
        remember(language, reason) { translateMessage(language, reason) }
    }
}
