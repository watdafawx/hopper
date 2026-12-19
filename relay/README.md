# Hopper mailbox

Pairs Hopper desktops that can't reach each other directly and carries
**share codes**. The one exception is a jar a player chooses to send their
group because it is on no mod site; it is held for at most 7 days (see
"Shared jars"). It runs on the Oracle VM and is published by a
Cloudflare Tunnel as `https://sync.kyuubi.dev`.

## What it stores

- a random id per PC and the **sha256 of its bearer token** (the token
  itself is never kept);
- the friend list and one-time invite codes (15 minutes);
- groups: name, owner, members (each with "said yes" and "keep in step"),
  the latest share code of every pack shared with the group, and which of
  those packs a member follows;
- the latest events per PC (at most 1000 and 2 MB, kept 14 days; share codes
  and revokes 180 days; no files).

State is `/var/lib/hopper-mailbox/state.json`, owned by the
`hopper-mailbox` user, mode 600. Every request that changes anything (a
publish or revoke, a sign-up, pairing, a group change, a profile edit) is
written to it, with fsync and an atomic rename, **before the answer goes
out**: a desktop counts a change as sent once it is answered, so a crash
right after an answer loses nothing. Requests that arrive together share
one write. Nobody's feed shows an event until it is in the file, so no PC
can be ahead of the mailbox after a crash. A background thread still writes
about every 1.5 s for what no request covers (idle clean-up), and once more
when the service stops (SIGTERM). The state format did not change. At
start:

- a file that is there but not valid (bad JSON or encoding, wrong shape) is
  renamed to `state.json.corrupt-<time>` and the service exits with status 78;
- a file that can't be read at all (rights, disk) is **left exactly where it
  is** and the service exits with status 78;
- a file over 48 MB (150% of the 32 MB budget) is **left exactly where it
  is** and the service exits with status 78: it would not fit in the unit's
  512 MB of memory once loaded.

Either way it never starts over on top of real data, and the unit has
`RestartPreventExitStatus=78`, so systemd does not keep retrying that one
(an ordinary crash exits 1 and is restarted after 3 s): look at
`journalctl -u hopper-mailbox`, fix the cause (or restore a copy), then
`systemctl start hopper-mailbox`. Deleting the file resets every account and
pairing (desktops notice, sign up again and tell their player to invite
their friends again):

```bash
sudo rm /var/lib/hopper-mailbox/state.json
sudo systemctl restart hopper-mailbox
```

## API

All routes except `register` and `health` need
`Authorization: Bearer <token>`.

| Route | What |
|---|---|
| `POST /v1/register` | `{name}` → `{id, token}` |
| `POST /v1/profile` | `{name, mc_id, discord_id?}` (`discord_id`: digits, `""` clears it; left out, it stays) |
| `POST /v1/invite` | `{inst?}` → `{code, expires}` (seconds) (one use, 15 min) |
| `POST /v1/join` | `{code}` → `{friend, inst}`; 409 `friends_full` / `their_friends_full` |
| `GET /v1/friends` | `{friends: [{id,name,mc_id,discord_id,online,last_seen}], max}` |
| `POST /v1/remove` | `{id}`; also leaves each other's groups |
| `POST /v1/recipes` | `{to: [ids], groups: [ids], inst, key, name, code, left_out, marks?, configs?}` → `{seq, sent, skipped}`; one event per person |
| `POST /v1/revoke` | `{inst, to: [ids], groups: [ids], reason}` (`unshared` / `deleted`) |
| `GET /v1/recipes?after=N&wait=60&v=2` | `{seq, events}`; long-polls. Without `v=2` only `recipe` events |
| `GET /v1/groups` | groups you own, belong to or are invited to |
| `POST /v1/groups` | `{name, members}` → `{group}` (members must be your friends) |
| `POST /v1/groups/<id>` | owner: `{name?, add?, remove?}` |
| `POST /v1/groups/<id>/delete` | owner |
| `POST /v1/groups/<id>/accept` | invited member says yes; gets the group's packs |
| `POST /v1/groups/<id>/leave` | member (not the owner) |
| `POST /v1/groups/<id>/in-step` | `{on}`: follow what other members follow |
| `POST /v1/groups/<id>/lead` | owner: `{lead}`: the joined member whose changes count, `""` for everyone. Members see `lead` and `lead_seq` on the group |
| `POST /v1/groups/<id>/follow` | `{from, inst}`: tell in-step members you followed a group pack |
| `GET /v1/health` | `{ok:true, v:2, configs:true, jars:true, jar_max, jar_status:true, lead:true}` |
| `PUT /v1/jars/<sha256>?group=<id>[&group=...]` | the jar as the body, `Content-Length` = its size → `{ok, sha256, size, expires}` |
| `GET /v1/jars/<sha256>?group=<id>` | the bytes (`application/octet-stream`, `nosniff`, attachment) |
| `POST /v1/jars/<sha256>/done` | `{group, state: got \| declined}` |
| `POST /v1/jars/<sha256>/withdraw` | the sender takes it back from every group |
| `GET /v1/jars/<sha256>/status?group=<id>` | the sender only: `{ok, members: [{id, name, state: got \| declined \| pending}], at}`; anyone else, or no such jar or group: `404` |

