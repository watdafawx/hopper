"""Tests for shared jars on the mailbox, against a real server on a loopback
port (127.0.0.1, a free port, a temp folder). Nothing talks to the public
relay.

    python -B -m unittest relay/test_hopper_mailbox_jars.py -v

Every check in the jar routes is its own function in hopper_mailbox.py. With
JAR_MUTATE=1 the last test switches each one off in turn and shows that at
least one test here fails without it (it takes a couple of minutes):

    JAR_MUTATE=1 python -B -m unittest relay.test_hopper_mailbox_jars.JarMutationTest -v
"""

import hashlib
import http.client
import io
import json
import os
import socket
import sys
import threading
import time
import tracemalloc
import unittest
import urllib.error
import urllib.request
import zipfile
from urllib.parse import urlencode

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import hopper_mailbox as mb  # noqa: E402
from test_hopper_mailbox import CONSTS, Client, Relay  # noqa: E402

JAR_CONSTS = [
    "JARS_ON", "JAR_DIR", "JAR_BLOCKLIST", "JAR_MAX_BYTES", "JAR_SENDER_BYTES", "JAR_SENDER_COUNT",
    "JAR_SERVICE_BYTES", "JAR_SERVICE_COUNT", "JAR_MIN_FREE", "JAR_HOLD_SECS", "JAR_UPLOADS_PER_HOUR",
    "JAR_UPLOADS_PER_HOUR_IP", "JAR_DOWNLOADS_PER_HOUR", "JAR_TRANSFERS", "JAR_TRANSFERS_PER_USER",
    "JAR_MIN_RATE", "JAR_PART_TTL", "JAR_STATUS_PER_HOUR", "JAR_ANSWER_KEEP_SECS", "JAR_ANSWERS_PER_OWNER", "now",
]


def sha(b):
    return hashlib.sha256(b).hexdigest()


def make_jar(size=2000, seed=0):
    """A small mod jar of about `size` bytes (stored, so the size holds)."""
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", zipfile.ZIP_STORED) as z:
        z.writestr("fabric.mod.json", '{"schemaVersion":1,"id":"test%d","version":"1.0.0"}' % seed)
        z.writestr("data.bin", bytes((seed + i) % 251 for i in range(max(0, size - 300))))
    return buf.getvalue()


class JarBase(unittest.TestCase):
    def setUp(self):
        self._saved = {n: getattr(mb, n) for n in CONSTS + JAR_CONSTS}
        mb.REGISTER_PER_HOUR = 1000
        mb.JARS_ON = True
        mb.JAR_DIR = ""
        mb.JAR_BLOCKLIST = ""
        mb.JAR_MIN_FREE = 0
        self.relay = Relay()
        self.mia = Client(self.relay, "hopper-test-mia")
        self.noah = Client(self.relay, "hopper-test-noah")
        self.kit = Client(self.relay, "hopper-test-kit")
        self.zed = Client(self.relay, "hopper-test-zed")
        self.mia.befriend(self.noah)
        self.mia.befriend(self.kit)
        self.mia.befriend(self.zed)
        self.crew = self.group(self.mia, [self.noah, self.kit], "Crew")
        self.other = self.group(self.mia, [self.zed], "Other")

    def tearDown(self):
        self.relay.close()
        for n, v in self._saved.items():
            setattr(mb, n, v)

    def group(self, owner, members, name):
        gid = owner.post("/v1/groups", {"name": name, "members": [m.id for m in members]})["group"]["id"]
        for m in members:
            m.post("/v1/groups/%s/accept" % gid)
        return gid

    # -- the wire, by hand, so framing can be wrong on purpose
    def put(self, who, data, groups, id=None, length="auto", send=True, headers=()):
        """PUT a jar. Returns (status, json body or {}, closed)."""
        q = urlencode([("group", g) for g in groups])
        path = "/v1/jars/%s?%s" % (id if id is not None else sha(data), q)
        c = http.client.HTTPConnection("127.0.0.1", self.relay.port, timeout=10)
        try:
            c.putrequest("PUT", path)
            if who is not None:
                c.putheader("Authorization", "Bearer " + who.token)
            c.putheader("Content-Type", "application/octet-stream")
            if length == "auto":
                c.putheader("Content-Length", str(len(data)))
            elif length is not None:
                c.putheader("Content-Length", str(length))
            for k, v in headers:
                c.putheader(k, v)
            c.endheaders()
            if send:
                try:
                    c.send(data)
                except OSError:
                    pass
            r = c.getresponse()
            body = r.read()
            closed = r.getheader("Connection", "").lower() == "close"
            try:
                out = json.loads(body) if body else {}
            except ValueError:
                out = {"raw": body}
            return r.status, out, closed
        finally:
            c.close()

    def get(self, who, h, group):
        """GET a jar. Returns (status, headers, body bytes)."""
        req = urllib.request.Request("%s/v1/jars/%s?group=%s" % (self.relay.url, h, group))
        if who is not None:
            req.add_header("Authorization", "Bearer " + who.token)
        try:
            with urllib.request.urlopen(req, timeout=10) as r:
                return r.status, r.headers, r.read()
        except urllib.error.HTTPError as e:
            return e.code, e.headers, e.read()

    def get_in_chunks(self, who, h, group, chunk=64 * 1024):
        """GET a jar 64 KB at a time and hand back (length, sha256), never
        the bytes, so the test's own client adds a flat amount of memory and
        not a copy of the jar."""
        c = http.client.HTTPConnection("127.0.0.1", self.relay.port, timeout=10)
        try:
            c.putrequest("GET", "/v1/jars/%s?group=%s" % (h, group))
            if who is not None:
                c.putheader("Authorization", "Bearer " + who.token)
            c.endheaders()
            r = c.getresponse()
            if r.status != 200:
                return r.status, r.read()
            buf = bytearray(chunk)
            view = memoryview(buf)
            d = hashlib.sha256()
            total = 0
            while True:
                got = r.readinto(view)
                if not got:
                    break
                d.update(view[:got])
                total += got
            return r.status, (total, d.hexdigest())
        finally:
            c.close()

    def ok_put(self, who, data, groups):
        st, body, _ = self.put(who, data, groups)
        self.assertEqual(st, 200, body)
        return body

    def files(self):
        d = mb.jar_dir()
        return sorted(os.listdir(d))

    def held(self, h):
        return h in mb.state["jars"] and os.path.exists(os.path.join(mb.jar_dir(), h))


