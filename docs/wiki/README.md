# Unrealizer wiki

Start with the [quick start](../quick-start.md). This wiki is for when you
need more than that.

| Page | Read it when |
|---|---|
| [Games and their quirks](../games.md) | You want to know what works for a game, which package versions it uses, and its known traps. Generated from the game catalog in code, so it matches what the tool does. |
| [Batch conversion and mods](../batch.md) | You want a whole install or mod folder converted, or a community package will not open. |
| [File types](file-types.md) | You have a file and want to know what it is and which command reads it. |
| [Troubleshooting](troubleshooting.md) | A file will not open, or the result looks wrong. |
| [FAQ](faq.md) | Can I share this? Does it work with mods? Why glTF? |
| [Shareable recipes](../recipes/README.md) | You want to share a character or weapon mix. |
| [Character mixer](../character-mixer.md) | How mixing works and its limits. |
| [3D viewer](../viewer/README.md) | Using `unrealizer-viewer`. |
| [Bring your own game files](../../LEGAL.md) | What you may and may not distribute. |

## For contributors

- [Findings](../findings.md): format facts that each took a real sample or a
  debugging session to learn, with how they were verified.
- [`_config/format-versions.md`](../../_config/format-versions.md): package
  version numbers by engine generation and game.
- [`_config/prior-art.md`](../../_config/prior-art.md): where UEViewer,
  CUE4Parse and SurrealEngine keep the code for each format.
- [`_config/glossary.md`](../../_config/glossary.md): terms used in the code.

Wiki pages are plain Markdown in `docs/wiki/`, so a fix is a normal pull
request. Keep facts that only hold for one game on the games page (edit the
catalog in `crates/unrealizer-core/src/games/`), and put the evidence for a
new format fact in `docs/findings.md`.
