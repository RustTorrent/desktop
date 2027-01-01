import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import smoke_windows_settings_layout as settings


class SettingsProgressTests(unittest.TestCase):
    def test_only_a_complete_new_step_resets_the_idle_timeout(self):
        with tempfile.TemporaryDirectory() as temp, patch.object(settings.time, "monotonic") as clock:
            log = Path(temp) / "progress.log"
            clock.return_value = 0
            progress = settings.SettingsProgress(log)
            progress.check()
            clock.return_value = 100
            log.write_bytes("now\tcompact / Conexión\r\n".encode())
            progress.check()
            self.assertEqual(progress.stage, "compact / Conexión")

            with log.open("ab") as stream:
                stream.write(b"later\tqueue / reopen")
            clock.return_value = 219
            progress.check()
            self.assertEqual(progress.last_progress, 100)
            clock.return_value = 220
            with self.assertRaisesRegex(TimeoutError, "No new settings step"):
                progress.check()

            with log.open("ab") as stream:
                stream.write(b"\r\n")
            clock.return_value = 221
            progress.check()
            self.assertEqual(progress.stage, "queue / reopen")
            self.assertEqual(progress.last_progress, 221)

    def test_timeout_reports_last_action_and_keeps_the_native_evidence(self):
        def hit_deadline(app, work, worker, *, options, tick, timeout, helpers):
            (work / "progress.log").write_text("now\tminimum / Open settings section 'Windows'\n")
            (work / "minimum.png").write_bytes(b"captured frame")
            (work / "error.txt").write_text("Original failing assertion before collecting the UI tree")
            raise TimeoutError("Isolated desktop deadline")

        with tempfile.TemporaryDirectory() as temp, patch.object(settings, "run_desktop", hit_deadline):
            destination = Path(temp)
            with self.assertRaisesRegex(TimeoutError, "es/dark: Isolated desktop deadline.*minimum / Open settings") as error:
                settings.capture(Path("rusttorrent.exe"), "es", "dark", destination)
            self.assertIn("Original failing assertion", str(error.exception))
            self.assertIn("minimum /", (destination / "es-dark-progress.log").read_text())
            self.assertEqual((destination / "es-dark-minimum.png").read_bytes(), b"captured frame")
            self.assertFalse((destination / "es-dark-layout.json").exists())

    def test_native_action_timeout_includes_the_window_size_without_a_capture_directory(self):
        def fail_action(app, work, worker, **options):
            (work / "progress.log").write_text("now\tcompact-short / Open settings\n")
            raise RuntimeError("Timeout waiting for the schedule")

        with patch.object(settings, "run_desktop", fail_action):
            with self.assertRaisesRegex(RuntimeError, "Timeout waiting for the schedule.*compact-short / Open settings"):
                settings.capture(Path("rusttorrent.exe"), "es", "dark", None)


if __name__ == "__main__":
    unittest.main()
