import contextlib
import importlib.util
import io
import json
import pathlib
import tempfile
import unittest
import zipfile
from unittest import mock

# Loaded by path: `python3 -I` leaves this folder off sys.path.
spec = importlib.util.spec_from_file_location("fit_report", pathlib.Path(__file__).with_name("fit_report.py"))
fit_report = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fit_report)

BUILD = "f1bb66f353cf67f2aa4665293fc75c8d91186fc7"


class Classify(unittest.TestCase):
    # The texts are what cargo-horizon-mod's `fits` printed for real packages.
    def test_fits(self):
        self.assertEqual(fit_report.classify(0, "Accelerated Decay:\nf1bb66f  fits\n"), ("fits", []))

    def test_the_build_it_was_made_for_is_not_a_fit(self):
        self.assertEqual(fit_report.classify(0, "Hotbar Keys:\nf1bb66f  made for\n"), ("made-for", []))

    def test_changed_items_are_kept(self):
        text = (
            "Dungeons:\nf1bb66f  does not fit: 2 items changed\n"
            "    the type `Config` can no longer be built with a literal, and `src/runtime.rs:2470` builds it\n"
            "    the method `Tags::name` (removed)\n"
        )
        status, items = fit_report.classify(1, text)
        self.assertEqual(status, "does-not-fit")
        self.assertEqual(len(items), 2)
        self.assertTrue(items[1].endswith("(removed)"))

    def test_wasm_changes_keep_the_rebuild_reason(self):
        text = "Zoom:\nc666da0  does not fit: the Wasm transport layout changed. Rebuild for this game.\n"
        self.assertEqual(fit_report.classify(1, text),
                         ("does-not-fit", ["the Wasm transport layout changed. Rebuild for this game."]))

    def test_missing_sdk_is_not_ranked_as_an_api_change(self):
        text = "Zoom:\nc666da0  unknown: signed SDK unavailable\nCould not verify every Wasm build.\n"
        status, items = fit_report.classify(2, text)
        self.assertEqual((status, items), ("error", ["signed SDK unavailable"]))
        report = fit_report.report({"zoom": {"version": "3", "status": status, "items": items}}, BUILD)
        self.assertIn("signed SDK unavailable", report)
        self.assertNotIn("| 1 | signed SDK unavailable |", report)

    def test_mods_the_check_cannot_judge(self):
        cases = {
            "Accurate Placement is made for exactly one build (it has a [native.mixin] table), so `fits` doesn't apply.": "exact",
            "Xtones is a content mod, with no code to check against a build; `fits` doesn't apply.": "content",
            "VeinSweep's package was made by an older tool and doesn't say what it uses, so it works on the build it was made for only.": "no-uses",
        }
        for text, status in cases.items():
            self.assertEqual(fit_report.classify(2, text + "\n"), (status, []))

    def test_an_unreadable_sdk_is_an_error_with_its_message(self):
        status, items = fit_report.classify(2, "Mod:\nerror: sdk-1: calls.json: unknown asset kind \"calls\"\n")
        self.assertEqual(status, "error")
        self.assertIn("unknown asset kind", items[0])


class Items(unittest.TestCase):
    def test_one_change_counts_once_whichever_line_a_mod_builds_it_on(self):
        a = "the type `Config` can no longer be built with a literal, and `src/a.rs:12` builds it"
        b = "the type `Config` can no longer be built with a literal, and `src/lib/b.rs:3402` builds it"
        self.assertEqual(fit_report.item_key(a), fit_report.item_key(b))
        self.assertEqual(fit_report.item_key(a), "the type `Config` can no longer be built with a literal")

    def test_other_items_keep_their_names(self):
        self.assertEqual(fit_report.item_key("the method `Tags::name` (removed)"), "the method `Tags::name` (removed)")


