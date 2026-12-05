#!/usr/bin/env python3
"""Finds personal data in recordings and inputs before they are committed, and masks it.

    python3 scripts/scan-pii.py rust/<crate> inputs.jsonl          # exit 1 when anything is found
    python3 scripts/scan-pii.py --allow '@psp\\b' rust/<crate>      # skip matches of a pattern
    python3 scripts/scan-pii.py --mask masked.jsonl --salt "$SALT" prod-inputs.jsonl
    python3 scripts/scan-pii.py --self-test

`record` writes what the original returned into `cases.jsonl`, and the workflow commits it, so
inputs taken from production traffic must be masked first. Found: card numbers (13 to 19 digits
that pass Luhn), 12-digit identity numbers that pass Verhoeff, Indian mobile numbers, payment
addresses (`handle@psp`), email addresses and `name="..."` attributes of XML messages.

`--mask` writes a copy of one file with every finding replaced by a value of the same length and
shape: a card number keeps its first six digits and still passes Luhn, an identity number still
passes Verhoeff, a mobile number keeps its first digit, an address keeps its `@psp`, letters stay
letters and digits stay digits. The same value and salt always give the same mask, so a payer who
appears in two messages is still one payer. Code paths that validate these fields therefore take
the same branch on the masked copy. Keep the salt out of the repository.

Findings are candidates, not proof: about one 12-digit number in ten passes Verhoeff by chance, and
a synthetic test address looks like a real one. Allow what you know is synthetic with `--allow`.
"""

from __future__ import annotations

import argparse
import hashlib
import hmac
import os
import re
import sys
from pathlib import Path

SCANNED_SUFFIXES = {".jsonl", ".json", ".xml", ".txt", ".csv", ".log", ".toml", ".out", ".in"}
SKIPPED_DIRS = {".git", "target", "node_modules", ".rust-anything"}

# ---- check digits ----

VERHOEFF_D = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
    [1, 2, 3, 4, 0, 6, 7, 8, 9, 5],
    [2, 3, 4, 0, 1, 7, 8, 9, 5, 6],
    [3, 4, 0, 1, 2, 8, 9, 5, 6, 7],
    [4, 0, 1, 2, 3, 9, 5, 6, 7, 8],
    [5, 9, 8, 7, 6, 0, 4, 3, 2, 1],
    [6, 5, 9, 8, 7, 1, 0, 4, 3, 2],
    [7, 6, 5, 9, 8, 2, 1, 0, 4, 3],
    [8, 7, 6, 5, 9, 3, 2, 1, 0, 4],
    [9, 8, 7, 6, 5, 4, 3, 2, 1, 0],
]
VERHOEFF_P = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
    [1, 5, 7, 6, 2, 8, 3, 0, 9, 4],
    [5, 8, 0, 3, 7, 9, 6, 1, 4, 2],
    [8, 9, 1, 6, 0, 4, 3, 5, 2, 7],
    [9, 4, 5, 3, 1, 2, 6, 8, 7, 0],
    [4, 2, 8, 6, 5, 7, 3, 9, 0, 1],
    [2, 7, 9, 3, 8, 0, 6, 4, 1, 5],
    [7, 0, 4, 6, 9, 1, 3, 2, 5, 8],
]
VERHOEFF_INV = [0, 4, 3, 2, 1, 5, 6, 7, 8, 9]


def luhn_ok(digits: str) -> bool:
    total = 0
    for i, ch in enumerate(reversed(digits)):
        n = int(ch)
        if i % 2 == 1:
            n = n * 2 - 9 if n > 4 else n * 2
        total += n
    return total % 10 == 0


def luhn_digit(body: str) -> str:
    for d in "0123456789":
        if luhn_ok(body + d):
            return d
    raise AssertionError("no Luhn digit")


def verhoeff_ok(digits: str) -> bool:
    c = 0
    for i, ch in enumerate(reversed(digits)):
        c = VERHOEFF_D[c][VERHOEFF_P[i % 8][int(ch)]]
    return c == 0


def verhoeff_digit(body: str) -> str:
    c = 0
    for i, ch in enumerate(reversed(body)):
        c = VERHOEFF_D[c][VERHOEFF_P[(i + 1) % 8][int(ch)]]
    return str(VERHOEFF_INV[c])


