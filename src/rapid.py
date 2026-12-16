"""Local-only TSV region selection and Latin recognition for Fatrocu."""

import json
import re
import sys
import unicodedata
from pathlib import Path


def rows(path):
    groups = {}
    for line in path.read_text(encoding="utf8").splitlines()[1:]:
        r = line.split("\t", 11)
        if r[0] != "5" or len(r) != 12 or not r[-1].strip():
            continue
        x, y, w, h = map(int, r[6:10])
        groups.setdefault(tuple(r[1:5]), []).append(
            (r[11], round(float(r[10])), x, y, x + w, y + h)
        )
    return list(groups.values())


def norm(word):
    return "".join(
        x
        for x in unicodedata.normalize("NFKD", word.upper())
        if x in "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"
    )


def regions(lines):
    previous = []
    header = []
    for line, ls in enumerate(lines):
        words = [norm(w[0]) for w in ls]
        first = words[0]
        n = len(words)

        def span(i, j, ls=ls):
            if j <= i:
                return []
            group = ls[i : i + 1]
            for w in ls[i + 1 : j]:
                if w[2] - group[-1][4] > 1.7 * (group[-1][5] - group[-1][3]):
                    break
                group.append(w)
            return group

        if (
            "SAAT" in words
            and 0 < words.index("SAAT") <= 3
            and any(":" in w[0] for w in ls)
        ):
            yield line, "date", span(0, words.index("SAAT"))
        if "DUZENLEME" in words and words.index("DUZENLEME") + 1 < n:
            j = words.index("DUZENLEME") + 1
            yield line, "date", ls[j : j + 1]
        if (
            first in ("BELGENO", "FATURANO", "FISNO", "ZNO", "ISLEMNO")
            or n > 2
            and (
                words[1] == "NO"
                and (
                    first in ("FIS", "Z", "FATURA", "BELGE", "ISLEM") or "KASA" in words
                )
                or first in ("FIS", "Z", "ISLEM")
                and "KASA" in words
                and words[1].startswith("N")
            )
        ):
            start = 1 if first.endswith("NO") else 2
            end = next(
                (
                    i
                    for i in range(start, n)
                    if words[i] in ("KASA", "DUZENLEME", "TARIH")
                ),
                n,
            )
            if start < end:
                yield (
                    line,
                    "document_number",
                    span(start, end if first.startswith(("BEL", "FAT")) else start + 1),
                )

        def amount(start, ls=ls, n=n, span=span):
            i = next((i for i in range(start, n) if re.search(r"\d", ls[i][0])), n)
            if i == n:
                return []
            j = i + 1
            while j < n and re.search(r"^[\d.,]+$", ls[j][0]):
                j += 1
            return span(i, j)

        if re.match("^.OPKD|^TOPK", first):
            yield line, "tax_total", amount(1)
        elif (
            first.startswith(("HESAP", "HEFAP"))
            and len(words) > 3
            and words[1].startswith("KD")
        ):
            yield line, "tax_total", amount(3)
        elif (
            previous[:1]
            and previous[0].startswith("MATR")
            and previous[1:2] == ["KDV"]
            and len(header) >= 3
        ):
            # A currency symbol may be merged with the preceding amount. Match the column geometrically.
            left, vat, right = [w[2] for w in header[:3]]
            tolerance = min(vat - left, right - vat) * 0.25
            aligned = [
                i
                for i, w in enumerate(ls)
                if abs(w[2] - vat) <= tolerance and re.search(r"\d", w[0])
            ]
            if len(aligned) == 1:
                yield line, "tax_total", amount(aligned[0])
        elif (
            first.startswith(("TOPLA", "TOPIA", "TOPL4", "NET"))
            or (
                first.startswith(("VERGI", "ODEN", "TRANSFER", "GENEL"))
                and n >= 3
                and words[1].startswith(("DAH", "TUT", "TOPL"))
            )
        ):
            yield (
                line,
                "net_total" if first.startswith("NET") else "gross_total",
                amount(1),
            )
        previous = words
        header = ls


def select(path, fields):
    eligible = {}
    duplicate = set()
    for line, field, group in regions(rows(path)):
        if not group:
            continue
        raw = "".join(i[0] for i in group)
        prior = fields.get(field)
        confidence = min(i[1] for i in group)
        if prior and (prior not in raw or confidence >= 85):
            continue
        if field in eligible:
            duplicate.add(field)
        eligible[field] = {
            "field": field,
            "word_line": line,
            "box": [
                min(w[2] for w in group),
                min(w[3] for w in group),
                max(w[4] for w in group),
                max(w[5] for w in group),
            ],
        }
    return [v for k, v in eligible.items() if k not in duplicate]


def run(folder, model_path):
    fields = json.loads((folder / "fields.json").read_text(encoding="utf8"))
    items = select(folder / "read.tsv", fields)
    if items:
        import cv2
        import numpy as np
        from rapidocr_onnxruntime import RapidOCR

        cv2.setNumThreads(1)
        im = cv2.imdecode(
            np.frombuffer((folder / "page.png").read_bytes(), np.uint8),
            cv2.IMREAD_COLOR,
        )
        crops = []
        for item in items:
            x, y, r, b = item.pop("box")
            margin = round((b - y) * 0.25)
            if not (
                0 <= x < r <= im.shape[1]
                and 0 <= y < b <= im.shape[0]
                and r - x <= 64 * (b - y)
            ):
                raise ValueError("Invalid OCR crop")
            crops.append(
                im[max(0, y - margin) : b + margin, max(0, x - margin) : r + margin]
            )
        engine = RapidOCR(
            rec_model_path=str(model_path),
            intra_op_num_threads=1,
            inter_op_num_threads=1,
        )
        results, _ = engine.text_rec(crops)
        for item, (text, score, *_) in zip(items, results, strict=True):
            item.update(text=text, score=round(float(score), 6))
    (folder / "second.json").write_text(
        json.dumps(items, allow_nan=False), encoding="utf8"
    )


if __name__ == "__main__":
    run(Path(sys.argv[1]), Path(sys.argv[2]))
