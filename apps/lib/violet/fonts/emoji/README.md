# Violet color emoji

The shared atlas uses the 12-pixel color designs from [Mona 2026.10.09](https://github.com/MonadABXY/mona-font/releases/tag/2026.10.09), by Monad ABXY, including its upstream Noto Emoji artwork credits. The artwork is distributed under the SIL Open Font License 1.1 (see both OFL notices here). The derived bitmap atlas has its own name and contains no replacement text fonts.

Unicode Emoji 17.0 supplies the keyboard order and qualified sequences. CLDR 48 English annotations supply search keywords. Both data sources are covered by the accompanying Unicode license. There are 3,944 fully qualified keyboard entries, plus renderable alternate spellings and components. The existing keyboard has category browsing, page navigation, session recents and a local search field. The original alphabet layout and secure-field behavior are retained apart from the extra emoji key on ordinary text fields.

The binary atlas stores an indexed 12 × 12 image for each distinct color glyph, shared by all image-font clients in `/etc/fonts/emoji`. It loads on first use. Text uses the regular SDK fonts for other characters and scales emoji to the same em size; supported sequences measure and delete as one unit. The Python text API reads the same asset.

## Regenerate

Extract `Mona/03 Emoji Only/Mona12ColorEmoji.ttf` from the pinned release's `MonaFont-ttf.zip`. Also download these inputs into one directory:

- `https://www.unicode.org/Public/17.0.0/emoji/emoji-test.txt`
- `https://raw.githubusercontent.com/unicode-org/cldr/release-48/common/annotations/en.xml` as `annotations-en.xml`
- `https://raw.githubusercontent.com/unicode-org/cldr/release-48/common/annotationsDerived/en.xml` as `annotations-derived-en.xml`

With Python and `fonttools==4.61.1`, run `python3 tools/build_emoji.py INPUT_DIR apps/lib/violet/fonts/emoji/emoji.bin`. The generator checks every input's SHA-256 and rejects unexpected glyph geometry. The checked-in atlas is 1,029,221 bytes, SHA-256 `a95424e10f8337ebef0e596a598823539a1dab855cb9a4ad7ed37d41c5708c02`. Normal Violet builds require no new dependencies or downloads.
