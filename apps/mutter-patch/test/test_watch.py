import lzma
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent.parent))
import watch


class Order(unittest.TestCase):
    def test_older_before_newer(self) -> None:
        for old, new in (
            ("46.2-1ubuntu0.24.04.9", "46.2-1ubuntu0.24.04.18"),
            ("46.0-1ubuntu9", "46.2-1ubuntu0.24.04.18"),
            ("50.1-0ubuntu2", "50.1-0ubuntu2.6"),
            ("48.7-0+deb13u1", "48.7-0+deb13u2"),
            ("48.7-0+deb13u1", "48.8-1~deb13u1"),
            ("48.8-1~deb13u1", "48.8-1"),
            ("50.6-2", "50.6.1-1"),
            ("49.1-2", "49.1.1-1"),
            ("50.9-1", "50.10-1"),
            ("51~rc-1", "51.0-1"),
            ("51.2", "51.2.1"),
        ):
            with self.subTest(old=old, new=new):
                self.assertLess(watch.order(old), watch.order(new))

    def test_newest(self) -> None:
        self.assertIsNone(watch.newest("50.6-2", []))
        self.assertIsNone(watch.newest("50.6-2", [("50.6-2", "stable"), ("50.1-1", "stable")]))
        offers = [("50.7-1", "testing"), ("50.10-1", "pending"), ("50.6-2", "stable")]
        self.assertEqual(watch.newest("50.6-2", offers), ("50.10-1", "pending"))


class Debian(unittest.TestCase):
    def test_security_entry(self) -> None:
        other = "Package: mutter-x\nVersion: 9-1\n"
        ours = "Package: mutter\nBinary: a,\n b\nVersion: 48.7-0+deb13u2\n"
        text = f"{other}\n{ours}"
        self.assertEqual(watch.source_version(lzma.compress(text.encode())), "48.7-0+deb13u2")

    def test_no_security_entry(self) -> None:
        packed = lzma.compress(b"Package: ark\nVersion: 1-1\n")
        self.assertIsNone(watch.source_version(packed))

    def test_rebuild_is_not_a_new_source(self) -> None:
        found = {"stable": {"48.7-0+deb13u1+b1": {"source_version": "48.7-0+deb13u1"}}}
        self.assertEqual(watch.debian_offers(found), [("48.7-0+deb13u1", "stable")])


class Pins(unittest.TestCase):
    def test_every_system_has_one(self) -> None:
        for system in ("ubuntu-24.04", "ubuntu-26.04", "debian-13"):
            self.assertRegex(watch.pinned(system), r"^\d+\.\d+-\d")

    def test_unknown_system(self) -> None:
        with self.assertRaises(LookupError):
            watch.pinned("ubuntu-25.10")


if __name__ == "__main__":
    unittest.main()
