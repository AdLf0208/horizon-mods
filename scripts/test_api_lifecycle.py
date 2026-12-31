"""Offline check and report fixtures. No SDK, package code or Wasm execution."""
import contextlib
import hashlib
import importlib.util
import io
import json
import subprocess
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest import mock

spec = importlib.util.spec_from_file_location("api_lifecycle", Path(__file__).with_name("api_lifecycle.py"))
api = importlib.util.module_from_spec(spec)
spec.loader.exec_module(api)

PIN = "a" * 40
KINETIC = dict(name="Kinetic networks", owner="API", design=23627, level="protected",
               items=["fn:kinetic_speed_at"], calls=[], guidance="Check the network first.")
EXPERIMENT = dict(KINETIC, name="Test only", level="experimental", items=["fn:experiment"],
                  calls=["Host::experiment", "Hooks::test"])
del EXPERIMENT["guidance"]


def table(*ids):
    return dict(schema=1, made_for=PIN, entries=[dict(id=item, hash="1" * 32) for item in ids])


def package(uses=None, kind="native"):
    data = io.BytesIO()
    with zipfile.ZipFile(data, "w", zipfile.ZIP_DEFLATED) as z:
        manifest = 'id = "test"\n'
        if kind == "native":
            manifest += f'[native]\nhorizon = "{PIN}"\n'
        elif kind == "wasm":
            manifest += "[wasm]\n"
            z.writestr("mod.wasm", b"Host::experiment")
        z.writestr("horizon-mod.toml", manifest)
        if uses is not None:
            z.writestr("uses.json", uses if isinstance(uses, bytes) else json.dumps(uses))
    return data.getvalue()


class Submissions(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.base, self.head, self.files = [Path(tmp.name, d) for d in ("base", "head", "files")]
        for root in (self.base, self.head):
            (root / "mods").mkdir(parents=True)
        self.files.mkdir()

    def entry(self, root, name, *versions, kind="native-mod"):
        text = f'id = "{name}"\nkind = "{kind}"\n'
        for version, data in versions:
            sha = hashlib.sha256(data).hexdigest()
            (self.files / sha).write_bytes(data)
            text += f'[[versions]]\nversion = "{version}"\nsha256 = "{sha}"\n'
        (root / "mods" / f"{name}.toml").write_text(text)

    def check(self, *groups):
        with mock.patch.object(api.subprocess, "run") as download, contextlib.redirect_stdout(io.StringIO()) as out:
            download.return_value.stdout = json.dumps(dict(schema=1, groups=groups)).encode()
            status = api.main(self.base, self.head, self.files)
            self.assertEqual(download.call_count, 1)
            self.assertIn(api.URL, download.call_args.args[0])
        return status, out.getvalue()

    def test_owner_update_checks_every_added_hash_without_rechecking_old_releases(self):
        old = ("1", package(table("fn:experiment")))
        self.entry(self.base, "example", old)
        self.entry(self.head, "example", ("3", package(table("fn:kinetic_speed_at"))), old)
        status, text = self.check(KINETIC, EXPERIMENT)
        self.assertEqual(status, 0)
        self.assertNotIn("example 1", text)
        self.assertIn("Warning: example 3", text)
        self.assertIn(KINETIC["guidance"], text)
        self.entry(self.head, "example", ("3", package(table("fn:kinetic_speed_at"))),
                   ("2", package(table("fn:experiment", "fn:other"))), old)
        status, text = self.check(KINETIC, EXPERIMENT)
        self.assertEqual(status, 1)
        self.assertIn("Error: example 2", text)
        self.assertNotIn("example 1", text)

    def test_wasm_matches_exact_records_only_and_skips_content(self):
        for name, item in (("method", "method:Host::experiment"), ("hook", "hook:test"), ("item", "fn:experiment"),
                           ("other", "method:OtherHost::experiment"), ("field", "hook:test.field")):
            self.entry(self.head, name, ("1", package(table(item), "wasm")), kind="mod")
        self.entry(self.head, "legacy", ("1", package(None, "wasm")), kind="mod")
        self.entry(self.head, "content", ("1", package(None, "content")), kind="mod")
        status, text = self.check(EXPERIMENT)
        self.assertEqual(status, 1)
        for mod in ("method", "hook", "item"):
            self.assertIn(f"Error: {mod} 1", text)
        self.assertEqual(text.count("Error:"), 3)
        self.assertIn("legacy 1: Unknown", text)
        self.assertNotIn("content 1", text)

    def test_pure_item_and_call_groups_and_grandfathering_by_project(self):
        item_only, call_only = KINETIC.copy(), EXPERIMENT.copy()
        del item_only["calls"], call_only["items"]
        upload = ("1", package(table("method:Host::experiment"), "wasm"))
        for root in (self.base, self.head):
            self.entry(root, "legacy", upload, kind="mod")
        self.entry(self.head, "another", upload, kind="mod")
        self.entry(self.head, "motor", ("1", package(table("fn:kinetic_speed_at"))))
        status, text = self.check(item_only, call_only)
        self.assertEqual(status, 1)
        self.assertIn("Error: another 1", text)
        self.assertIn("Warning: motor 1", text)
        self.assertNotIn("legacy 1", text)

    def test_preview_and_deprecation_are_advisory_and_grouped(self):
        self.entry(self.head, "example", ("1", package(table("fn:next", "type:Old", "type:Other"))))
        status, text = self.check(dict(EXPERIMENT, level="preview", items=["fn:next"]),
                                  dict(EXPERIMENT, level="stable", items=["type:Old", "type:Other"],
                                       deprecated_since="2026-01-01", replacement="type:New"))
        self.assertEqual(status, 0)
        self.assertIn("preview", text)
        self.assertEqual(text.count("Deprecated since 2026-01-01"), 1)
        self.assertIn("type:New", text)

    def test_page_edits_and_unrelated_kinds_need_no_catalogue(self):
        old = ("1", package(table("fn:experiment")))
        for root in (self.base, self.head):
            self.entry(root, "unchanged", old)
        self.entry(self.head, "other", ("1", b"shader"), kind="shader")
        with mock.patch.object(api, "fetch", side_effect=AssertionError):
            self.assertEqual(api.main(self.base, self.head, self.files), 0)

    def test_unavailable_catalogue_is_visible_and_non_blocking(self):
        self.entry(self.head, "example", ("1", package(table("fn:experiment"))))
        with mock.patch.object(api.subprocess, "run", side_effect=subprocess.TimeoutExpired("curl", 20)), \
                contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(api.main(self.base, self.head, self.files), 0)
        self.assertIn("unavailable", out.getvalue())
        for data in [b"bad", b" " * (api.MAX_CATALOGUE + 1), b'{"schema":2,"groups":[]}',
                     b'{"schema":1,"groups":[{}]}']:
            with mock.patch.object(api.subprocess, "run", return_value=mock.Mock(stdout=data)):
                self.assertIsNone(api.fetch())

    def test_unknown_when_uses_are_unreliable(self):
        for bad in (None, b"{", b"x" * (api.MAX_USES + 1), table(), table("x", "x"),
                    dict(table("fn:experiment"), made_for="b" * 40),
                    dict(table("fn:experiment"), schema=2), dict(table(), entries=[{"id": "fn:experiment"}])):
            result = api.inspect(io.BytesIO(package(bad)), [EXPERIMENT])
            self.assertEqual(result["status"], "unknown")
            self.assertFalse(any(block for block, _ in api.messages(result)))


if __name__ == "__main__":
    unittest.main()
