# Firava

`Firava.ttf` and `FiravaItalic.ttf` come from <https://github.com/hellogreg/firava> (`fonts/`),
a variable version of Fira Sans with a weight axis from 100 to 900. Firava covers Latin text only;
it has no Greek or Cyrillic glyphs. It is licensed under the SIL Open Font License 1.1, in
`Firava-License.txt`.

`Firava.ttf` is unmodified.

`FiravaItalic.ttf` is modified so that it is the italic face of the Firava family. As released, it
names its own family, "Firava Italic", and does not set the italic flags, so text in the Firava
family with an italic style would use the upright face with a synthesized slant. The changes are:

- `name` table: family (ID 1) `Firava`, subfamily (ID 2) `Italic`, full name (ID 4)
  `Firava Italic`, PostScript name (ID 6) `Firava-Italic`
- `OS/2.fsSelection`: set bit 0 (ITALIC), clear bit 6 (REGULAR)
- `head.macStyle`: set bit 1 (italic)

The glyphs are unchanged. To repeat this on a newer release, with
[fontTools](https://github.com/fonttools/fonttools):

```python
from fontTools.ttLib import TTFont

font = TTFont("FiravaItalic.ttf", recalcTimestamp=False)
names = {1: "Firava", 2: "Italic", 4: "Firava Italic", 6: "Firava-Italic"}
for record in font["name"].names:
    if record.nameID in names:
        record.string = names[record.nameID]
font["OS/2"].fsSelection = (font["OS/2"].fsSelection | 1) & ~(1 << 6)
font["head"].macStyle |= 1 << 1
font.save("FiravaItalic.ttf")
```
