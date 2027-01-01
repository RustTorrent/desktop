import lzma
import os
from pathlib import Path, PureWindowsPath
import re
import tempfile
import unittest
import zipfile

from media_engine import PROJECT, selects_plugin
from prepare_vlc import MEDIA, VERSION, install_files, plugin_index, runtime_file, stage_run_dir, verify_installation


class MediaPackageTests(unittest.TestCase):
    def test_pinned_index_registers_the_exact_selected_windows_modules(self):
        index = lzma.decompress((PROJECT / "media" / f"windows-x64-{VERSION}-plugins.dat.xz").read_bytes())
        # Cache strings are NUL-terminated and use Windows path separators.
        names = re.findall(rb"[ -~]+_plugin\.dll\x00", index)
        modules = {PureWindowsPath(name[:-1].decode("ascii")).as_posix() for name in names}
        self.assertEqual(len(modules), len(names))
        self.assertIn("codec/libavcodec_plugin.dll", modules)
        self.assertIn("access/libimem_plugin.dll", modules)
        self.assertIn("stream_out/libstream_out_smem_plugin.dll", modules)
        self.assertTrue(all(selects_plugin(path, "windows_x64") for path in modules))
        self.assertEqual(plugin_index(modules), index)
        missing = modules - {"codec/libavcodec_plugin.dll"}
        unexpected = "codec/libunexpected_plugin.dll"
        for wrong in (missing, modules | {unexpected}, missing | {unexpected}):
            with self.assertRaisesRegex(ValueError, "Regenerate"):
                plugin_index(wrong)

    def test_only_the_prepared_index_reaches_the_installed_plugin_directory(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            prepared = root / "prepared"
            source = prepared / "plugins/plugins.dat"
            source.parent.mkdir(parents=True)
            source.write_bytes(b"prepared index")
            self.assertFalse(runtime_file(source.relative_to(prepared)))
            payload = list(install_files(prepared))
            self.assertEqual(payload, [(source, MEDIA / "plugins/plugins.dat")])
            app = root / "app"
            installed = app / payload[0][1]
            installed.parent.mkdir(parents=True)
            (app / "rusttorrent.exe").touch()
            with self.assertRaisesRegex(ValueError, "Missing installed file"):
                verify_installation(app, payload)
            installed.write_bytes(source.read_bytes())
            verify_installation(app, payload)
            installed.write_bytes(b"different index")
            with self.assertRaisesRegex(ValueError, "differs from the original"):
                verify_installation(app, payload)

    def test_raw_archives_and_java_tools_are_rejected_in_prepared_payload(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            for name in ("sources.tar.xz", "plugins/access/menu.jar", "plugins/codec/debug.pdb",
                         "vlc-cache-gen.exe", "plugins.dat", "plugins/codec/plugins.dat", "plugins/plugins.dat.xz"):
                with self.subTest(name=name):
                    path = root / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.touch()
                    with self.assertRaises(ValueError):
                        list(install_files(root))
                    path.unlink()

    def test_upgrade_discards_only_known_files_and_preserves_linked_user_data(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            app = root / "app"
            legacy = app / "vlc"
            legacy.mkdir(parents=True)
            obsolete = legacy / "vlc.exe"
            archive = root / "provider.zip"
            with zipfile.ZipFile(archive, "w") as original:
                original.writestr(f"vlc-{VERSION}/vlc.exe", b"published")
            source = root / "new-core"
            source.write_bytes(b"new")
            payload = [(source, MEDIA / "libvlccore.dll")]
            target = app / payload[0][1]
            target.parent.mkdir(parents=True)
            private = root / "unrelated"
            private.write_bytes(b"original")
            os.link(private, target)
            obsolete.write_bytes(b"modified")
            with self.assertRaises(ValueError):
                stage_run_dir(app, payload, archive)
            self.assertEqual(obsolete.read_bytes(), b"modified")
            self.assertEqual(target.read_bytes(), b"original")
            obsolete.write_bytes(b"published")
            stage_run_dir(app, payload, archive)
            self.assertFalse(legacy.exists())
            self.assertEqual(target.read_bytes(), b"new")
            self.assertEqual(private.read_bytes(), b"original")


if __name__ == "__main__":
    unittest.main()
