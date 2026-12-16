"""Check translation pull requests without platform SDKs."""

import json
import re
from pathlib import Path
from xml.etree import ElementTree

ROOT = Path(__file__).resolve().parents[1]
RES = ROOT / "apps/android/app/src/main/res"
LOCALES = {"de": "GERMAN", "ru": "RUSSIAN"}


def unique(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"Duplicate key {key!r}")
        result[key] = value
    return result


def compare(name, source, target, pattern):
    if not source or source.keys() != target.keys():
        raise ValueError(f"{name} missing {source.keys() - target.keys()}, unexpected {target.keys() - source.keys()}")
    for key, original in source.items():
        value = target[key]
        if not isinstance(value, str) or not value.strip():
            raise ValueError(f"{name} empty translation for {key!r}")
        if sorted(re.findall(pattern, original)) != sorted(re.findall(pattern, value)):
            raise ValueError(f"{name} changed placeholders for {key!r}")
    print(f"{name} OK ({len(source)} strings)")


def android(folder):
    tree = ElementTree.parse(RES / folder / "strings.xml")
    return unique((s.attrib["name"], s.text) for s in tree.findall("string")
                  if s.get("translatable") != "false")


def ios(locale, table):
    path = ROOT / "apps/ios" / f"{locale}.lproj" / f"{table}.strings"
    pairs = []
    for line in path.read_text(encoding="utf-8").splitlines():
        if line.strip():
            if not line.endswith(";"):
                raise ValueError(f"{path} missing semicolon after {line!r}")
            key, value = line[:-1].split(" = ", 1)
            pairs.append((json.loads(key), json.loads(value)))
    return unique(pairs)


def installer(locale):
    script = (ROOT / "scripts/windows.nsi").read_text(encoding="utf-8")
    pattern = r'^LangString (\S+) \$\{LANG_' + locale + r'\} "(.*)"$'
    return unique(re.findall(pattern, script, re.MULTILINE))


def desktop():
    literals = set()
    for path in (ROOT / "apps/desktop/src").glob("*.slint"):
        for key in re.findall(r'I18n\.(?:tr|arg)\(("(?:[^"\\]|\\.)*")', path.read_text(encoding="utf-8")):
            literals.add(json.loads(key))
    reference = None
    for locale in LOCALES:
        path = ROOT / "crates/core/i18n" / f"{locale}.json"
        data = json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique)
        if missing := literals - data.keys():
            raise ValueError(f"{path.name} missing UI strings {sorted(missing)}")
        if reference is None:
            reference = {key: key for key in data}
        compare(path.name, reference, data, r"%\d+")


if __name__ == "__main__":
    desktop()
    for code in LOCALES:
        compare(f"NSIS {code}", installer("ENGLISH"), installer(LOCALES[code]), r"\$(?:\w+|\{\w+\}|\\[nr])")
        compare(f"Android {code}", android("values"), android(f"values-{code}"), r"%\d+\$(?:\.\d+)?[dfs]")
        for name in ("Localizable", "InfoPlist"):
            compare(f"iOS {name} {code}", ios("en", name), ios(code, name), r"%(?:\d+\$)?@")