class JarTest(JarBase):
    def test_health_says_jars_are_carried(self):
        h = self.mia.get("/v1/health")
        self.assertTrue(h["jars"])
        self.assertEqual(h["jar_max"], 25 * 1024 * 1024)

    def test_a_member_gets_exactly_the_bytes_as_a_download_never_a_page(self):
        jar = make_jar()
        self.ok_put(self.mia, jar, [self.crew])
        st, hd, body = self.get(self.noah, sha(jar), self.crew)
        self.assertEqual(st, 200)
        self.assertEqual(body, jar)
        self.assertEqual(hd["Content-Type"], "application/octet-stream")
        self.assertEqual(hd["X-Content-Type-Options"], "nosniff")
        self.assertTrue(hd["Content-Disposition"].startswith("attachment;"))
        self.assertIn("no-store", hd["Cache-Control"])
        self.assertIn("sandbox", hd["Content-Security-Policy"])

    def test_only_joined_members_of_the_named_group_can_fetch(self):
        jar = make_jar()
        h = sha(jar)
        self.ok_put(self.mia, jar, [self.crew])
        nothing = self.get(self.noah, "0" * 64, self.crew)
        self.assertEqual(nothing[0], 404)
        # A stranger, under the group and under their own.
        self.assertEqual(self.get(self.zed, h, self.crew)[0], 404)
        self.assertEqual(self.get(self.zed, h, self.other)[0], 404)
        # The answer is the same as for a jar that doesn't exist.
        self.assertEqual(self.get(self.zed, h, self.crew)[2], nothing[2])
        # No group named, no token.
        self.assertEqual(self.get(self.noah, h, "")[0], 404)
        self.assertEqual(self.get(None, h, self.crew)[0], 401)
        # Invited but not joined.
        lee = Client(self.relay, "hopper-test-lee")
        self.mia.befriend(lee)
        self.mia.post("/v1/groups/%s" % self.crew, {"add": [lee.id]})
        self.assertEqual(self.get(lee, h, self.crew)[0], 404)
        lee.post("/v1/groups/%s/accept" % self.crew)
        self.assertEqual(self.get(lee, h, self.crew)[0], 200)

    def test_the_id_alone_is_no_key(self):
        # Zed knows the hash of a jar held for Crew and uploads junk under it
        # for his own group: the bytes don't match, and nothing of Mia's
        # reaches him.
        jar = make_jar()
        h = sha(jar)
        self.ok_put(self.mia, jar, [self.crew])
        zg = self.group(self.zed, [], "Zed's")
        st, body, _ = self.put(self.zed, make_jar(seed=9), [zg], id=h)
        self.assertEqual((st, body.get("code")), (400, "bad_bytes"))
        self.assertEqual(self.get(self.zed, h, zg)[0], 404)

    def test_the_sender_must_be_in_every_group_named(self):
        jar = make_jar()
        st, body, _ = self.put(self.noah, jar, [self.crew, self.other])
        self.assertEqual((st, body.get("code")), (404, "not_found"))
        st, body, _ = self.put(self.noah, jar, [])
        self.assertEqual((st, body.get("code")), (400, "no_group"))
        self.assertEqual(self.files(), [])
        self.assertEqual(mb.state["jars"], {})

    def test_the_id_must_be_a_sha256_and_is_the_only_file_name(self):
        jar = make_jar()
        root = os.path.dirname(mb.STATE)
        before = sorted(os.listdir(root))
        for bad in ["..", "state.json", "A" * 64, "g" * 64, "a" * 63, "a" * 65, "%2e%2e", ".part-x"]:
            st, body, _ = self.put(self.mia, jar, [self.crew], id=bad)
            self.assertEqual((st, body.get("code")), (400, "bad_id"), bad)
        self.assertEqual(sorted(os.listdir(root)), before)
        self.assertEqual(self.files(), [])
        self.ok_put(self.mia, jar, [self.crew])
        self.assertEqual(self.files(), [sha(jar)])

    def test_bytes_that_dont_hash_to_the_id_are_thrown_away(self):
        jar = make_jar()
        st, body, _ = self.put(self.mia, jar, [self.crew], id=sha(b"something else"))
        self.assertEqual((st, body.get("code")), (400, "bad_bytes"))
        self.assertEqual(self.files(), [])
        self.assertEqual(mb.state["jars"], {})

    def test_something_that_isnt_a_zip_is_refused(self):
        data = b"#!/bin/sh\necho hi\n" * 10
        st, body, _ = self.put(self.mia, data, [self.crew])
        self.assertEqual((st, body.get("code")), (415, "not_a_jar"))
        self.assertEqual(self.files(), [])
        st, body, _ = self.put(self.mia, b"PK\x03\x04", [self.crew])
        self.assertEqual((st, body.get("code")), (400, "not_a_jar"))

    def test_too_big_is_refused_before_a_byte_is_read(self):
        mb.JAR_MAX_BYTES = 5000
        # Declares one byte over and sends nothing: answered at once, closed.
        t = time.time()
        st, body, closed = self.put(self.mia, b"", [self.crew], id="a" * 64, length=5001, send=False)
        self.assertEqual((st, body.get("code")), (413, "too_large"))
        self.assertTrue(closed)
        self.assertLess(time.time() - t, 2)
        self.assertEqual(os.listdir(mb.jar_dir()), [])

    def test_a_body_without_a_length_is_never_read(self):
        jar = make_jar()
        st, body, closed = self.put(self.mia, jar, [self.crew], length=None, send=False)
        self.assertEqual((st, body.get("code")), (411, "length_required"))
        self.assertTrue(closed)
        st, body, _ = self.put(self.mia, b"", [self.crew], id=sha(jar), length=None, send=False,
                               headers=[("Transfer-Encoding", "chunked")])
        self.assertEqual((st, body.get("code")), (400, "bad_framing"))
        self.assertEqual(self.files(), [])

    def test_a_token_is_needed_before_anything_is_read(self):
        st, body, closed = self.put(None, b"", [self.crew], id="a" * 64, length=4000, send=False)
        self.assertEqual(st, 401)
        self.assertTrue(closed)

    def test_an_upload_that_stops_short_leaves_nothing(self):
        jar = make_jar(4000)
        s = socket.create_connection(("127.0.0.1", self.relay.port), timeout=5)
        head = ("PUT /v1/jars/%s?group=%s HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer %s\r\n"
                "Content-Length: %d\r\n\r\n" % (sha(jar), self.crew, self.mia.token, len(jar)))
        s.sendall(head.encode() + jar[:1000])
        deadline = time.time() + 5
        while time.time() < deadline and not any(f.startswith(".part-") for f in os.listdir(mb.jar_dir())):
            time.sleep(0.02)  # polls for the upload to start; no event to wait on
        s.close()
        deadline = time.time() + 5
        while time.time() < deadline and os.listdir(mb.jar_dir()):
            time.sleep(0.02)
        self.assertEqual(os.listdir(mb.jar_dir()), [])
        self.assertEqual(mb.state["jars"], {})
        self.assertEqual(mb._jar_live["reserved"], {})
        self.assertEqual(mb._jar_live["slots_total"], 0)

    def test_one_sender_may_not_hold_more_than_their_share(self):
        mb.JAR_SENDER_BYTES = 5000
        a, b, c = make_jar(2000, 1), make_jar(2000, 2), make_jar(2000, 3)
        self.ok_put(self.mia, a, [self.crew])
        self.ok_put(self.mia, b, [self.crew])
        st, body, _ = self.put(self.mia, c, [self.crew])
        self.assertEqual((st, body.get("code")), (409, "sender_full"))
        # The same jar again (to another group) costs nothing; another
        # sender is not affected.
        self.ok_put(self.mia, a, [self.other])
        self.ok_put(self.noah, c, [self.crew])
        mb.JAR_SENDER_BYTES = 10 ** 9
        mb.JAR_SENDER_COUNT = 2
        st, body, _ = self.put(self.mia, make_jar(2000, 4), [self.crew])
        self.assertEqual((st, body.get("code")), (409, "sender_full"))

    def test_the_whole_service_has_a_cap(self):
        mb.JAR_SERVICE_BYTES = 3000
        self.ok_put(self.mia, make_jar(2000, 1), [self.crew])
        st, body, _ = self.put(self.noah, make_jar(2000, 2), [self.crew])
        self.assertEqual((st, body.get("code")), (503, "busy"))
        mb.JAR_SERVICE_BYTES = 10 ** 9
        mb.JAR_MIN_FREE = 10 ** 18
        st, body, _ = self.put(self.noah, make_jar(2000, 3), [self.crew])
        self.assertEqual((st, body.get("code")), (503, "busy"))
        mb.JAR_MIN_FREE = 0
        mb.JAR_SERVICE_COUNT = 1
        st, body, _ = self.put(self.noah, make_jar(2000, 4), [self.crew])
        self.assertEqual((st, body.get("code")), (503, "busy"))

    def test_uploads_an_hour_are_limited_and_failed_ones_count(self):
        mb.JAR_UPLOADS_PER_HOUR = 2
        self.put(self.mia, make_jar(seed=1), [self.crew], id=sha(b"x"))   # bad bytes
        self.ok_put(self.mia, make_jar(seed=2), [self.crew])
        st, body, _ = self.put(self.mia, make_jar(seed=3), [self.crew])
        self.assertEqual((st, body.get("code")), (429, "rate_limited"))
        self.ok_put(self.noah, make_jar(seed=3), [self.crew])

    def test_uploads_are_limited_per_address_too(self):
        mb.JAR_UPLOADS_PER_HOUR_IP = 2
        self.ok_put(self.mia, make_jar(seed=1), [self.crew])
        self.ok_put(self.noah, make_jar(seed=2), [self.crew])
        st, body, _ = self.put(self.kit, make_jar(seed=3), [self.crew])
        self.assertEqual((st, body.get("code")), (429, "rate_limited"))

    def test_downloads_an_hour_are_limited(self):
        mb.JAR_DOWNLOADS_PER_HOUR = 2
        jar = make_jar()
        self.ok_put(self.mia, jar, [self.crew])
        self.assertEqual(self.get(self.noah, sha(jar), self.crew)[0], 200)
        self.assertEqual(self.get(self.noah, sha(jar), self.crew)[0], 200)
        self.assertEqual(self.get(self.noah, sha(jar), self.crew)[0], 429)
        self.assertEqual(self.get(self.kit, sha(jar), self.crew)[0], 200)

    def test_transfers_at_once_are_limited(self):
        mb.JAR_TRANSFERS_PER_USER = 1
        jar = make_jar(4000)
        s = socket.create_connection(("127.0.0.1", self.relay.port), timeout=5)
        try:
            head = ("PUT /v1/jars/%s?group=%s HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer %s\r\n"
                    "Content-Length: %d\r\n\r\n" % (sha(jar), self.crew, self.mia.token, len(jar)))
            s.sendall(head.encode() + jar[:100])
            deadline = time.time() + 5
            while time.time() < deadline and mb._jar_live["slots_total"] == 0:
                time.sleep(0.02)  # waits for the first upload to hold its slot
            st, body, _ = self.put(self.mia, make_jar(seed=5), [self.crew])
            self.assertEqual((st, body.get("code")), (429, "rate_limited"))
            mb.JAR_TRANSFERS = 1
            st, body, _ = self.put(self.noah, make_jar(seed=6), [self.crew])
            self.assertEqual((st, body.get("code")), (503, "busy"))
            # The first one finishes and is kept.
            s.sendall(jar[100:])
            s.settimeout(5)
            self.assertIn(b" 200 ", s.recv(4096))
        finally:
            s.close()
        self.assertTrue(self.held(sha(jar)))

    def test_a_jar_lives_seven_days(self):
        jar = make_jar()
        base = int(time.time())
        mb.now = lambda: base
        self.ok_put(self.mia, jar, [self.crew])
        mb.now = lambda: base + 7 * 86400 - 1
        self.assertEqual(self.get(self.noah, sha(jar), self.crew)[0], 200)
        mb.now = lambda: base + 7 * 86400
        self.assertEqual(self.get(self.noah, sha(jar), self.crew)[0], 404)
        self.assertFalse(self.held(sha(jar)))
        self.assertEqual(self.files(), [])

    def test_it_is_deleted_once_every_member_has_answered(self):
        jar = make_jar()
        h = sha(jar)
        self.ok_put(self.mia, jar, [self.crew])
        self.assertEqual(self.noah.post("/v1/jars/%s/done" % h, {"group": self.crew, "state": "got"}), {"ok": True})
        self.assertTrue(self.held(h))
        r = self.kit.post("/v1/jars/%s/done" % h, {"group": self.crew, "state": "maybe"})
        self.assertEqual(r["status"], 400)
        self.kit.post("/v1/jars/%s/done" % h, {"group": self.crew, "state": "declined"})
        self.assertFalse(self.held(h))
        self.assertEqual(self.files(), [])
        self.assertEqual(self.get(self.noah, h, self.crew)[0], 404)
        # A stranger's answer counts for nothing.
        self.ok_put(self.mia, jar, [self.crew])
        self.assertEqual(self.zed.post("/v1/jars/%s/done" % h, {"group": self.crew, "state": "got"})["status"], 404)
        pending = mb.state["jars"][h]["holds"]["%s/%s" % (self.mia.id, self.crew)]["pending"]
        self.assertEqual(set(pending), {self.noah.id, self.kit.id})

    def test_the_sender_takes_it_back_and_nobody_else_can(self):
        jar = make_jar()
        h = sha(jar)
        self.ok_put(self.mia, jar, [self.crew, self.other])
        self.assertEqual(self.noah.post("/v1/jars/%s/withdraw" % h)["status"], 404)
        self.assertTrue(self.held(h))
        self.mia.post("/v1/jars/%s/withdraw" % h)
        self.assertFalse(self.held(h))
        self.assertEqual(self.get(self.zed, h, self.other)[0], 404)

    def test_leaving_the_group_takes_it_back_and_ends_the_wait(self):
        jar = make_jar()
        h = sha(jar)
        # Noah sends to Crew; Kit leaving means Mia is the only one left to answer.
        self.ok_put(self.noah, jar, [self.crew])
        self.kit.post("/v1/groups/%s/leave" % self.crew)
        self.assertEqual(self.get(self.kit, h, self.crew)[0], 404)
        self.assertTrue(self.held(h))
        self.mia.post("/v1/jars/%s/done" % h, {"group": self.crew, "state": "got"})
        self.assertFalse(self.held(h))
        # The sender leaving takes it with them.
        self.ok_put(self.noah, jar, [self.crew])
        self.noah.post("/v1/groups/%s/leave" % self.crew)
        self.assertFalse(self.held(h))
        self.assertEqual(self.files(), [])

    def test_a_deleted_group_takes_its_jars(self):
        jar = make_jar()
        self.ok_put(self.mia, jar, [self.crew])
        self.mia.post("/v1/groups/%s/delete" % self.crew)
        self.assertFalse(self.held(sha(jar)))
        self.assertEqual(self.files(), [])
        # A group nobody else joined: there is no one to answer, so only the
        # group's end (or the seven days) takes it.
        solo = self.group(self.mia, [], "Solo")
        self.ok_put(self.mia, jar, [solo])
        self.assertTrue(self.held(sha(jar)))
        self.mia.post("/v1/groups/%s/delete" % solo)
        self.assertFalse(self.held(sha(jar)))
        self.assertEqual(self.files(), [])

    def test_the_takedown_list_removes_and_refuses(self):
        jar = make_jar()
        h = sha(jar)
        self.ok_put(self.mia, jar, [self.crew])
        path = os.path.join(os.path.dirname(mb.STATE), "jar-blocklist.txt")
        with open(path, "w") as f:
            f.write("# takedown 2026-12-03, ticket 1\n%s  # reason\n" % h.upper())
        self.assertEqual(self.get(self.noah, h, self.crew)[0], 404)
        self.assertFalse(self.held(h))
        st, body, _ = self.put(self.mia, jar, [self.crew])
        self.assertEqual((st, body.get("code")), (451, "blocked"))
        self.assertEqual(self.files(), [])

    def test_the_kill_switch_turns_the_routes_off(self):
        jar = make_jar()
        self.ok_put(self.mia, jar, [self.crew])
        mb.JARS_ON = False
        self.assertFalse(self.mia.get("/v1/health")["jars"])
        st, body, _ = self.put(self.mia, make_jar(seed=2), [self.crew])
        self.assertEqual((st, body.get("code")), (501, "jars_off"))
        self.assertEqual(self.get(self.noah, sha(jar), self.crew)[0], 501)
        self.assertEqual(self.noah.post("/v1/jars/%s/done" % sha(jar), {"group": self.crew, "state": "got"})["status"], 501)

    def test_the_same_jar_to_two_groups_is_one_file_and_a_resend_restarts_the_clock(self):
        jar = make_jar()
        h = sha(jar)
        base = int(time.time())
        mb.now = lambda: base
        self.ok_put(self.mia, jar, [self.crew])
        mb.now = lambda: base + 86400
        r = self.ok_put(self.mia, jar, [self.other])
        self.assertEqual(r["expires"], base + 86400 + 7 * 86400)
        self.assertEqual(self.files(), [h])
        self.assertEqual(self.get(self.zed, h, self.other)[0], 200)
        self.assertEqual(self.get(self.noah, h, self.crew)[0], 200)

    def test_a_restart_keeps_jars_and_clears_leftovers(self):
        jar = make_jar()
        h = sha(jar)
        self.ok_put(self.mia, jar, [self.crew])
        d = mb.jar_dir()
        for name in [".part-deadbeef", "b" * 64]:
            with open(os.path.join(d, name), "wb") as f:
                f.write(b"junk")
        with open(os.path.join(d, "README"), "w") as f:
            f.write("not ours")
        self.relay.srv.shutdown()
        mb.stop_writer()
        mb.state["jars"] = {}
        mb.load()
        self.assertIn(h, mb.state["jars"])
        self.assertEqual(sorted(os.listdir(d)), sorted(["README", h]))

    def test_an_upload_streams_in_flat_memory(self):
        # Both ends run in this process, so tracemalloc sees the test client
        # too. Its copy of a jar is loaded before the measurement starts, and
        # the measured round only sends that buffer and reads the download 64
        # KB at a time: what is left is the server's own peak, and it must
        # not grow with the jar.
        small = make_jar(8 * 1024 * 1024, 7)
        big = make_jar(16 * 1024 * 1024, 8)
        peaks = {}
        tracemalloc.start()
        try:
            for name, jar in (("8 MB", small), ("16 MB", big)):
                tracemalloc.reset_peak()
                base = tracemalloc.get_traced_memory()[0]
                self.ok_put(self.mia, jar, [self.crew])
                st, tail = self.get_in_chunks(self.noah, sha(jar), self.crew)
                peaks[name] = tracemalloc.get_traced_memory()[1] - base
                self.assertEqual(st, 200)
                # The download really was the whole jar, read but not kept.
                self.assertEqual(tail, (len(jar), sha(jar)))
        finally:
            tracemalloc.stop()
        self.assertLess(peaks["8 MB"], 3 * 1024 * 1024, peaks)
        self.assertLessEqual(peaks["16 MB"], peaks["8 MB"] + 1024 * 1024, peaks)


