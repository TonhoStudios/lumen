"""Offline checks for the generated changelog index."""
import tempfile
import unittest
from pathlib import Path

from changelog_index import update


class ChangelogIndexTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.index = self.root / "README.md"
        for version in ("0.9.0", "0.10.0", "0.10.2", "0.10.10"):
            self.add_version(version)
        update(self.root, "v0.10.2")

    def add_version(self, version):
        folder = self.root / version
        folder.mkdir()
        for lang in ("en", "pt-BR"):
            (folder / f"{lang}.md").write_text(f"# {version}\n", encoding="utf8")

    def test_numeric_order_and_bilingual_links(self):
        rows = [line for line in self.index.read_text(encoding="utf8").splitlines()
                if line.startswith("| 0.")]
        self.assertEqual([line.split()[1] for line in rows],
                         ["0.10.10", "0.10.2", "0.10.0", "0.9.0"])
        self.assertIn("Em desenvolvimento", rows[0])
        self.assertIn("Latest release", rows[1])
        for row in rows:
            for lang in ("en", "pt-BR"):
                self.assertIn(f"({row.split()[1]}/{lang}.md)", row)

    def test_publication_is_idempotent_and_older_retry_cannot_roll_back(self):
        update(self.root, "v0.10.10")
        published = self.index.read_bytes()
        self.assertIn(b"latest-published: 0.10.10", published)
        self.assertNotIn(b"In development", published)
        for tag in ("v0.10.10", "v0.9.0", None):
            update(self.root, tag)
            self.assertEqual(self.index.read_bytes(), published)

    def test_check_detects_new_folder_without_writing(self):
        previous = self.index.read_bytes()
        self.add_version("1.0.0")
        with self.assertRaisesRegex(ValueError, "Stale"):
            update(self.root, check=True)
        self.assertEqual(self.index.read_bytes(), previous)
        update(self.root)
        update(self.root, check=True)
        self.assertIn(b"| 1.0.0 | **In development", self.index.read_bytes())

    def test_missing_translation_or_unknown_release_preserves_index(self):
        previous = self.index.read_bytes()
        with self.assertRaisesRegex(ValueError, "No changelog"):
            update(self.root, "v9.0.0")
        (self.root / "0.10.10/pt-BR.md").unlink()
        with self.assertRaisesRegex(ValueError, "pt-BR"):
            update(self.root)
        self.assertEqual(self.index.read_bytes(), previous)

    def test_malformed_folder_is_rejected(self):
        self.add_version("0.01.0")
        with self.assertRaisesRegex(ValueError, "Invalid changelog version"):
            update(self.root)


if __name__ == "__main__":
    unittest.main()