# ---- detectors ----

# Digits not glued to other digits; groups of four may be split by one space or hyphen.
CARD = re.compile(r"(?<![0-9])(?:[0-9]{4}[ -]?){2,3}[0-9]{4}(?:[0-9]{1,3})?(?![0-9])")
IDENTITY = re.compile(r"(?<![0-9])[2-9][0-9]{3}[ -]?[0-9]{4}[ -]?[0-9]{4}(?![0-9])")
MOBILE = re.compile(r"(?<![0-9+])(?:\+91[ -]?|91[ -]?|0)?[6-9][0-9]{9}(?![0-9])")
EMAIL = re.compile(r"(?<![A-Za-z0-9._%+-])[A-Za-z0-9._%+-]{1,64}@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}(?![A-Za-z0-9])")
ADDRESS = re.compile(r"(?<![A-Za-z0-9._-])[A-Za-z0-9._-]{2,256}@[A-Za-z][A-Za-z0-9]{1,63}(?![A-Za-z0-9.@-])")
NAME_ATTR = re.compile(r'\b(?:[A-Za-z]*[Nn]ame)=\\?"([^"\\]{2,})\\?"')


def digits_only(text: str) -> str:
    return re.sub(r"[^0-9]", "", text)


def findings(line: str) -> list[tuple[str, int, int, str]]:
    """(kind, start, end, text) for each match, longest first where they overlap."""
    found: list[tuple[str, int, int, str]] = []

    def add(kind: str, start: int, end: int) -> None:
        if any(s < end and start < e for _, s, e, _ in found):
            return
        found.append((kind, start, end, line[start:end]))

    for m in EMAIL.finditer(line):
        add("email", m.start(), m.end())
    for m in ADDRESS.finditer(line):
        add("payment-address", m.start(), m.end())
    for m in NAME_ATTR.finditer(line):
        add("name", m.start(1), m.end(1))
    for m in CARD.finditer(line):
        d = digits_only(m.group())
        if 13 <= len(d) <= 19 and len(set(d)) > 1 and luhn_ok(d):
            add("card-number", m.start(), m.end())
    for m in IDENTITY.finditer(line):
        d = digits_only(m.group())
        if len(set(d)) > 1 and verhoeff_ok(d):
            add("identity-number", m.start(), m.end())
    for m in MOBILE.finditer(line):
        add("mobile-number", m.start(), m.end())
    return sorted(found, key=lambda f: f[1])


# ---- masking ----


class Masker:
    def __init__(self, salt: str) -> None:
        self.key = salt.encode()

    def stream(self, kind: str, value: str):
        counter = 0
        while True:
            block = hmac.new(self.key, f"{kind}\0{value}\0{counter}".encode(), hashlib.sha256).digest()
            yield from block
            counter += 1

    def shape(self, kind: str, value: str, keep: int = 0) -> str:
        """Letters stay letters (same case), digits stay digits, the rest is kept."""
        bytes_ = self.stream(kind, value)
        out = []
        for i, ch in enumerate(value):
            if i < keep or not ch.isascii():
                out.append(ch)
            elif ch.isdigit():
                out.append(str(next(bytes_) % 10))
            elif ch.isupper():
                out.append(chr(ord("A") + next(bytes_) % 26))
            elif ch.islower():
                out.append(chr(ord("a") + next(bytes_) % 26))
            else:
                out.append(ch)
        return "".join(out)

    def digits(self, kind: str, value: str, keep: int, check) -> str:
        """Replaces the digits after the first `keep`, then fixes the last one with `check`."""
        positions = [i for i, ch in enumerate(value) if ch.isdigit()]
        raw = digits_only(value)
        bytes_ = self.stream(kind, raw)
        new = list(raw[:keep]) + [str(next(bytes_) % 10) for _ in raw[keep:-1]]
        if check is not None:
            new.append(check("".join(new)))
        else:
            new.append(str(next(bytes_) % 10))
        out = list(value)
        for pos, d in zip(positions, new):
            out[pos] = d
        return "".join(out)

    def mask(self, kind: str, value: str) -> str:
        if kind == "card-number":
            return self.digits(kind, value, 6, luhn_digit)
        if kind == "identity-number":
            masked = self.digits(kind, value, 0, verhoeff_digit)
            # Keep the first digit in 2..9, as real numbers have it.
            first = next(i for i, ch in enumerate(masked) if ch.isdigit())
            if masked[first] in "01":
                masked = masked[:first] + "2" + masked[first + 1 :]
                body = digits_only(masked)[:-1]
                last = max(i for i, ch in enumerate(masked) if ch.isdigit())
                masked = masked[:last] + verhoeff_digit(body) + masked[last + 1 :]
            return masked
        if kind == "mobile-number":
            raw = digits_only(value)
            keep = len(raw) - 9  # prefix and the first digit of the number
            return self.digits(kind, value, keep, None)
        if kind in ("payment-address", "email"):
            handle, at, rest = value.rpartition("@")
            return self.shape(kind, handle) + at + rest
        return self.shape(kind, value)

    def line(self, line: str, allow: list[re.Pattern]) -> str:
        out, last = [], 0
        for kind, start, end, text in findings(line):
            if any(a.search(text) for a in allow):
                continue
            out.append(line[last:start])
            out.append(self.mask(kind, text))
            last = end
        out.append(line[last:])
        return "".join(out)


