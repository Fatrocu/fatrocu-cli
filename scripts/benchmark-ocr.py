"""Compare local OCR passes on a fixed, temporary Sahtekar set. No user inputs."""

import argparse
import hashlib
import json
import os
import subprocess
import sys
import tempfile
import time
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

# The trusted sibling checkout owns the layouts, labels and scoring rules.
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "Sahtekar"))
import sahtekar
from check_ocr import ROLES, measure


def benchmark(cli, root, seed, workers):
    labels = sahtekar.generate(root, list(sahtekar.TYPES), seed, 1, list(ROLES))
    files = [f for doc in labels for f in doc["files"] if f["role"] in ROLES]
    if not files or not all(doc["expected"].get("synthetic") is True for doc in labels):
        raise ValueError("Expected synthetic documents")
    totals = {}
    for mode in ("first", "second"):
        folder = root / mode
        folder.mkdir()
        env = os.environ.copy()
        if mode == "first":
            env.pop("FATROCU_RAPID_DIR")

        def run(file, env=env, folder=folder, mode=mode):
            source = root / "inbox" / file["name"]
            if hashlib.sha256(source.read_bytes()).hexdigest() != file["sha256"]:
                raise ValueError("Synthetic source changed")
            output = subprocess.check_output([cli, "ocr", source], env=env, timeout=180)
            page = json.loads(output)
            expected = (
                ("rapidocr", "not_needed") if mode == "second" else ("not_configured",)
            )
            if page["second_pass"] not in expected:
                raise RuntimeError(f"Unexpected OCR status: {page['second_pass']}")
            (folder / (source.stem + ".json")).write_bytes(output)
            return Counter(
                regions=page["regions"],
                conflicts=len(page["conflicts"]),
                withheld_images=int(bool(page.get("image_warning"))),
            )

        start = time.monotonic()
        with ThreadPoolExecutor(workers) as pool:
            counts = sum(pool.map(run, files), Counter())
        elapsed = time.monotonic() - start
        counts.update(measure({"documents": labels}, folder))
        targets = counts["combined_count"]
        totals[mode] = {
            "images": counts["images"],
            "targets": targets,
            "correct": counts["correct"],
            "wrong": counts["incorrect"],
            "omitted": targets - counts["correct"] - counts["incorrect"],
            "conflicts": counts["conflicts"],
            "regions": counts["regions"],
            "withheld_images": counts["withheld_images"],
            "wall_seconds": round(elapsed, 2),
        }
    print(json.dumps({"seed": seed, "workers": workers, "results": totals}, indent=2))
    first, second = totals.values()
    if (
        not second["regions"]
        or second["correct"] < first["correct"]
        or second["wrong"] > first["wrong"]
    ):
        raise SystemExit("Check the second-pass regression")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("--seed", type=int, default=42)
    parser.add_argument("--workers", type=int, choices=range(1, 5), default=1)
    args = parser.parse_args()
    if not os.environ.get("FATROCU_RAPID_DIR"):
        parser.error("Set FATROCU_RAPID_DIR to the installed local OCR runtime")
    with tempfile.TemporaryDirectory() as folder:
        benchmark(
            args.cli.resolve(strict=True),
            Path(folder) / "fixtures",
            args.seed,
            args.workers,
        )
