"""Plain-Python tests for the add-on's CLI layer (no Blender needed).

    python3 -m unittest discover blender/tests

The conversion tests run when a built CLI is found (UNREALIZER_BIN, then
target/release, then target/debug) and skip otherwise.
"""

import os
import shutil
import sys
import tempfile
import unittest

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
sys.path.insert(0, os.path.join(ROOT, "blender", "unrealizer_import"))
import cli  # noqa: E402


def built_binary():
    for path in (os.environ.get("UNREALIZER_BIN", ""),
                 os.path.join(ROOT, "target", "release", cli.binary_name()),
                 os.path.join(ROOT, "target", "debug", cli.binary_name())):
        if path and os.path.isfile(path):
            return path
    return None


def sample(*parts):
    path = os.path.join(ROOT, "test-assets", *parts)
    return path if os.path.isfile(path) else None


class ClassifyTests(unittest.TestCase):
    def test_map_wins_over_meshes(self):
        exports = [(0, "Level", "MyLevel"), (1, "StaticMesh", "Rock"), (2, "SkeletalMesh", "Guy")]
        self.assertEqual(cli.importable_assets(exports), ("map", []))

    def test_skeletal_and_vertex_meshes_listed_once_sorted(self):
        exports = [(0, "SkeletalMesh", "B"), (1, "LodMesh", "A"), (2, "SkeletalMesh", "B"), (3, "Texture", "T")]
        self.assertEqual(cli.importable_assets(exports), ("mesh", ["A", "B"]))

    def test_static_only(self):
        self.assertEqual(cli.importable_assets([(0, "StaticMesh", "Rock")]), ("static", []))

    def test_nothing_importable(self):
        self.assertEqual(cli.importable_assets([(0, "Texture", "T")]), (None, []))

    def test_split_paths(self):
        self.assertEqual(cli.split_paths(" a ; ;b"), ["a", "b"])

    def test_ue45_extensions_present(self):
        self.assertIn(".uasset", cli.PACKAGE_EXTENSIONS)
        self.assertIn(".umap", cli.PACKAGE_EXTENSIONS)

    def test_global_args_ordering(self):
        self.assertEqual(
            cli._global_args("Hero.uasset", game="/g", ue_version="4.18", usmap="/m.usmap"),
            ["--game", "/g", "--ue", "4.18", "--usmap", "/m.usmap"],
        )
        self.assertEqual(cli._global_args("Hero.uasset", ue_version=" "), [])
        self.assertEqual(cli._global_args("HumanFemaleA.ukx", game="/g", ue_version="4.18"), [])
        self.assertNotIn("--aes-key", cli._global_args("/Game/Maps/Foo.umap", game="/g"))

    def test_is_ue45_package(self):
        self.assertTrue(cli.is_ue45_package("Hero.uasset"))
        self.assertTrue(cli.is_ue45_package("MyMap.UMAP"))
        self.assertTrue(cli.is_ue45_package("/Game/Maps/CTF-Face"))
        self.assertFalse(cli.is_ue45_package("HumanFemaleA.ukx"))
        self.assertFalse(cli.is_ue45_package("GeneralStatic.usx"))

    def test_missing_binary_is_a_clear_error(self):
        old = os.environ.get("PATH", "")
        os.environ["PATH"] = ""
        try:
            with self.assertRaises(cli.UnrealizerError):
                cli.find_binary("/nonexistent/unrealizer")
        finally:
            os.environ["PATH"] = old


@unittest.skipUnless(built_binary(), "no built unrealizer CLI")
class ConvertTests(unittest.TestCase):
    def setUp(self):
        self.bin = built_binary()
        self.tmp = tempfile.mkdtemp(prefix="unrealizer-addon-test-")

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def _route(self, package):
        kind, meshes = cli.importable_assets(cli.list_exports(self.bin, package))
        return kind, meshes

    @unittest.skipUnless(sample("HumanFemaleA.ukx"), "sample missing")
    def test_ue2_character(self):
        package = sample("HumanFemaleA.ukx")
        kind, meshes = self._route(package)
        self.assertEqual(kind, "mesh")
        self.assertIn("MercFemaleA", meshes)
        out = cli.convert(self.bin, package, os.path.join(self.tmp, "c"), kind, "MercFemaleA")
        self.assertTrue(out.endswith("MercFemaleA.gltf") and os.path.isfile(out))

    @unittest.skipUnless(sample("ue2", "GeneralStatic.usx"), "sample missing")
    def test_ue2_static_mesh(self):
        package = sample("ue2", "GeneralStatic.usx")
        kind, _ = self._route(package)
        self.assertEqual(kind, "static")
        # Even with game_dir preference populated, UE2 .usx must keep export-mesh routing.
        self.assertTrue(
            os.path.isfile(cli.convert(self.bin, package, os.path.join(self.tmp, "s"), kind, game="/nonexistent"))
        )

    @unittest.skipUnless(sample("ue4", "cooked", "CodeVein", "SK_Inner_Female1.uasset"), "sample missing")
    def test_ue4_skeletal_mesh(self):
        package = sample("ue4", "cooked", "CodeVein", "SK_Inner_Female1.uasset")
        kind, meshes = cli.importable_assets(cli.list_exports(self.bin, package, ue_version="4.18"))
        self.assertEqual(kind, "mesh")
        self.assertIn("SK_Inner_Female1", meshes)
        out = cli.convert(
            self.bin,
            package,
            os.path.join(self.tmp, "ue4"),
            kind,
            "SK_Inner_Female1",
            ue_version="4.18",
        )
        self.assertTrue(out.endswith("SK_Inner_Female1.gltf") and os.path.isfile(out))

    def test_cli_error_is_readable(self):
        bogus = os.path.join(self.tmp, "bogus.ukx")
        with open(bogus, "wb") as f:
            f.write(b"not a package")
        with self.assertRaises(cli.UnrealizerError) as ctx:
            cli.list_exports(self.bin, bogus)
        self.assertNotIn("Stack backtrace", str(ctx.exception))


if __name__ == "__main__":
    unittest.main()