# ---- files ----


def files_under(paths: list[str]):
    for p in map(Path, paths):
        if p.is_file():
            yield p
        elif p.is_dir():
            for root, dirs, names in os.walk(p):
                dirs[:] = [d for d in dirs if d not in SKIPPED_DIRS]
                for name in sorted(names):
                    f = Path(root) / name
                    if f.suffix in SCANNED_SUFFIXES:
                        yield f
        else:
            print(f"scan-pii: {p}: no such file or folder", file=sys.stderr)
            sys.exit(2)


def preview(kind: str, text: str) -> str:
    if len(text) <= 4:
        return "*" * len(text)
    return text[:2] + "*" * (len(text) - 4) + text[-2:]


def scan(paths: list[str], allow: list[re.Pattern]) -> int:
    count = 0
    for f in files_under(paths):
        try:
            # Only "\n" ends a line: JSON strings can hold U+2028, U+0085 and the like, which
            # str.splitlines would also split on.
            lines = f.read_text(encoding="utf-8", errors="replace").split("\n")
        except OSError as e:
            print(f"scan-pii: {f}: {e}", file=sys.stderr)
            return 2
        for n, line in enumerate(lines, 1):
            for kind, _, _, text in findings(line):
                if any(a.search(text) for a in allow):
                    continue
                count += 1
                print(f"{f}:{n}: {kind}: {preview(kind, text)}")
    if count:
        print(f"scan-pii: {count} possible personal values. Mask them (--mask) or allow a pattern (--allow) "
              "that you know is synthetic.", file=sys.stderr)
        return 1
    print("scan-pii: nothing found", file=sys.stderr)
    return 0


# ---- self-test ----


