#!/usr/bin/env python3
"""Unit tests for scripts/hwsim.py (no root or kernel module needed)."""

import struct
import unittest

import hwsim


class HwsimTests(unittest.TestCase):
    def test_nla_roundtrip(self):
        raw = (
            hwsim.nla_u32(hwsim.HWSIM_ATTR_CHANNELS, 1)
            + hwsim.nla_i32(hwsim.HWSIM_ATTR_SIGNAL, -67)
            + hwsim.nla_u64(hwsim.HWSIM_ATTR_COOKIE, 0x1122334455667788)
            + hwsim.nla_str(hwsim.CTRL_ATTR_FAMILY_NAME, "MAC80211_HWSIM")
        )
        attrs = hwsim.parse_attrs(raw)
        self.assertEqual(struct.unpack("I", attrs[hwsim.HWSIM_ATTR_CHANNELS])[0], 1)
        self.assertEqual(struct.unpack("i", attrs[hwsim.HWSIM_ATTR_SIGNAL])[0], -67)
        self.assertEqual(struct.unpack("Q", attrs[hwsim.HWSIM_ATTR_COOKIE])[0], 0x1122334455667788)
        self.assertEqual(attrs[hwsim.CTRL_ATTR_FAMILY_NAME], b"MAC80211_HWSIM\x00")

    def test_hwsim_addr1_rules(self):
        perm = hwsim.mac_bytes("02:d1:05:10:01:00")
        self.assertEqual(hwsim.hwsim_addr1(perm, explicit_perm=True), perm)
        self.assertEqual(hwsim.hwsim_addr1(perm, explicit_perm=False), hwsim.mac_bytes("42:d1:05:10:01:00"))

    def test_signal_table_symmetric_and_cutoff(self):
        table = hwsim.SignalTable(default_dbm=-45)
        self.assertEqual(table.get("a", "b"), -45)
        self.assertIsNone(table.get("a", "a"))
        table.set("b", "a", -82)
        self.assertEqual(table.get("a", "b"), -82)
        self.assertEqual(table.get("b", "a"), -82)
        table.set("a", "b", -96)
        self.assertIsNone(table.get("a", "b"))
        table.set("a", "b", "off")
        self.assertIsNone(table.get("a", "b"))
        self.assertEqual(table.dump(), {"a:b": "off"})

    def test_frame_router_learns_bssid_and_filters_signal(self):
        radios = {
            "ap": {"name": "ap", "perm": hwsim.mac_bytes("02:00:00:00:01:00"), "addr1": hwsim.mac_bytes("02:00:00:00:01:00")},
            "sta1": {"name": "sta1", "perm": hwsim.mac_bytes("02:00:00:00:02:00"), "addr1": hwsim.mac_bytes("02:00:00:00:02:00")},
            "sta2": {"name": "sta2", "perm": hwsim.mac_bytes("02:00:00:00:03:00"), "addr1": hwsim.mac_bytes("02:00:00:00:03:00")},
        }
        sig = hwsim.SignalTable(default_dbm=-50)
        sig.set("ap", "sta2", "off")
        router = hwsim.FrameRouter(radios, sig)

        def mkframe(da, sa):
            return b"\x80\x00\x00\x00" + hwsim.mac_bytes(da) + hwsim.mac_bytes(sa) + b"\x00" * 10

        # AP sends a broadcast beacon with a virtual BSSID.
        bssid = "02:aa:bb:cc:dd:ee"
        delivered, acked = router.route(radios["ap"]["addr1"], mkframe("ff:ff:ff:ff:ff:ff", bssid), 0)
        self.assertFalse(acked)
        self.assertEqual(delivered, [(radios["sta1"]["addr1"], -50)])

        # sta1 sends unicast to the learned BSSID; delivered only to ap and ACKed.
        sig.set("ap", "sta1", -80)
        delivered, acked = router.route(radios["sta1"]["addr1"], mkframe(bssid, "02:00:00:00:02:00"), 0)
        self.assertTrue(acked)
        self.assertEqual(delivered, [(radios["ap"]["addr1"], -80)])

        # Unicast with NO_ACK is not ACKed.
        delivered, acked = router.route(
            radios["sta1"]["addr1"], mkframe(bssid, "02:00:00:00:02:00"), hwsim.HWSIM_TX_CTL_NO_ACK
        )
        self.assertFalse(acked)
        self.assertEqual(delivered, [(radios["ap"]["addr1"], -80)])


if __name__ == "__main__":
    unittest.main()
