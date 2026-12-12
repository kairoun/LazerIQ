from __future__ import annotations

import argparse
import json
import time

from .settings import get_user_id
from .db import get_conn, init_db
from .replay_analyzer import analyze_pending_replays
from .sync import rebuild_sessions, sync_from_realm


def main() -> None:
    parser = argparse.ArgumentParser(description="osu! Coach CLI")
    parser.add_argument("command", choices=["sync", "analyze", "all"], help="Action to run")
    parser.add_argument("--no-online", action="store_true", help="Skip fetching online profile/top-100")
    parser.add_argument("--limit", type=int, default=None, help="Limit number of replays to analyze")
    parser.add_argument("--workers", type=int, default=None, help="Parallel workers for replay analysis")
    args = parser.parse_args()

    conn = get_conn()
    try:
        init_db(conn)
        if args.command in ("sync", "all"):
            t0 = time.time()
            res = sync_from_realm(conn, user_id=get_user_id(), fetch_online=not args.no_online)
            print(f"[sync] done in {time.time() - t0:.2f}s: {json.dumps(res, ensure_ascii=False)}")

        if args.command in ("analyze", "all"):
            t0 = time.time()
            rep = analyze_pending_replays(conn, limit=args.limit, workers=args.workers)
            sess_cnt = rebuild_sessions(conn)
            print(f"[analyze] done in {time.time() - t0:.2f}s: {json.dumps(rep, ensure_ascii=False)}, sessions={sess_cnt}")
    finally:
        conn.close()


if __name__ == "__main__":
    main()
