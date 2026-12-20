"""Offline checks for the Linux benchmark workflow."""

import argparse
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import campaign
import cloud
import summary


class ControllerTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.state = {
            "series": "cg-001",
            "repo": "a/b",
            "name": "unique",
            "id": 5,
            "jobs": ["job-001"],
        }

    def test_retry_only_reads(self):
        with (
            patch.object(
                cloud, "run", side_effect=[OSError(), '{"state":"Shutdown"}', OSError()]
            ) as run,
            patch.object(cloud.time, "sleep"),
        ):
            self.assertEqual(cloud.api("user/codespaces/sample")["state"], "Shutdown")
            with self.assertRaises(OSError):
                cloud.api("user/codespaces/sample", "-X", "DELETE")
            self.assertEqual(run.call_count, 3)

    def test_identity(self):
        info = {
            "id": 6,
            "repository": {"full_name": "a/b"},
            "display_name": "cg-001",
            "state": "Available",
        }
        with patch.object(cloud, "api", return_value=info) as api:
            with self.assertRaises(ValueError):
                cloud.stop(self.state)
            api.assert_called_once_with("user/codespaces/unique")

    def test_partial_download_blocks_delete(self):
        with (
            patch.object(cloud, "STORE", self.root),
            patch.object(cloud, "verify", return_value="Available"),
            patch.object(cloud, "collect", side_effect=ValueError),
            patch.object(cloud, "stop") as stop,
            patch.object(cloud, "api") as api,
        ):
            with self.assertRaises(ValueError):
                cloud.finish(self.state)
            stop.assert_called_once()
            api.assert_not_called()

    def test_finish_while_running(self):
        with (
            patch.object(cloud, "STORE", self.root),
            patch.object(cloud, "verify", return_value="Available"),
            patch.object(cloud, "collect", side_effect=cloud.BusyError),
            patch.object(cloud, "stop") as stop,
            patch.object(cloud, "api") as api,
        ):
            with self.assertRaises(cloud.BusyError):
                cloud.finish(self.state)
            stop.assert_not_called()
            api.assert_not_called()

    def test_publication_includes_incremental_overlay(self):
        (self.root / "sources").write_bytes(b"initial")
        base = campaign.publication(self.root)
        (self.root / "changes").write_bytes(b"edit")
        edited = campaign.publication(self.root)
        self.assertNotEqual(base, edited)
        (self.root / "session-state").touch()
        self.assertEqual(edited, campaign.publication(self.root))
        (self.root / "replacement").write_bytes(b"rebuilt")
        (self.root / "replacement").replace(self.root / "sources")
        self.assertNotEqual(edited, campaign.publication(self.root))

    def test_checksum(self):
        out = self.root / "output"
        out.mkdir()
        (out / "run.log").write_text("done")
        (self.root / "verified").write_text(cloud.checksum(self.root))
        self.assertTrue(cloud.verified(self.root))
        (out / "run.log").write_text("corrupted")
        self.assertFalse(cloud.verified(self.root))

    def test_billing_machine_hours(self):
        totals = cloud.billing_totals(
            {
                "items": [
                    {
                        "sku": "codespaces_compute_d4",
                        "grossQuantity": 0.5,
                        "netAmount": 0,
                    },
                    {"sku": "codespaces_storage", "grossQuantity": 0.01},
                ]
            }
        )
        self.assertEqual(totals, (2, 0.01, 0))

    def test_quota(self):
        cloud.check_budget({"items": []}, 60)
        for sku, quantity in (("Compute 8 core", 15), ("Storage", 15)):
            with self.assertRaises(ValueError):
                cloud.check_budget(
                    {"items": [{"sku": sku, "grossQuantity": quantity}]}, 30
                )
        with self.assertRaises(RuntimeError):
            cloud.check_budget(None, 30)

    def test_trials_exclude_failed_and_partial(self):
        rows = [
            {
                "project": "sample",
                "build": "test",
                "mode": "indexed",
                "status": status,
                "seconds": seconds,
            }
            for status, seconds in (
                ("ok", 2),
                ("partial", 1),
                ("ok", 4),
                ("failed", 90),
            )
        ]
        group = summary.distribution(rows)[0]
        self.assertEqual((group["count"], group["median"], group["p95"]), (2, 3, 4))

    def test_finish_receipt(self):
        state_file = self.root / "active.json"
        state_file.touch()
        self.state.update(seconds=90, started=None, machine={"cpus": 4})
        with (
            patch.object(cloud, "STORE", self.root),
            patch.object(cloud, "STATE", state_file),
            patch.object(cloud, "verify", return_value="Shutdown"),
            patch.object(cloud, "verified", return_value=True),
            patch.object(cloud, "api") as api,
            patch.object(cloud, "usage", return_value=None),
            patch.object(cloud, "run", return_value="some-other-machine"),
        ):
            cloud.finish(self.state)
            api.assert_called_once_with("user/codespaces/unique", "-X", "DELETE")
        receipt = json.loads(
            (self.root / self.state["series"] / "receipt.json").read_text()
        )
        self.assertAlmostEqual(receipt["core_hours_estimate"], 0.1)
        self.assertFalse(state_file.exists())

    def test_clock(self):
        with patch.object(cloud.time, "time", return_value=20):
            self.assertEqual(cloud.elapsed({"started": 5, "seconds": 7}), 22)
            self.assertEqual(cloud.elapsed({"started": None, "seconds": 7}), 7)

    def test_projects(self):
        config = self.root / "registry.json"
        projects = {
            lang: {
                "languages": [lang],
                "repo": "owner/sample",
                "sha": "a" * 40,
                "servers": {},
            }
            for lang in ("rust", "python")
        }
        config.write_text(json.dumps({"projects": projects}))
        args = argparse.Namespace(
            modes="syntax",
            project=None,
            language=None,
            module=["rust-semantics"],
            changed=False,
        )
        with patch.object(cloud, "PROJECTS", config):
            self.assertEqual(list(cloud.select(args)["projects"]), ["rust"])
            args.module = ["application"]
            self.assertEqual(len(cloud.select(args)["projects"]), 2)
            projects["rust"]["sha"] = "main"
            config.write_text(json.dumps({"projects": projects}))
            with self.assertRaises(ValueError):
                cloud.select(args)

    def test_retargeted(self):
        self.assertEqual(
            campaign.delta({(0, 1, 3), (1, 2, 4)}, {(0, 1, 5), (1, 2, 4)}),
            {"shared": 1, "added": 1, "lost": 1, "retargeted": 1},
        )

    def test_partial_output(self):
        summary.write(
            self.root,
            {
                "rows": [
                    {
                        "project": "<sample>",
                        "mode": "indexed",
                        "build": "test",
                        "trial": 1,
                        "status": "failed",
                    }
                ],
                "errors": ["<error>"],
            },
        )
        html = (self.root / "report.html").read_text()
        self.assertNotIn("<sample>", html)
        self.assertIn("&lt;error&gt;", html)
        self.assertTrue((self.root / "results.csv").is_file())
