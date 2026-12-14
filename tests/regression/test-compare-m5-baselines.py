"""Tests for the M5 CPU environment comparison boundary."""
import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("compare_m5", Path(__file__).with_name("compare-m5-baselines.py"))
m5 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m5)


class TestCPUContract(unittest.TestCase):
    def setUp(self):
        self.cpu = ("Architecture: x86_64\nModel name: test CPU\nCPU(s): 16\n"
                    "CPU(s) scaling MHz: 80%\nCPU MHz: 3500.0\n"
                    "CPU max MHz: 5000\nCPU min MHz: 1000\n")

    def test_instantaneous_observations_retained(self):
        updated = self.cpu.replace("80%", "90%").replace("3500.0", "4200.0")
        result = m5.cpu_contract(self.cpu, updated)
        self.assertFalse(result["instantaneous_readings_equal"])
        self.assertEqual(result["baseline"]["CPU MHz"], "3500.0")
        self.assertEqual(result["candidate"]["CPU(s) scaling MHz"], "90%")
        self.assertTrue(m5.cpu_contract(self.cpu, self.cpu)["instantaneous_readings_equal"])

    def test_hardware_and_frequency_limits_remain_strict(self):
        for changed in (self.cpu.replace("test CPU", "other CPU"),
                        self.cpu.replace("CPU(s): 16", "CPU(s): 8"),
                        self.cpu.replace("CPU max MHz: 5000", "CPU max MHz: 4000"),
                        self.cpu.replace("CPU min MHz: 1000", "CPU min MHz: 800"),
                        self.cpu.replace("CPU MHz: 3500.0\n", ""),
                        self.cpu + "CPU MHz: 4000\n"):
            with self.subTest(changed=changed), self.assertRaises(ValueError):
                m5.cpu_contract(self.cpu, changed)

    def test_missing_cpu_evidence_is_not_comparable(self):
        with self.assertRaises(ValueError):
            m5.cpu_contract("", "")


class TestAllocatorContract(unittest.TestCase):
    def test_legacy_and_equal_allocator(self):
        self.assertEqual(m5.allocator_contract({}, {})["name"], "legacy-unrecorded")
        meta = {"allocator": {"name": "mimalloc", "versions": {"mimalloc": "0.1.52"}}}
        self.assertEqual(m5.allocator_contract(meta, meta), meta["allocator"])

    def test_mixed_or_changed_allocator_rejected(self):
        current = {"allocator": {"name": "mimalloc", "versions": {"mimalloc": "0.1.52"}}}
        for old in ({}, {"allocator": {"name": "system"}},
                    {"allocator": {"name": "mimalloc", "versions": {"mimalloc": "0.1.51"}}}):
            with self.subTest(old=old), self.assertRaises(ValueError):
                m5.allocator_contract(old, current)


if __name__ == "__main__":
    unittest.main()
