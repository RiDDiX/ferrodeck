# Translating FerroDeck

FerroDeck follows the system language and uses English when a translation is missing. The first release languages are English, German and Russian. A pull request can fix a single label or contribute a new language.

## Edit a translation

Find the English text in the source files below. Edit the corresponding translation in UTF-8. Leave identifiers, service names, URLs and file extensions intact. Use short labels that fit the compact player. Translate accessibility labels and permission prompts with the same care as visible controls.

| Component | English source | German | Russian |
| --- | --- | --- | --- |
| Desktop and shared Rust messages | English keys in each JSON file | [de.json](crates/core/i18n/de.json) | [ru.json](crates/core/i18n/ru.json) |
| Android | [strings.xml](apps/android/app/src/main/res/values/strings.xml) | [values-de](apps/android/app/src/main/res/values-de/strings.xml) | [values-ru](apps/android/app/src/main/res/values-ru/strings.xml) |
| iOS and iPadOS | [en.lproj](apps/ios/en.lproj) | [de.lproj](apps/ios/de.lproj) | [ru.lproj](apps/ios/ru.lproj) |
| Windows installer | [windows.nsi](scripts/windows.nsi) | `LANG_GERMAN` | `LANG_RUSSIAN` |

- In JSON, edit only the value to the right of each English key. Keep `%1`, `%2` and line breaks such as `\n`. The English source text in Rust and Slint is also the lookup key.
- On Android, preserve names and format arguments such as `%1$s` and `%2$.2f`. Omit entries marked `translatable="false"`.
- On Apple devices, translate both `Localizable.strings` and `InfoPlist.strings`. Keep one entry per line and preserve `%@` and numbered arguments such as `%1$@`.
- In the installer, preserve variables such as `${CPU}`, `$0` and the line breaks.

Numbered arguments can move to match the grammar of the target language. Keep every argument and its type.

## Check the changes

From the repository root, run the following command with Python 3.10 or later. No platform SDK is required.

```sh
python3 scripts/check-translations.py
```

The check compares keys and placeholders, rejects empty and duplicate entries and checks literal Slint lookups. The [build instructions](README.md#run-from-source) cover the desktop and [mobile apps](README.md#mobile-apps). When possible, switch languages and try the affected screen with a small window or large text.

## Submit a pull request

Open a pull request against the branch containing the translation files. Write the description in English. Mention the language, affected screen and what you checked. For layout changes, include a screenshot with sample data. Leave out personal paths, server addresses and sign-in codes.

For a new language, copy the files for an existing locale into files for the new language code. Include the language name as native speakers write it. A translation-only pull request is welcome. Identify any missing platforms in the description so maintainers can complete registration before enabling the language.

### Maintainer checklist for a new language

1. Register the catalog and locale matching in [the Rust core](crates/core/src/i18n.rs). Keep the order of the desktop [language codes](apps/desktop/src/i18n.rs) and [menu](apps/desktop/src/main.slint) in sync.
2. Register the Android locale in [locales_config.xml](apps/android/app/src/main/res/xml/locales_config.xml), add its native name in the default resources and update [the language menu](apps/android/app/src/main/java/app/ferrodeck/Language.kt).
3. Add both Apple string tables to the existing localization groups in [Xcode](apps/ios/FerroDeck.xcodeproj). Update the language hint and check the app settings on iPhone and iPad.
4. Register the language in NSIS and translate its installer and uninstaller messages. Extend the [catalog check](scripts/check-translations.py) and the [Android](apps/android/app/src/test/java/app/ferrodeck/LanguageTest.kt) and [Apple](apps/ios/Tests/main.swift) language tests.
