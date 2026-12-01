# UnrealScript editor and helper

The viewer's **📜 UnrealScript** workspace (menu bar, next to 👁 Viewer) is a
newcomer-friendly editor for UE1 (UT99), UE2 (UT2004, UC2) and UE3 (UT3)
scripts. It also opens directly: `unrealizer-viewer MyMod/Classes/MyMutator.uc`
or `unrealizer-viewer <folder with Pkg/Classes>`.

![UnrealScript workspace](viewer/unrealscript.png)

| Part | What it does |
| --- | --- |
| Game picker | Lists UT99 / UT2004 / UT3 installs found in Steam libraries. Sets the dialect, where new mods go and which compiler runs. |
| 📚 Load stock classes | Reads the source of every class the game ships (`System/*.u`), the same text `ucc batchexport` writes. |
| Classes panel | The inheritance tree of everything indexed, or a search. Stock classes open read-only (🔒). |
| Editor | Dialect-aware highlighting (keywords, modifiers, known classes, names, `#exec`, UE3 `` `macros ``), line numbers, Ctrl+S. **F12 or Ctrl+click** goes to the definition: a class, or a member looked up through the parent chain. |
| 💡 Helper | Explains the word under the cursor: plain-language notes for ~45 stock classes and ~35 keywords, the parent chain, where a member is declared, an outline of the open class, and "Did you mean" completions. **Subclass in my mod** starts `class MyX extends X;`. |
| ✨ New mod… | Starters that compile first time: Mutator, Weapon (gun + fire mode + pickup + arena mutator), Character, Game type, for each of UT99 / UT2004 / UT3, including the `.int` / `.upl` / UT3 `.ini` registration files. Existing files are never overwritten. |
| ✂ Snippets | Loops over players and actors, timers, replication, states, logging, casts, each in the right form for the dialect. |
| ▶ Compile | Saves, then runs the game's own compiler: `ucc make` (UE1/UE2) or `UT3.exe make`. Offers to add `EditPackages=` / `ModPackages=` to the game ini first (backup kept as `.ini.bak`). Errors land in Problems; clicking one jumps to the line and the Helper says what it means and how to fix it. |

## Where files go

| Game | Sources | Compiled package | Registered in |
| --- | --- | --- | --- |
| UT99 | `<game>/<Pkg>/Classes/*.uc` | `System/<Pkg>.u` | `System/UnrealTournament.ini` `[Editor.EditorEngine]` |
| UT2004 / UC2 | `<game>/<Pkg>/Classes/*.uc` | `System/<Pkg>.u` | `System/UT2004.ini` `[Editor.EditorEngine]` |
| UT3 | `My Games/Unreal Tournament 3/UTGame/Src/<Pkg>/Classes` | `UTGame/Unpublished/CookedPC/Script/<Pkg>.u` | `UTGame/Config/UTEditor.ini` `[ModPackages]` |

With no game selected, new mods go to `~/UnrealizerMods/<Pkg>`.

## Limits

- **Compiling has not been run against a real install yet.** The Steam
  builds ship Windows-only compilers, so on Linux Unrealizer runs them
  through `wine` (it must be on `PATH`). UT3's user folder is looked for in
  Windows Documents and in the Proton prefix (`compatdata/13210`).
- **UT3 ships without script source**: its cooked `.u` files are compressed
  and stripped. Open Epic's UT3 script source release as a folder instead.
  Rebuilding source from bytecode (decompiling) is not implemented.
- The outline and go-to-definition skim tokens rather than compiling, so
  they keep working on broken code but can miss unusual declarations
  (operators, some UE3 macros).

## CLI

```
unrealizer script extract <Pkg.u> -o <dir>      # <dir>/<Pkg>/Classes/*.uc, like ucc batchexport
unrealizer script outline <file.uc|Pkg.u> [--class X]
unrealizer script explain "Unrecognized type 'Weapn'"
```

Checked on retail installs (2026-12-01): every UT99 and UT2004 `System/*.u`
extracts and outlines without errors (UT99 BotPack: 505 classes; UT2004
Engine: all 281 classes).

## Code

- `unrealizer-core/src/script/`: `lexer`, `outline`, `index` (inheritance,
  definitions, completion), `source` (ScriptText extraction), `compile`
  (plan, ini registration, run, log parsing), `help`, `templates`. No UI.
- `unrealizer-viewer/src/script_editor.rs`: the egui workspace.
  `ScriptEditor::ui(ui)` draws into any `Ui`.
