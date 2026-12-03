# FAQ

**Does Unrealizer include any game content?**
No. You point it at your own install. See [LEGAL.md](../../LEGAL.md).

**Can I share what I convert?**
Share recipes and your own original work freely. Do not redistribute the
converted models, textures, sounds or maps: they are still the game
publisher's assets, whatever format they are in.

**Which games work?**
UT99, UT2004, Unreal Championship 2 (extracted from the disc), UT3, the UT4
pre-alpha and UE5 projects, each to a different depth. The
[games page](../games.md) has the current status per asset type.

**Does it read mods and custom packages?**
Packages built with the game's own editor read like stock ones. Packages
from other games on the same engine generation may need per-game support;
see [Troubleshooting](troubleshooting.md).

**Why glTF and not FBX?**
glTF is an open standard that Blender and UE5 both import well, carries
skeletons, animations and PBR materials, and can be checked with the Khronos
validator (213 of 214 converted stock UT99 and UT2004 maps were checked: all zero
errors). FBX is available for static meshes.

**Can I put a converted character back into a game?**
UE5 projects: yes, as a glTF the editor imports. UT2004: yes, `mix --install ... --compile` (or the viewer's Compile button) builds the package with the game's own `ucc make`. UT99, UT3 and UT4 need package
writers that do not exist yet; `unrealizer games` shows what each install
supports today.

**Can I mix parts of different characters or weapons?**
Yes: see the [character mixer](../character-mixer.md) and the
[weapon mixer](../weapon-mixer.md), which also pairs a weapon with any
projectile. Both save [recipes](../recipes/README.md) you can share.

**Is it fast?**
It is written in Rust and reads packages directly, with no game or editor
running. A UT2004 character with 39 bones and 89 animations converts to
glTF in about 20 ms on a cloud test machine (without skins).

**How do I report a bug or add a game?**
Open an issue with the `--json` output of the failing command. To add a
game, start from `docs/findings.md` and `crates/unrealizer-core/src/games/`.
