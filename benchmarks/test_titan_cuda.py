"""CPU-only checks for the independent oracle and Q8 preprocessing.

GPU tests require the explicit Titan benchmark on actual NVIDIA hardware.
"""
import unittest
try:
    import numpy as np
    import titan_cuda as titan
except ModuleNotFoundError:
    np = None


@unittest.skipIf(np is None, "NumPy not installed")
class TitanMathTests(unittest.TestCase):
    def test_group_mapping_and_softmax(self):
        keys = np.zeros((2, 2, 1), np.float32)
        values = np.array([[[1], [3]], [[10], [14]]], np.float32)
        result = titan.reference(keys, values, np.zeros((4, 1), np.float32))
        np.testing.assert_allclose(result.ravel(), [2, 2, 12, 12])

    def test_quantize_zero_and_extreme(self):
        row = np.array([[[0, 0, 0], [-1, 1, 0], [1e-40, 0, -1e-40]]], np.float32)
        values, scales = titan.quantize(row)
        self.assertEqual(scales[0, 0], 1.0)
        self.assertTrue((scales > 0).all())
        np.testing.assert_array_equal(values[0, 1], [-127, 127, 0])
        self.assertTrue(np.isfinite(values.astype(np.float32) * scales[..., None]).all())

    def test_large_scores_are_stable(self):
        keys = np.array([[[1000, 1000], [-1000, -1000]]], np.float32)
        values = np.array([[[1, 2], [3, 4]]], np.float32)
        result = titan.reference(keys, values, np.array([[1000, 1000]], np.float32))
        np.testing.assert_allclose(result, [[1, 2]])


if __name__ == "__main__":
    unittest.main()
