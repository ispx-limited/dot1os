"""python3 -m unittest scripts/home_test.py"""

import unittest

from home import faults, read_look, share


def ping(t, to, ms=1.0):
    return {"t": t, "kind": "ping", "to": to, "ms": ms}


class Faults(unittest.TestCase):
    def where(self, *lines):
        return [where for _, where, _, _ in faults(lines)]

    def test_a_fault_is_placed_at_the_first_step_that_fails(self):
        self.assertEqual(self.where(ping(0, "gateway"), ping(0, "internet")), [])
        self.assertIn("beyond", self.where(ping(0, "provider"), ping(0, "internet", None))[0])
        self.assertIn("in the gateway", self.where(ping(0, "provider", None), ping(0, "internet", None))[0])
        self.assertIn("computer and the gateway", self.where(ping(0, "gateway", None), ping(1, "internet", None))[0])
        name = {"t": 0, "kind": "name", "of": "a.example", "error": "timed out"}
        self.assertIn("names", self.where(ping(0, "internet"), name)[0])

    def test_a_restart_explains_what_was_lost(self):
        up = lambda t, up: {"t": t, "kind": "gateway", "up": up}
        self.assertEqual(self.where(up(0, 500), ping(5, "gateway", None), up(20, 9)), ["the gateway restarted"])


class Look(unittest.TestCase):
    def test_the_files_of_a_gateway_are_read(self):
        look = read_look(
            "=up\n12.5 20.0\n=cpu\ncpu  1 0 2 90 0 3 4 0 0 0\ncpu0 1 0 2 90 0 3 4 0 0 0\n=memory\nMemTotal: 2048 kB\nMemAvailable: 1024 kB\n"
            "=ports\nInter-|  Receive | Transmit\n face |bytes\n  eth0: 10 1 2 3 0 0 0 0 20 1 4 5 0 0 0 0\n=connections\n7\n=end\n"
        )
        self.assertEqual((look["up"], look["used_mb"], look["connections"]), (12.5, 1.0, 7))
        self.assertEqual(look["ports"], {"eth0": {"received": 10, "sent": 20, "errors": 6, "dropped": 8}})
        self.assertEqual(look["cpu"][1][3], 90)
        self.assertEqual(share([10, 0, 0, 90, 0], [0, 0, 0, 0, 0]), 10.0)


if __name__ == "__main__":
    unittest.main()
