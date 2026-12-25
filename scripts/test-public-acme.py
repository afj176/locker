"""Offline checks for the public ACME drill's failure conditions."""
from argparse import Namespace
from contextlib import redirect_stdout
from importlib import import_module
from io import StringIO
import json
import unittest
from unittest.mock import patch

client = import_module("check-public-acme")
HOST = "demo.example.org"
IP = "192.0.2.10"
LEAF = "1" * 64
OTHER = "2" * 64


class ProbeTests(unittest.TestCase):
    def test_dns_rejects_unexpected_or_nonpublic_addresses(self):
        with patch.object(client.socket, "getaddrinfo", return_value=[(None,) * 4 + (("1.1.1.1", 443),)]):
            for addr, expected in (("127.0.0.1", set()), ("::1", set()), ("1.1.1.1", {IP}),
                                   ("8.8.8.8", set())):
                with self.subTest(addr=addr), patch.object(client, "records", return_value=[(1, addr)]):
                    with self.assertRaises(ValueError):
                        client.resolve(HOST, expected)

    def test_nonce_must_stay_on_staging(self):
        with patch.object(client, "fetch", return_value={"newNonce": "https://example.org/acme/new-nonce"}) as fetch:
            with self.assertRaises(ValueError):
                client.directory()
            fetch.assert_called_once_with(client.STAGING, "/directory")

    @staticmethod
    def responses(second=LEAF):
        body = json.dumps({"host": HOST, "path": "/", "node": "atlas"}).encode()
        return [
            ({"status": 404, "gateway": "north"}, b""),
            ({"status": 308, "gateway": "north", "location": f"https://{HOST}/"}, b""),
            ({"status": 200, "gateway": "north", "sha256": LEAF}, body),
            ({"status": 200, "gateway": "south", "sha256": second}, body),
        ]

    def test_shared_certificate_and_failover(self):
        with patch.object(client.time, "sleep"), patch.object(client, "request", side_effect=self.responses()):
            result = client.probe(HOST, IP, object(), {"north", "south"})
            self.assertEqual(result["gateways"], ["north", "south"])
        with patch.object(client, "request", side_effect=self.responses()[:3]):
            self.assertEqual(client.probe(HOST, IP, object(), {"north"})["sha256"], LEAF)

    def test_bad_challenge_redirect_stale_gateway_or_wrong_leaf_fails(self):
        for index, field, value in ((0, "status", 308), (1, "location", "https://example.org/"),
                                    (3, "gateway", "west"), (3, "sha256", OTHER)):
            rows = self.responses()
            rows[index][0][field] = value
            with self.subTest(field=field), patch.object(client.time, "sleep"), \
                    patch.object(client, "request", side_effect=rows), self.assertRaises(ValueError):
                client.probe(HOST, IP, object(), {"north", "south"})

    def test_only_dedicated_hosts_and_expected_fingerprints(self):
        args = Namespace(host=HOST, address=[IP], gateway=["north"], ca="test.pem",
                         previous_leaf=None, expect_leaf=LEAF, dns_only=False)
        with redirect_stdout(StringIO()), patch.object(client, "directory", return_value=200), \
                patch.object(client, "resolve", return_value={"addresses": [IP]}), \
                patch.object(client.ssl, "create_default_context") as context, \
                patch.object(client, "probe", return_value={"sha256": LEAF}):
            client.check(args)
            context.assert_called_once_with(cafile="test.pem")
            args.expect_leaf = OTHER
            with self.assertRaisesRegex(ValueError, "Unexpected certificate"):
                client.check(args)
            args.expect_leaf, args.previous_leaf = None, LEAF
            with self.assertRaisesRegex(ValueError, "has not rotated"):
                client.check(args)
            args.previous_leaf = OTHER
            client.check(args)
            for args.host in ("locker.wiki", "www.locker.wiki"):
                with self.assertRaisesRegex(ValueError, "dedicated"):
                    client.check(args)


if __name__ == "__main__":
    unittest.main()