class Latest(unittest.TestCase):
    def test_newest_version_of_each_code_mod_only(self):
        sha = lambda n: f"{n:064x}"
        listing = "\n".join(
            [
                f"{sha(1)} a 0.2.0 a.hmod",
                f"{sha(2)} a 0.1.0 a.hmod",
                f"{sha(3)} pack 1.0.0 pack.zip",
                f"{sha(4)} b 1.0.0 b.hmod",
                f"{sha(5)} shader 1.0.0 shader.hmod",
            ]
        )
        kinds = {"a": "native-mod", "pack": "mod", "b": "mod", "shader": "shader"}
        got = fit_report.latest(listing, kinds)
        self.assertEqual([(g[1], g[2]) for g in got], [("a", "0.2.0"), ("b", "1.0.0")])


class Report(unittest.TestCase):
    def test_lifecycle_findings_do_not_change_fit_or_trigger_rebuilds(self):
        group = dict(name="Test group", level="experimental", design=123, items=["fn:test"], calls=[])
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            (root / "mods").mkdir()
            (root / "mods/test.toml").write_text('kind = "mod"\n')
            package = root / "test.hmod"
            with zipfile.ZipFile(package, "w") as archive:
                archive.writestr("horizon-mod.toml", "[wasm]\n")
                archive.writestr("uses.json", json.dumps(dict(
                    schema=1, made_for=BUILD, entries=[dict(id="fn:test", hash="0" * 32)])))
            with (mock.patch.object(fit_report.subprocess, "run", return_value=mock.Mock(stdout="sha test 1 test.hmod")),
                  mock.patch.object(fit_report, "download", return_value=package),
                  mock.patch.object(fit_report, "run_fits", return_value=(0, "Test: day  fits")),
                  mock.patch.object(fit_report.api_lifecycle, "fetch", return_value=[group]),
                  contextlib.redirect_stdout(io.StringIO())):
                fit_report.main(["fit_report.py", tmp, "tool", BUILD, tmp])
            row = json.loads((root / "fit-report.json").read_text())["mods"]["test"]
            self.assertEqual(row["status"], "fits")
            self.assertEqual(row["lifecycle"]["matches"][0]["record"], "fn:test")
            text = (root / "fit-report.md").read_text()
            self.assertIn("Test group (experimental", text)
            self.assertNotIn("Wasm rebuilds", text)

    def test_owner_recovery_groups_only_definite_wasm_failures_and_pins_the_sdk(self):
        def row(kind="mod", status="does-not-fit", owners=("Alex",)):
            return {"kind": kind, "owners": owners, "status": status, "version": "1", "items": []}

        results = {"map": row(), "hud": row(owners=("Alex", "Bo")), "native": row("native-mod"),
                   "old": row(status="no-uses"), "timeout": row(status="error"), "working": row(status="fits"),
                   "pack": row(status="content"), "exact": row(status="made-for")}
        text = fit_report.report(results, BUILD).split("## Wasm rebuilds by owner")[1]
        self.assertIn("| `Alex` | `hud`, `map` |", text)
        self.assertIn("| `Bo` | `hud` |", text)
        self.assertIn("build=" + BUILD, text)
        for mod in results.keys() - {"map", "hud"}:
            self.assertNotIn(f"`{mod}`", text)
        self.assertEqual(fit_report.recovery({"map": row(status="fits")}, BUILD), [])


    def test_counts_mods_by_outcome_and_ranks_changes_by_mods_not_mentions(self):
        results = {
            "a": {"version": "1", "kind": "native-mod", "status": "does-not-fit",
                  "items": ["the type `Config` can no longer be built with a literal, and `x.rs:1` builds it",
                            "the type `Config` can no longer be built with a literal, and `x.rs:9` builds it"]},
            "b": {"version": "1", "kind": "native-mod", "status": "does-not-fit",
                  "items": ["the type `Config` can no longer be built with a literal, and `y.rs:4` builds it"]},
            "c": {"version": "1", "kind": "native-mod", "status": "fits", "items": []},
        }
        text = fit_report.report(results, BUILD)
        self.assertIn("| 2 | the type `Config` can no longer be built with a literal |", text)
        self.assertIn("**1** fit (33%)", text)


if __name__ == "__main__":
    unittest.main()