def self_test() -> int:
    import json

    assert luhn_ok("4111111111111111") and luhn_ok("79927398713") and not luhn_ok("4111111111111112")
    assert verhoeff_ok("2363") and verhoeff_digit("236") == "3" and not verhoeff_ok("2364")
    card = "4111111111111111"
    kinds = lambda s: [k for k, *_ in findings(s)]
    assert kinds(f"pan={card}") == ["card-number"]
    assert kinds("pan=4111 1111 1111 1111") == ["card-number"]
    assert kinds("stan=000001 rrn=633920000001") == [], kinds("stan=000001 rrn=633920000001")
    assert kinds("epoch=1796481186000 amount=4111111111111112") == []
    assert kinds("ts=0000000000000000") == []
    ident = "2345678901"
    ident = "23456789012"[:11]
    ident += verhoeff_digit(ident)
    assert kinds(f"id={ident}") == ["identity-number"], kinds(f"id={ident}")
    assert kinds("call 9876543210 now") == ["mobile-number"]
    assert kinds("call +91 9876543210") == ["mobile-number"]
    assert kinds("code=400001 ref=ABC0001") == []
    assert kinds('addr="first.last@okbank"') == ["payment-address"]
    assert kinds("mail first.last@example.com") == ["email"]
    assert kinds('<Party addr="a1@psp" name="Test User"/>') == ["payment-address", "name"]
    assert kinds('{"args": ["<Party name=\\"Test User\\"/>"]}') == ["name"]
    allow = [re.compile(r"@psp\b")]
    m = Masker("salt")
    line = json.dumps({"fn": "f", "args": [f'<Party addr="ab12@psp" name="Test User" pan="{card}" mobile="9876543210" id="{ident}"/>']})
    masked = m.line(line, [])
    assert json.loads(masked)["fn"] == "f"
    assert len(masked) == len(line)
    found = {k: t for k, _, _, t in findings(masked)}
    assert found["card-number"].startswith("411111") and luhn_ok(digits_only(found["card-number"]))
    assert found["card-number"] != card
    assert verhoeff_ok(found["identity-number"]) and found["identity-number"] != ident
    assert found["identity-number"][0] in "23456789"
    assert found["mobile-number"][0] == "9" and found["mobile-number"] != "9876543210"
    assert found["payment-address"].endswith("@psp") and found["payment-address"] != "ab12@psp"
    assert found["name"] != "Test User" and found["name"][4] == " "
    assert m.line(line, []) == masked, "masking must be deterministic"
    assert Masker("other").line(line, []) != masked, "the salt must change the mask"
    assert "ab12@psp" in m.line(line, allow), "an allowed value stays"
    import tempfile
    with tempfile.TemporaryDirectory() as tmp:
        f = Path(tmp) / "cases.jsonl"
        f.write_text('{"a": "x\u2028y"}\n{"b": "' + card + '"}\n', encoding="utf-8")
        import io, contextlib
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf), contextlib.redirect_stderr(io.StringIO()):
            assert scan([str(f)], []) == 1
        assert ":2: card-number" in buf.getvalue(), buf.getvalue()
        out = Path(tmp) / "masked.jsonl"
        original = f.read_text(encoding="utf-8")
        out.write_text("\n".join(m.line(l, []) for l in original.split("\n")), encoding="utf-8")
        assert out.read_text(encoding="utf-8").count("\n") == original.count("\n")
        assert "\u2028" in out.read_text(encoding="utf-8")
    print("scan-pii: self-test passed")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("paths", nargs="*", help="files or folders (folders: .jsonl, .json, .xml, .txt, .csv, .log, .toml)")
    ap.add_argument("--allow", action="append", default=[], metavar="REGEX",
                    help="skip a finding that matches this pattern (repeatable), for values you know are synthetic")
    ap.add_argument("--mask", metavar="OUT", help="write a masked copy of the one file given to OUT")
    ap.add_argument("--salt", default=os.environ.get("SCAN_PII_SALT"),
                    help="secret that makes masks unguessable (or SCAN_PII_SALT); required with --mask")
    ap.add_argument("--self-test", action="store_true", help="run the built-in checks")
    args = ap.parse_args()
    if args.self_test:
        return self_test()
    allow = [re.compile(a) for a in args.allow]
    if args.mask:
        if len(args.paths) != 1 or not Path(args.paths[0]).is_file():
            ap.error("--mask takes exactly one input file")
        if not args.salt:
            ap.error("--mask needs --salt or SCAN_PII_SALT")
        out = Path(args.mask)
        if out.exists():
            ap.error(f"{out} exists; choose a new file")
        m = Masker(args.salt)
        text = Path(args.paths[0]).read_text(encoding="utf-8")
        lines = text.split("\n")
        masked = sum(1 for l in lines for _, _, _, t in findings(l) if not any(a.search(t) for a in allow))
        out.write_text("\n".join(m.line(l, allow) for l in lines), encoding="utf-8")
        # The masked values keep their shape, so scanning the copy would list them again.
        print(f"scan-pii: masked {masked} values into {out}", file=sys.stderr)
        return 0
    if not args.paths:
        ap.error("give files or folders to scan")
    return scan(args.paths, allow)


if __name__ == "__main__":
    sys.exit(main())
