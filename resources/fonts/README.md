# Desktop fallback fonts

The three TTF files are unmodified fonts from the Ubuntu 22.04 archive.
The desktop embeds them for machines with limited system font coverage.
The CLI does not include the renderer. See [LICENSE.txt](LICENSE.txt) for
the copyright notices and the [SIL Open Font License](https://openfontlicense.org/open-font-license-official-text/).

| Font files | Package | Package SHA-256 |
| --- | --- | --- |
| NanumSquareR.ttf | [fonts-nanum 20200506-1](https://archive.ubuntu.com/ubuntu/pool/universe/f/fonts-nanum/fonts-nanum_20200506-1_all.deb) | `9242c551bbb66507a7251910ff06eb515a2a0faa5b860d87bd2eadc58ec7c3c8` |
| NotoSansArabic-Regular.ttf and NotoSansHebrew-Regular.ttf | [fonts-noto-core 20201225-1build1](https://archive.ubuntu.com/ubuntu/pool/main/f/fonts-noto/fonts-noto-core_20201225-1build1_all.deb) | `653d237d5c4e8fcebb2710129ebbd7bf9bc248d03dfff23fcf261b0372fded69` |

For updates, verify the package hashes against the signed distribution
index and review each font's metadata and license. The packaging step
checks the font hashes in `tools/notices.py` and adds the notices to
both platform archives.