A group is invisible to anyone who isn't in it (404). Until you say yes to
an invitation you see its name and its owner only; once in, other members
who aren't your friends show a name and "joined", with no presence and no
Minecraft id. The protocol, event kinds and limits are in
`design/friends-sync.md`.

## Limits

| What | Limit | Answer |
|---|---|---|
| Request body | 64 KB; no `Transfer-Encoding`, one numeric `Content-Length` | `413` / `400` `bad_framing`, then the connection closes |
| The state's size | 32 MB in all. Share codes (direct or into groups) stop at 75% of it, sign-ups at 100%, so accounts always have the last quarter. A new version of a pack that is not bigger than the one it replaces is always taken | `503` `busy` |
| Accounts | 20000 | `503` `busy` |
| Share codes one sender has waiting, all friends together | 3 MB | `409` `storage_full` |
| Idle accounts | no friends, no groups and nothing for 30 days: forgotten (checked hourly) | |
| Sign-ups | 60 per hour per client address (`CF-Connecting-IP`, else the peer; IPv6 by /64). The place is taken before the body is read | `429` `rate_limited` |
| Wrong invite codes | 10 per 15 min per account, 30 per 15 min per address | `429` `rate_limited` |
| Open invites | 20 per account | `429` `invites_full` |
| Packs shared into groups | 1 MB per account, 64 KB while no one else has joined the group; counted against whoever shares | `409` `storage_full` (`503` `busy` when the state is full) |
| Share code | 20000 bytes; larger is refused, not cut | `413` `too_large` |
| Waiting events | 1000 and 2 MB per PC, 150 per sender as a backstop; a new version of a pack replaces its old event; 14 days (share codes and revokes 180). Full: anything but a `recipe` or `revoke` goes first, then the oldest event of whoever has the most bytes in that queue | oldest dropped |
| Packs a group already had | not queued: read from the group when the new member asks | |
| Long-polls | 3 per account (a 4th ends the oldest, which gets `409` `poll_superseded`); `wait` up to 90 s | |
| Connections | 2000 at once; a whole request must arrive in 30 s, and a socket stalled for 30 s is closed | `503` `busy` |
| Headers | names must be RFC tokens, no folded lines | `400` `bad_framing` |
| Shutting down | new requests while the last save is written | `503` `busy` |

