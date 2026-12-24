#!/usr/bin/env python3
# Write tofi-emoji's list: every emoji, symbol and letter that the installed
# fonts can draw, with its name and keywords to find it by.
import ctypes, hashlib, os, re, sys, urllib.request, xml.etree.ElementTree

UNICODE = "https://www.unicode.org/Public/17.0.0/"
CLDR = "https://raw.githubusercontent.com/unicode-org/cldr/release-48-2/common/annotations/en.xml"


def get(url, checksum):
    data = urllib.request.urlopen(url, timeout=30).read()
    if hashlib.sha256(data).hexdigest() != checksum:
        sys.exit("Not the file expected: " + url)
    return data


emoji = get(UNICODE + "emoji/emoji-test.txt", "1d8a944f88d7952f7ef7c5167fef3c67995bcae24543949710231b03a201acda")
characters = get(UNICODE + "ucd/UnicodeData.txt", "2e1efc1dcb59c575eedf5ccae60f95229f706ee6d031835247d843c11d96470c")
annotations = get(CLDR, "8511aadd046fdba2f0ffe590266ced8bbf48175ad139b2675d85d7141057b235")

# CLDR's keywords let "smile" or "happy" find 😀.
keywords = {a.get("cp"): a.text.split(" | ")
            for a in xml.etree.ElementTree.fromstring(annotations).iter("annotation") if a.get("type") != "tts"}

# Lay each one out as tofi does, with the same shaping and fallback fonts.
pango = ctypes.CDLL("libpangocairo-1.0.so.0")


def call(name, *args):
    getattr(pango, name).restype = ctypes.c_void_p
    return ctypes.c_void_p(getattr(pango, name)(*args))


layout = call("pango_layout_new", call("pango_font_map_create_context", call("pango_cairo_font_map_get_default")))
call("pango_layout_set_font_description", layout, call("pango_font_description_from_string", b"Noto Sans 16"))
rows, words = {}, {}


def add(glyph, name):
    call("pango_layout_set_text", layout, glyph.encode(), -1)
    if glyph in rows or pango.pango_layout_get_unknown_glyphs_count(layout):
        return
    # CLDR leaves out variation selectors and skin tones. Other sequences, such
    # as 🫱🏻‍🫲🏿, have the keywords of the emoji named before the colon (🤝).
    base = re.sub("[\ufe0f\U0001f3fb-\U0001f3ff]", "", glyph)
    words.setdefault(name, keywords.get(base) or words.get(name.split(":")[0], []))
    extra = ", ".join(w for w in words[name] if w.lower() not in name.lower())
    rows[glyph] = f"{name} · {extra}" if extra else name


for points, name in re.findall(r"^([0-9A-F ]+); fully-qualified +# \S+ \S+ (.*)$", emoji.decode(), re.M):
    add("".join(chr(int(p, 16)) for p in points.split()), "emoji " + name)

for line in characters.decode().splitlines():
    point, name, category, _, _, decomposition, *_ = line.split(";")
    if name[0] == "<" or point <= "0020":
        continue
    # Letters: Latin, Greek and Cyrillic, also styled ones such as 𝛅, ᵟ, ℝ and ｍ.
    letters = [int(point, 16)] + [int(d, 16) for d in re.findall(r"^<\S+ (\S+)$", decomposition)]
    if category[0] in "PSN" or category[0] == "L" and (
            any(0xa1 <= p <= 0x52f or 0x1e00 <= p <= 0x1fff for p in letters) or any(p <= 0x52f for p in letters[1:])):
        add(chr(letters[0]), f"{name.lower()} U+{point}")

path = os.path.expanduser("~/.local/share/tofi/characters.txt")
os.makedirs(os.path.dirname(path), exist_ok=True)
with open(path, "w") as f:
    f.writelines(f"{glyph}\t{row}\n" for glyph, row in rows.items())