class JarStatusTest(JarBase):
    """GET /v1/jars/<sha>/status: who has answered, for the sender only."""

    def status(self, who, h, group=None):
        """(status, json body) of the status read."""
        q = "" if group is None else "?group=%s" % group
        req = urllib.request.Request("%s/v1/jars/%s/status%s" % (self.relay.url, h, q))
        if who is not None:
            req.add_header("Authorization", "Bearer " + who.token)
        try:
            with urllib.request.urlopen(req, timeout=10) as r:
                return r.status, json.loads(r.read())
        except urllib.error.HTTPError as e:
            return e.code, json.loads(e.read())

    def states(self, who, h, group):
        st, body = self.status(who, h, group)
        self.assertEqual(st, 200, body)
        return {m["name"]: m["state"] for m in body["members"]}

    def answer(self, who, h, group, state):
        self.assertEqual(who.post("/v1/jars/%s/done" % h, {"group": group, "state": state}), {"ok": True})

    def test_health_says_status_is_there(self):
        self.assertTrue(self.mia.get("/v1/health")["jar_status"])
        mb.JARS_ON = False
        self.assertFalse(self.mia.get("/v1/health")["jar_status"])

    def test_the_sender_sees_each_member_pending_got_or_declined(self):
        jar = make_jar()
        h = sha(jar)
        self.ok_put(self.mia, jar, [self.crew])
        self.assertEqual(self.states(self.mia, h, self.crew), {"hopper-test-noah": "pending", "hopper-test-kit": "pending"})
        self.answer(self.noah, h, self.crew, "got")
        self.assertEqual(self.states(self.mia, h, self.crew), {"hopper-test-noah": "got", "hopper-test-kit": "pending"})
        self.answer(self.kit, h, self.crew, "declined")
        self.assertEqual(self.states(self.mia, h, self.crew), {"hopper-test-noah": "got", "hopper-test-kit": "declined"})

    def test_it_says_names_and_answers_and_nothing_else(self):
        jar = make_jar()
        h = sha(jar)
        self.ok_put(self.mia, jar, [self.crew])
        st, body = self.status(self.mia, h, self.crew)
        self.assertEqual(sorted(body), ["at", "members", "ok"])
        for m in body["members"]:
            self.assertEqual(sorted(m), ["id", "name", "state"])
        ids = {m["id"] for m in body["members"]}
        self.assertEqual(ids, {self.noah.id, self.kit.id})
        blob = json.dumps(body)
        for secret in (self.noah.token, self.kit.token, self.mia.token, h):
            self.assertNotIn(secret, blob)

    def test_the_last_answer_is_still_there_after_the_jar_is_deleted_for_a_day(self):
        jar = make_jar()
        h = sha(jar)
        base = int(time.time())
        mb.now = lambda: base
        self.ok_put(self.mia, jar, [self.crew])
        self.answer(self.noah, h, self.crew, "got")
        mb.now = lambda: base + 100
        self.answer(self.kit, h, self.crew, "declined")
        self.assertFalse(self.held(h))
        self.assertEqual(self.get(self.noah, h, self.crew)[0], 404)
        self.assertEqual(self.states(self.mia, h, self.crew), {"hopper-test-noah": "got", "hopper-test-kit": "declined"})
        mb.now = lambda: base + 100 + 86400 - 1
        self.assertEqual(self.status(self.mia, h, self.crew)[0], 200)
        mb.now = lambda: base + 100 + 86400
        self.assertEqual(self.status(self.mia, h, self.crew)[0], 404)
        self.assertEqual(mb.state["jar_answers"], {})

    def test_only_the_sender_can_read_it(self):
        jar = make_jar()
        h = sha(jar)
        self.ok_put(self.mia, jar, [self.crew])
        nothing = self.status(self.mia, "0" * 64, self.crew)
        self.assertEqual(nothing, (404, {"error": "not found", "code": "not_found"}))
        # A member who was asked is not the sender.
        self.assertEqual(self.status(self.noah, h, self.crew), nothing)
        # Nor is a member who sent the same jar to the same group: each sender
        # reads their own answers only.
        self.ok_put(self.noah, jar, [self.crew])
        self.answer(self.mia, h, self.crew, "got")
        self.assertEqual(self.states(self.noah, h, self.crew), {"hopper-test-mia": "got", "hopper-test-kit": "pending"})
        self.assertEqual(self.states(self.mia, h, self.crew), {"hopper-test-noah": "pending", "hopper-test-kit": "pending"})
        # A stranger, and one who asks under a group of their own.
        self.assertEqual(self.status(self.zed, h, self.crew), nothing)
        self.assertEqual(self.status(self.zed, h, self.other), nothing)

    def test_the_wrong_group_or_none_gets_nothing(self):
        jar = make_jar()
        h = sha(jar)
        self.ok_put(self.mia, jar, [self.crew])
        nothing = self.status(self.mia, "0" * 64, self.crew)
        # Mia is in both groups, but the jar was only sent to Crew.
        self.assertEqual(self.status(self.mia, h, self.other), nothing)
        self.assertEqual(self.status(self.mia, h, "0" * 32), nothing)
        self.assertEqual(self.status(self.mia, h, ""), nothing)
        self.assertEqual(self.status(self.mia, h, None), nothing)

    def test_a_bad_id_and_no_token_are_refused(self):
        h = sha(make_jar())
        for bad in ("zz", "%2e%2e", h.upper(), h[:63], "g" * 64):
            st, body = self.status(self.mia, bad, self.crew)
            self.assertEqual((st, body.get("code")), (400, "bad_id"), bad)
        self.assertEqual(self.status(None, h, self.crew)[0], 401)

    def test_a_member_who_is_not_joined_yet_or_any_more_gets_nothing(self):
        jar = make_jar()
        h = sha(jar)
        # Noah sends to Crew; the note outlives the jar by a day, so this is
        # the membership check on its own: once he is out, it is 404.
        self.ok_put(self.noah, jar, [self.crew])
        self.answer(self.mia, h, self.crew, "got")
        self.answer(self.kit, h, self.crew, "got")
        self.assertFalse(self.held(h))
        self.assertEqual(self.status(self.noah, h, self.crew)[0], 200)
        self.noah.post("/v1/groups/%s/leave" % self.crew)
        self.assertIn(h and "%s/%s/%s" % (self.noah.id, self.crew, h), mb.state["jar_answers"])
        self.assertEqual(self.status(self.noah, h, self.crew)[0], 404)

    def test_a_change_of_mind_counts_while_the_jar_is_held(self):
        jar = make_jar()
        h = sha(jar)
        self.ok_put(self.mia, jar, [self.crew])
        self.answer(self.noah, h, self.crew, "declined")
        self.assertEqual(self.states(self.mia, h, self.crew)["hopper-test-noah"], "declined")
        # Kit hasn't answered, so the jar is still held; Noah takes it back.
        self.answer(self.noah, h, self.crew, "got")
        self.assertEqual(self.states(self.mia, h, self.crew)["hopper-test-noah"], "got")

    def test_a_member_who_left_is_not_listed_and_a_late_joiner_is_not_asked(self):
        jar = make_jar()
        h = sha(jar)
        self.ok_put(self.mia, jar, [self.crew])
        self.kit.post("/v1/groups/%s/leave" % self.crew)
        self.assertEqual(self.states(self.mia, h, self.crew), {"hopper-test-noah": "pending"})
        lee = Client(self.relay, "hopper-test-lee")
        self.mia.befriend(lee)
        self.mia.post("/v1/groups/%s" % self.crew, {"add": [lee.id]})
        lee.post("/v1/groups/%s/accept" % self.crew)
        # Lee wasn't asked when it was sent, and saying so changes nothing.
        lee.post("/v1/jars/%s/done" % h, {"group": self.crew, "state": "got"})
        self.assertEqual(self.states(self.mia, h, self.crew), {"hopper-test-noah": "pending"})
        # Everyone who was asked has now answered or left.
        self.answer(self.noah, h, self.crew, "got")
        self.assertEqual(self.states(self.mia, h, self.crew), {"hopper-test-noah": "got"})

    def test_a_resend_asks_again_from_the_start(self):
        jar = make_jar()
        h = sha(jar)
        self.ok_put(self.mia, jar, [self.crew])
        self.answer(self.noah, h, self.crew, "declined")
        self.ok_put(self.mia, jar, [self.crew])
        self.assertEqual(self.states(self.mia, h, self.crew), {"hopper-test-noah": "pending", "hopper-test-kit": "pending"})

    def test_taking_it_back_or_the_group_going_ends_it(self):
        jar = make_jar()
        h = sha(jar)
        self.ok_put(self.mia, jar, [self.crew, self.other])
        self.answer(self.noah, h, self.crew, "got")
        self.mia.post("/v1/jars/%s/withdraw" % h)
        self.assertEqual(self.status(self.mia, h, self.crew)[0], 404)
        self.assertEqual(self.status(self.mia, h, self.other)[0], 404)
        self.assertEqual(mb.state["jar_answers"], {})
        solo = self.group(self.mia, [self.zed], "Solo")
        self.ok_put(self.mia, jar, [solo])
        self.assertEqual(self.status(self.mia, h, solo)[0], 200)
        self.mia.post("/v1/groups/%s/delete" % solo)
        self.assertEqual(self.status(self.mia, h, solo)[0], 404)
        self.assertEqual(mb.state["jar_answers"], {})

    def test_an_unanswered_jar_ends_with_its_seven_days(self):
        jar = make_jar()
        h = sha(jar)
        base = int(time.time())
        mb.now = lambda: base
        self.ok_put(self.mia, jar, [self.crew])
        mb.now = lambda: base + 7 * 86400 - 1
        self.assertEqual(self.status(self.mia, h, self.crew)[0], 200)
        mb.now = lambda: base + 7 * 86400
        self.assertEqual(self.status(self.mia, h, self.crew)[0], 404)
        self.assertEqual(mb.state["jar_answers"], {})

    def test_status_reads_are_limited_per_account_and_misses_count(self):
        mb.JAR_STATUS_PER_HOUR = 3
        jar = make_jar()
        h = sha(jar)
        self.ok_put(self.mia, jar, [self.crew])
        self.assertEqual(self.status(self.mia, h, self.crew)[0], 200)
        self.assertEqual(self.status(self.mia, "0" * 64, self.crew)[0], 404)
        self.assertEqual(self.status(self.mia, h, self.crew)[0], 200)
        self.assertEqual(self.status(self.mia, h, self.crew)[0], 429)
        # Someone else's allowance is their own.
        self.assertEqual(self.status(self.noah, h, self.crew)[0], 404)

    def test_the_kill_switch_turns_status_off(self):
        jar = make_jar()
        self.ok_put(self.mia, jar, [self.crew])
        mb.JARS_ON = False
        st, body = self.status(self.mia, sha(jar), self.crew)
        self.assertEqual((st, body.get("code")), (501, "jars_off"))

    def test_notes_survive_a_restart_and_a_jar_sent_before_them_just_has_none(self):
        jar = make_jar()
        h = sha(jar)
        old = make_jar(seed=5)
        self.ok_put(self.mia, jar, [self.crew])
        self.ok_put(self.mia, old, [self.crew])
        self.answer(self.noah, h, self.crew, "got")
        # A jar that was held before this existed has a hold and no note: it
        # still works for everyone, the sender just has no answers to read.
        del mb.state["jar_answers"]["%s/%s/%s" % (self.mia.id, self.crew, sha(old))]
        mb.mark_dirty()
        self.relay.srv.shutdown()
        mb.stop_writer()
        mb.state["jar_answers"] = {}
        mb.load()
        st, body = mb.jar_status_view(self.mia.id, self.crew, h)
        self.assertEqual(st, 200)
        self.assertEqual({m["name"]: m["state"] for m in body["members"]}, {"hopper-test-noah": "got", "hopper-test-kit": "pending"})
        self.assertEqual(mb.jar_status_view(self.mia.id, self.crew, sha(old))[0], 404)
        self.assertTrue(self.held(sha(old)))

    def test_one_sender_keeps_only_so_many_notes_the_answered_ones_go_first(self):
        mb.JAR_ANSWERS_PER_OWNER = 2
        a, b, c = make_jar(seed=11), make_jar(seed=12), make_jar(seed=13)
        self.ok_put(self.mia, a, [self.crew])
        self.answer(self.noah, sha(a), self.crew, "got")
        self.answer(self.kit, sha(a), self.crew, "got")
        self.ok_put(self.mia, b, [self.crew])
        self.ok_put(self.mia, c, [self.crew])
        self.assertEqual(self.status(self.mia, sha(a), self.crew)[0], 404)
        self.assertEqual(self.status(self.mia, sha(b), self.crew)[0], 200)
        self.assertEqual(self.status(self.mia, sha(c), self.crew)[0], 200)
        self.assertEqual(len(mb.state["jar_answers"]), 2)

    def test_the_old_routes_answer_exactly_as_before(self):
        # An older desktop never asks for status; what it does is unchanged.
        jar = make_jar()
        h = sha(jar)
        self.ok_put(self.mia, jar, [self.crew])
        self.assertEqual(self.get(self.noah, h, self.crew)[0], 200)
        self.assertEqual(self.noah.post("/v1/jars/%s/done" % h, {"group": self.crew, "state": "got"}), {"ok": True})
        pending = mb.state["jars"][h]["holds"]["%s/%s" % (self.mia.id, self.crew)]["pending"]
        self.assertEqual(pending, [self.kit.id])
        self.assertEqual(self.mia.post("/v1/jars/%s/withdraw" % h), {"ok": True})
        self.assertFalse(self.held(h))


