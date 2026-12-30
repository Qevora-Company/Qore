import unittest
from language_compare import oracle, source, summary


class LanguageCompareTests(unittest.TestCase):
    def test_oracle_known_checksums(self):
        self.assertEqual(oracle("lcg", 1), 337898)
        self.assertEqual(oracle("gcd", 1), 1)

    def test_same_integer_iterations(self):
        for lang in ("qore", "rust", "blood"):
            for work in ("lcg", "gcd"):
                text = source(lang, work, 123)
                self.assertIn("< 123", text)
                self.assertIn("48271", text)
                self.assertIn("2147483647", text)
                self.assertNotIn("INIT", text)
                self.assertNotIn("WHILE", text)
                self.assertNotIn("RETURN", text)

    def test_summary(self):
        self.assertEqual(summary([1, 3, 2])["median_ms"], 2)


if __name__ == "__main__":
    unittest.main()
