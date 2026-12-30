import unittest
from coding_trial import TASKS, case_set, longest, oracle_prime, score_lines, wrapper


class TrialTests(unittest.TestCase):
    def test_oracles(self):
        self.assertEqual(longest([1, 1, 2, 2, 2, 1, 1, 1]), 3)
        self.assertTrue(oracle_prime(999983))
        self.assertFalse(oracle_prime(49))
        self.assertFalse(oracle_prime(-1))

    def test_reproducibility_and_scoring(self):
        for task in TASKS:
            cases = case_set(task, 17, 10)
            self.assertEqual(cases, case_set(task, 17, 10))
            self.assertNotEqual(cases, case_set(task, 18, 10))
            output = "\n".join(line for _, expected in cases for line in expected)+"\n"
            self.assertEqual(score_lines(cases, output), len(cases))
            self.assertEqual(score_lines(cases, output+"extra\n"), 0)
            self.assertTrue(wrapper(cases).startswith("mod solution\nfn main()"))

    def test_partial_cases(self):
        self.assertEqual(score_lines([("", ["1", "2"]), ("", ["3"])], "1\n9\n3\n"), 1)


if __name__ == "__main__":
    unittest.main()
