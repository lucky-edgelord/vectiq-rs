"""Copy the config defaults and DB migrations out of Python Vectiq, so both share one schema and one config format.

Run from a checkout of aio-vector-bot:  python3 tools/export_python_assets.py ../aio-vector-bot
Never edit assets/migrations/NNNN.sql by hand once released: add a new one (in both bots).
"""
import json
import sys
from pathlib import Path

src = Path(sys.argv[1] if len(sys.argv) > 1 else "../aio-vector-bot").resolve()
sys.path.insert(0, str(src / "src"))
from vectiq.config import defaults  # noqa: E402
from vectiq.db.migrations import MIGRATIONS  # noqa: E402

out = Path(__file__).resolve().parents[1] / "assets"
(out / "defaults.json").write_text(json.dumps(defaults(), indent=1, ensure_ascii=False, sort_keys=True) + "\n")
mig = out / "migrations"
mig.mkdir(parents=True, exist_ok=True)
for i, sql in enumerate(MIGRATIONS, 1):
    (mig / f"{i:04d}.sql").write_text(sql.strip() + "\n")
print(f"defaults + {len(MIGRATIONS)} migrations exported from {src}")
