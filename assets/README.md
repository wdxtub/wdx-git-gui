# App icon

`icon.png` (1024×1024) is the WDX Git app icon used by the bundle config (`rune.toml`) and set at
runtime as the dock/taskbar icon; `icon-256.png` is a small preview.

# Bundled UI font

`NotoSansSC-ui-subset.ttf` is a subset of **Noto Sans SC Regular** (Copyright © 2014, 2015 Adobe
Systems Incorporated; SIL Open Font License 1.1), containing ASCII, Latin-1, GB2312 Hanzi, CJK
punctuation/fullwidth forms, arrows/symbols used by the UI, and variation selectors.

The app embeds this subset as its UI font instead of letting Rune fall back to Apple's system CJK
font collections (PingFang.ttc is ~78 MB), which kept the process footprint well above 50 MB.
Regenerate with `fonttools subset` if new UI strings introduce characters outside this set.
