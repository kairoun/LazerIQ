#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

PORT=$(.venv/bin/python -c "from backend.settings import get_web_port; print(get_web_port())" 2>/dev/null || echo 8765)
echo "Starting osu! Coach on http://127.0.0.1:${PORT} ..."
exec .venv/bin/uvicorn backend.api:app --host 127.0.0.1 --port "${PORT}"
