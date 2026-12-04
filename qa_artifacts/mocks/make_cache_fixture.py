#!/usr/bin/env python3
"""Generate a realistic Slack Desktop offline cache under $HOME
(~/.config/Slack/IndexedDB/000003.log) so the Desktop Cache importer has
something human-like to decode.

Frame format (matches the SlackMem LevelDB scanner): each record is
[u32 LE 0][u16 LE length][u8 1=FULL][JSON bytes], the block padded to
32 KiB.
"""
import json
import os
import struct
import sys
from pathlib import Path

BLOCK_SIZE = 32768

# Realistic eng-org chatter incl. the ticket + decisions the QA matrix
# probes for. Timestamps are 2025-10-14 (long settled by 2026-12).
RECORDS = [
    {"type": "message", "channel": "eng-postmortems", "ts": "1760440500.000100", "user": "U01ALEX01",
     "text": "Ticket ENG-402: billing cluster failover drill failed on "
             "the replica promotion step. Postmortem draft in thread."},
    {"type": "message", "channel": "eng-postmortems", "ts": "1760441400.000110", "thread_ts": "1760440500.000100", "user": "U02PRIYA2",
     "text": "Should we upgrade our primary billing cluster to Postgres "
             "17 before the Q4 freeze, or stay on Postgres 16 until "
             "January? Tagging @kenji.tanaka and @devon.patel."},
    {"type": "message", "channel": "eng-postmortems", "ts": "1760442300.000120", "thread_ts": "1760440500.000100", "user": "U04KENJI4",
     "text": "Decision: stay on Postgres 16 through the Q4 freeze. The "
             "17 upgrade carries a billing regression risk we do not "
             "want inside the freeze window."},
    {"type": "message", "channel": "eng-postmortems", "ts": "1760443200.000130", "thread_ts": "1760440500.000100", "user": "U03DEVON3",
     "text": "Action item: @devon.patel owns the Postgres 17 upgrade "
             "runbook and will publish it before January."},
    {"type": "message", "channel": "eng-postmortems", "ts": "1760444100.000140", "thread_ts": "1760440500.000100", "user": "U02PRIYA2",
     "text": "Risk noted: the replica promotion path still uses the old "
             "heartbeat interval; failover may exceed the 30s SLO."},
    {"type": "message", "channel": "eng-postmortems", "ts": "1760445000.000150", "thread_ts": "1760440500.000100", "user": "U04KENJI4",
     "text": "Open question: do we need a second failover drill before "
             "the freeze, or is the January window enough?"},
    {"type": "message", "channel": "eng-postmortems", "ts": "1760450000.000200", "thread_ts": "1760450000.000200", "user": "U05MEERA5",
     "text": "Decision: replace the session cache tier Memcached with "
             "Valkey 8 next sprint; the vendor fork is dropping "
             "memcached support."},
    {"type": "message", "channel": "eng-postmortems", "ts": "1760450900.000210", "thread_ts": "1760450000.000200", "user": "U01ALEX01",
     "text": "Superseding earlier note: we keep Memcached until Valkey "
             "8 clears staging. Valkey 8 is the chosen target, "
             "Memcached is retired."},
    {"type": "message", "channel": "eng-postmortems", "ts": "1760460000.000300", "user": "U06TOM6",
     "text": "lunch order thread? pizza again — casual chatter, nothing "
             "to extract here honestly lol"},
]


def main():
    home = Path(sys.argv[1] if len(sys.argv) > 1 else os.environ["HOME"])
    cache_dir = home / ".config" / "Slack" / "IndexedDB"
    cache_dir.mkdir(parents=True, exist_ok=True)
    log_path = cache_dir / "000003.log"
    buffer = bytearray()
    for record in RECORDS:
        payload = json.dumps(record).encode()
        buffer.extend(struct.pack("<I", 0))
        buffer.extend(struct.pack("<H", len(payload)))
        buffer.append(1)  # FULL
        buffer.extend(payload)
    pad = BLOCK_SIZE - (len(buffer) % BLOCK_SIZE)
    buffer.extend(bytes(pad))
    log_path.write_bytes(bytes(buffer))
    print(f"CACHE-FIXTURE {log_path} {len(buffer)}B {len(RECORDS)} records")


if __name__ == "__main__":
    main()
