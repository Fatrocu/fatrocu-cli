"""Regression checks for region selection. Does not load an OCR model."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src"))
from rapid import regions


def row(values):
    return [(x, 90, pos, 20, pos + 20, 40) for pos, x in values]


header = row([(10, "Matrah"), (210, "KDV"), (410, "Önceki"), (490, "bakiye")])
for base in ("918,33TL", "918,33"):
    line = row([(10, base), (210, "183,67"), (290, "TL"), (410, "0,00"), (485, "TL")])
    assert list(regions([header, line])) == [(1, "tax_total", [line[1]])]
    assert not list(regions([header, line[:1] + line[2:]]))
    assert not list(regions([header, line + [line[1]]]))
for label in ["ZNO", "FİŞNO"]:
    line = row([(10, label), (90, "0427"), (410, "KASA"), (480, "02")])
    assert list(regions([line])) == [(0, "document_number", [line[1]])]