# Each check switched off: what "off" means for it.
GUARD_STUBS = {
    "jar_bad_id": lambda sha: None,
    "jar_check_length": lambda n: None,
    "jar_check_groups": lambda uid, gids: None,
    "jar_blocklist": lambda: frozenset(),
    "jar_check_room": lambda uid, sha, n: None,
    "jar_check_rate": lambda uid, ip, upload: None,
    "jar_take_slot": lambda uid: None,
    "jar_check_hash": lambda sha, digest: None,
    "jar_check_magic": lambda head: None,
    "jar_expired": lambda j, t: False,
    "jar_can_fetch": lambda uid, gid, sha: mb.state["jars"].get(sha),
    "jar_hold_finished": lambda h: False,
    "jar_headers": lambda handler, size, sha: handler.send_header("Content-Length", str(size)),
    "jar_forget_member": lambda gid, m: None,
    "jar_forget_group": lambda gid: None,
    # Who answered (JarStatusTest): each of these switched off must fail a test.
    "jar_status_member": lambda uid, gid: mb.state["groups"].get(gid),
    "jar_status_record": lambda uid, gid, sha: next((n for k, n in mb.state["jar_answers"].items() if k.endswith("/" + sha)), None),
    "jar_check_status_rate": lambda uid: None,
    "jar_answers_start": lambda owner, gid, sha, members, t: None,
    "jar_answer_note": lambda owner, gid, sha, uid, answer: None,
    "jar_answer_finish": lambda owner, gid, sha: None,
    "jar_answers_sweep": lambda t: False,
}


@unittest.skipUnless(os.environ.get("JAR_MUTATE") == "1", "set JAR_MUTATE=1 (takes a couple of minutes)")
class JarMutationTest(unittest.TestCase):
    def test_every_check_is_needed(self):
        loader = unittest.TestLoader()
        report = []
        for name, stub in GUARD_STUBS.items():
            real = getattr(mb, name)
            setattr(mb, name, stub)
            try:
                suite = unittest.TestSuite([loader.loadTestsFromTestCase(JarTest), loader.loadTestsFromTestCase(JarStatusTest)])
                res = unittest.TextTestRunner(stream=io.StringIO(), verbosity=0).run(suite)
            finally:
                setattr(mb, name, real)
            failed = sorted(t.id().rsplit(".", 1)[1] for t, _ in res.failures + res.errors)
            report.append((name, failed))
        sys.stderr.write("\n| Check off | Tests that fail |\n|---|---|\n")
        for name, failed in report:
            sys.stderr.write("| %s | %s |\n" % (name, ", ".join(failed) or "NONE"))
        self.assertEqual([n for n, f in report if not f], [])


if __name__ == "__main__":
    unittest.main()