`429` and `503` answers carry `Retry-After`. `left_out` is cut at 100
entries of 400 bytes, names at 64 characters, `marks` (a group copy's
stamps, `{key: {seq, by}}`) at 2000 entries; bad ones are dropped. `configs` (a group
copy's shared mod settings, base64 of deflated JSON) over 16384 bytes is
refused with `413` `too_large`, never cut; it counts toward group storage. Unexpected errors are a JSON
`500` with `code: internal` and one log line; a dropped connection is one log
line too.
Set `HOPPER_MAILBOX_REGISTER_LIMIT`, `HOPPER_MAILBOX_MAX_CONNECTIONS`,
`HOPPER_MAILBOX_MAX_USERS` or `HOPPER_MAILBOX_MAX_STATE_BYTES` to change
those (tests and local runs).

**Put a Cloudflare rate-limiting rule on `POST /v1/register`** (Security →
WAF → Rate limiting rules; for example 10 requests per minute per IP, action
Block for 10 minutes). The relay counts sign-ups per address itself, but
Cloudflare can stop a flood before it reaches the tunnel. Nothing here sets
that rule up; it is a dashboard setting.

## Shared jars

A jar a player chose to send to a group (design/local-jar-sharing.md). The
bytes never go in the state file: each is a file named by its sha256 (64
lower-case hex characters, nothing else is ever a file name) in
`/var/lib/hopper-mailbox/jars/`, mode 600; the state file keeps only its
size, expiry and which groups hold it for whom. Everything about it is
treated as hostile:

| Guard | Rule | Answer |
|---|---|---|
| Length | `Content-Length` required (no chunked), checked before a byte is read; at most 25 MB, at least 22 bytes | `411` `length_required` / `413` `too_large` / `400` `bad_framing`, then closed |
| Who | a token, and a joined member of every group named; fetch only by a joined member of a group the jar is held for | `401`; `404` `not_found` (the same as no such jar) |
| Bytes | hashed while streamed to a temp file; kept only if the sha256 is the id and it starts like a zip. Never opened, unpacked or run. Knowing a hash gets you nothing: an upload under it must carry the bytes | `400` `bad_bytes` / `415` `not_a_jar` |
| Per sender | 100 MB and 30 jars held at once (a jar sent to two groups counts once; uploads still arriving count) | `409` `sender_full` |
| Service | 2 GB and 2000 jars in all, and 1 GB of disk left free | `503` `busy` |
| Rate | 10 uploads an hour per account (failed ones count), 30 per address; 60 downloads an hour per account; 600 status reads an hour per account (misses count); 3 transfers at once per account, 32 for the service | `429` `rate_limited` / `503` `busy` |
| Time | 60 s plus 32 KB/s of its size for a whole transfer (25 MB: about 14 minutes); a socket stalled for 30 s is closed | closed |
| Life | 7 days from the last send; deleted once every member it was sent to said `got` or `declined`, the sender withdraws or leaves, or the group is deleted. A member who leaves stops counting | |
| Takedown | `/var/lib/hopper-mailbox/jar-blocklist.txt`, one sha256 per line (`#` comments), re-read when it changes: the jar is deleted at the next request and refused from then on | `451` `blocked` |
| Download headers | `application/octet-stream`, `X-Content-Type-Options: nosniff`, `Content-Disposition: attachment`, `Content-Security-Policy: default-src 'none'; sandbox`, `Cache-Control: private, no-store` | |

Kill switch: `HOPPER_MAILBOX_JARS=0` (a drop-in, `systemctl edit
hopper-mailbox`) turns the routes off (`501` `jars_off`, health says
`jars:false`, desktops hide Share); held files stay until they expire or are
deleted. Half-written uploads are deleted at start and hourly, and so are
files in `jars/` that no entry names (only 64-hex names; anything else in
the folder is left alone). `HOPPER_MAILBOX_JAR_DIR`,
`HOPPER_MAILBOX_JAR_BLOCKLIST`, `HOPPER_MAILBOX_JAR_BYTES` and
`HOPPER_MAILBOX_JAR_MIN_FREE` move or resize those (tests and local runs).

**Who answered** (`GET /v1/jars/<sha256>/status?group=<id>`): only the member
who sent the jar to that group can read it; everyone else, a wrong group, a
jar that was never sent there and a bad hash all get the same `404`
`not_found` as no such jar. It names each member of the group once (id and the
name the group shows) as `got`, `declined` or `pending`. It never returns
bytes, tokens or the hash of anyone else's jar. The answers are small notes in
the state file (`jar_answers`), kept for 24 hours after the hold ends (everyone
answered, withdrawn, expired) and at most 100 per sender, so the sender still
sees who answered after the jar itself is gone. A member who leaves drops out
of the list. Old desktops never call it, and the new key is ignored by the
previous relay code.

**Deploy and rollback (jar status).** Deploy order: this relay first, then the
desktop that reads it. A desktop that finds `jar_status` missing from
`/v1/health` keeps the old "Sent to X (n people)" wording, and old desktops
keep working against the new relay, so the order is safe either way round.
Rollback: put the previous `hopper_mailbox.py` back and restart
`hopper-mailbox`; the extra `jar_answers` key in `state.json` is ignored and
harmless (it can stay or be deleted). Nothing else changes on disk.

**Takedown:**

```bash
echo "<sha256>  # why, date" | sudo -u hopper-mailbox tee -a /var/lib/hopper-mailbox/jar-blocklist.txt
```

## Tests

`python -B -m unittest relay/test_hopper_mailbox.py relay/test_hopper_mailbox_jars.py`
(from the repo root) runs the mailbox on a loopback port with a temporary
state file. `JAR_MUTATE=1 python -B -m unittest
relay.test_hopper_mailbox_jars.JarMutationTest` switches each jar check off
in turn and fails unless some test catches it (a few minutes).

## Deploy

The service is a single standard-library Python file. On the VM:

```bash
sudo useradd --system --home /var/lib/hopper-mailbox --shell /usr/sbin/nologin hopper-mailbox
sudo mkdir -p /opt/hopper-mailbox /var/lib/hopper-mailbox
sudo chown hopper-mailbox:hopper-mailbox /var/lib/hopper-mailbox
sudo install -m 644 hopper_mailbox.py /opt/hopper-mailbox/hopper_mailbox.py
sudo install -m 644 hopper-mailbox.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now hopper-mailbox
```

### Updating from a version that stored plain tokens

The first start of this version replaces every stored token with its sha256
and saves that on the next flush. PCs keep working: they still send the same
token and it hashes to the same value. Do this in order:

```bash
sudo systemctl stop hopper-mailbox
sudo cp -a /var/lib/hopper-mailbox/state.json /var/lib/hopper-mailbox/state.json.pre-hash   # keep this
sudo install -m 644 hopper_mailbox.py /opt/hopper-mailbox/hopper_mailbox.py
sudo install -m 644 hopper-mailbox.service /etc/systemd/system/   # UMask, StateDirectory, hardening lines
sudo systemctl daemon-reload
sudo systemctl start hopper-mailbox
sudo chmod 600 /var/lib/hopper-mailbox/state.json                 # the old file's mode; the next save is 600 anyway
journalctl -u hopper-mailbox -n 20     # "hashed N stored tokens"
curl -s http://127.0.0.1:8787/v1/health
```

**Rolling back after the first start of this version needs the saved copy.**
The old relay compares plain tokens, so it can't read the hashed state: every
PC would get "register first" and have to sign up again, losing its friends
(and the new-version file holds no token to recover). To go back, stop the
service, put `state.json.pre-hash` back as `state.json` with
`sudo cp -a` or `sudo mv` (not a plain `cp`/`cat >`, which can leave it
owned by root with the wrong mode, unreadable to the service), install the old
`hopper_mailbox.py` and unit, and start it. Whatever happened since the copy
(new accounts, pairings) is lost, so decide quickly or accept that. Delete
`state.json.pre-hash` once you are sure you won't go back; it holds every
token in the clear.

Updating later (same version family) is the `install` line for
`hopper_mailbox.py` plus `sudo systemctl restart hopper-mailbox`. If the unit
changed, install it and `sudo systemctl daemon-reload` first. A state file
from before groups loads as is (it gets an empty `groups`).

The unit (`hopper-mailbox.service`) also sets `StateDirectory=hopper-mailbox`
(mode 0700), `MemoryMax=512M`, `LimitNOFILE=8192`, address families limited
to IP and Unix, `PrivateDevices`, `ProtectKernelTunables` and
`SystemCallFilter=@system-service`. It was checked for syntax by eye only;
after installing, run `systemd-analyze verify /etc/systemd/system/hopper-mailbox.service`
and `systemd-analyze security hopper-mailbox`, and if the service won't
start, the journal says which line (the filter is the likeliest; remove that
one line and report it).

**Desktops after a data reset.** A Hopper that finds its saved token
unknown to the service (`401`) signs up again, keeps its local settings and
tells its player: "Your friend list was lost. Invite your friends again with
a new code." It does this at most once per run of the app; if the
service still answers 401 after that, the desktop shows the error and asks
again every 30 seconds without signing up again.

### A state file that is too big

The service refuses to load a state file over 48 MB (exit status 78, the
file untouched). The budget normally stops this long before, so it means
the budget was raised and lowered, or the file was copied from elsewhere.
To get going again, keep the accounts and friends and drop the waiting
events (people lose queued share codes; their next publish sends them again):

```bash
sudo systemctl stop hopper-mailbox
sudo cp -a /var/lib/hopper-mailbox/state.json /var/lib/hopper-mailbox/state.json.too-big
sudo -u hopper-mailbox python3 - <<'EOF'
import json, os
p = "/var/lib/hopper-mailbox/state.json"
s = json.load(open(p))
s["events"] = {u: [] for u in s["users"]}
for g in s.get("groups", {}).values():
    g["packs"] = {}
json.dump(s, open(p + ".tmp", "w"), separators=(",", ":"))
os.chmod(p + ".tmp", 0o600)
os.replace(p + ".tmp", p)
EOF
sudo systemctl start hopper-mailbox
```

(That script runs outside the service's memory limit; a file of a few
hundred MB loads fine in it. Delete `state.json.too-big` afterwards.)

`hopper-mailbox.service` binds `127.0.0.1:8787`; nothing listens publicly.
The tunnel is a separate unit, `hopper-tunnel.service`, running
`cloudflared tunnel run --token-file /etc/hopper-mailbox/tunnel.token`.
Its ingress (`sync.kyuubi.dev → http://127.0.0.1:8787`) is managed in the
Cloudflare dashboard or by the API. The token file is mode 600 and the
directory 700, both owned by `ubuntu` (the tunnel's user).

## Notes

- No CurseForge keys or player tokens go here; jars only as above.
- A token is a bearer credential; use TLS only (the tunnel provides it).
- There is no admin UI. Reset the state file to clear test accounts.
- The service believes `CF-Connecting-IP` only from a connection that
  comes from this machine (the tunnel). Keep `HOPPER_MAILBOX_HOST` on
  loopback; if it ever listens publicly the header is ignored and everyone
  counts as their peer address.
- A save that fails (disk full, bad rights) is logged as `state save
  failed` and tried again every second or so. A request that changes
  something is then answered `503 save_failed` (the desktop retries it), and
  what it changed stays in memory but out of every feed until the retry
  works. Reads and polls still answer. Watch the journal for it.
- A request that fails with a non-2xx status changed nothing, except `503
  save_failed` (above) and a 500 from a bug, which may have changed part of
  it in memory.
- Saving every change writes the whole file, so a request that changes
  something costs about 10 ms with a 1 MB file and about 65 ms at the
  24 MB the service accepts new share codes up to (measured on a desktop PC).
