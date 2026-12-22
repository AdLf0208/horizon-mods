import importlib.util
import pathlib
import tempfile
import tomllib
import unittest

spec = importlib.util.spec_from_file_location("rebuild", pathlib.Path(__file__).with_name("rebuild_official.py"))
rebuild = importlib.util.module_from_spec(spec)
spec.loader.exec_module(rebuild)


class Rebuild(unittest.TestCase):
    def test_only_confirmed_breakage_of_reviewed_sources_is_selected(self):
        report = {"mods": {"zoom": {"status": "does-not-fit"}, "other": {"status": "does-not-fit"},
                           "keystrokes": {"status": "error"}, "coords_hud": {"status": "made-for"}}}
        self.assertEqual(rebuild.candidates(report), ["zoom"])

    def test_failed_export_leaves_only_complete_candidates_for_upload(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            out = root / "candidates"
            for name in ("Cargo.toml", "Cargo.lock", "horizon-mod.toml"):
                (root / name).write_text(name)
            package = root / "zoom.hmod"
            package.write_bytes(b"abc")
            rebuild.export_candidate(root, package, "zoom", "3.1.10", out)
            with self.assertRaises(FileNotFoundError):
                rebuild.export_candidate(root, root / "missing.hmod", "keystrokes", "1.0.0", out)
            self.assertEqual(list(out.iterdir()), [out / "zoom"])
            self.assertEqual((out / "zoom/zoom-3.1.10.hmod").read_bytes(), b"abc")
            self.assertEqual((out / "zoom/SHA256SUMS").read_text(),
                             "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  zoom-3.1.10.hmod\n")

    def test_prepares_a_new_patch_in_a_clean_copy_and_preserves_the_published_version(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            (root / "mods").mkdir()
            (root / "mods/zoom.toml").write_text(
                'id = "zoom"\nowners = ["horizon-rust"]\nauthors = ["Horizon"]\n'
                'kind = "mod"\nowner_ids = [349008135]\n[[versions]]\nversion = "3.1.9"\n')
            source = root / "native/zoom"
            source.mkdir(parents=True)
            for name in ("Cargo.toml", "horizon-mod.toml"):
                (source / name).write_text('version = "3.1.9"\n')
            (source / "mod.wasm").write_bytes(b"old")
            work = root / "candidate"
            self.assertEqual(rebuild.prepare(root, work, "zoom", "3.1.9"), "3.1.10")
            self.assertFalse((work / "mod.wasm").exists())
            for name in ("Cargo.toml", "horizon-mod.toml"):
                self.assertEqual(tomllib.loads((work / name).read_text())["version"], "3.1.10")
                self.assertEqual(tomllib.loads((source / name).read_text())["version"], "3.1.9")
            with self.assertRaises(ValueError):
                rebuild.prepare(root, root / "stale", "zoom", "3.1.8")


if __name__ == "__main__":
    unittest.main()
