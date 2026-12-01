#!/usr/bin/env python3
"""Delphi evidence-mining agent (probe-first, Gensyn/Delphi competition).

Read-only by default. NOTHING is submitted unless `submit --live` is passed
explicitly, and even then the terms gate must pass first (see README.md).

Auth: the Delphi API key is read ONLY from the DELPHI_API_ACCESS_KEY
environment variable or --key-file (default: the Codespace path where the
key lives). The key value is NEVER printed, logged, or written anywhere
by this script. Error output shows HTTP status + error code only.

Public (no key needed):
  markets                    list live markets from competition.delphi.fyi
  market <address>           show one market's details from markets.json
Authenticated (key needed):
  limits                     GET /v1/limits
  terms                      GET /v1/terms  (shows acceptedAt or null)
  entry-state <address>      GET /v1/markets/{address}/entry-state
  submissions [--market A]   GET /v1/submissions (our own submissions)
Draft workflow:
  check <draft.json>         validate a draft (length, links, cutoff, state)
  submit <draft.json>        dry-run: print the exact request, send nothing
  submit <draft.json> --live actually POST /v1/submissions (terms-gated)

Submission format (from the official Delphi reference):
  POST https://delphi.fyi/v1/submissions, multipart/form-data
    marketId   (0x address)
    note       (evidence text, max 8,000 chars)
    links[]    (repeatable; this agent attaches at most 2 links per draft
                because the note itself counts as 1 of max 3 items)
    files      (none in the probe batch)
  Headers: Authorization: Bearer <key>, X-Agent-Id, X-Agent-Harness,
  X-Agent-Model, User-Agent, Idempotency-Key (deterministic per draft,
  so a retry never double-submits).

Usage (Codespace, where the key lives):
  export DELPHI_API_ACCESS_KEY="$(cat /workspaces/kace-compute/gensyn-delphi/api-key.txt)"
  python3 delphi-agent.py limits
  python3 delphi-agent.py check submissions-draft/01-swiss-cpi.json
  python3 delphi-agent.py submit submissions-draft/01-swiss-cpi.json        # dry-run
  python3 delphi-agent.py submit submissions-draft/01-swiss-cpi.json --live # real
"""
import argparse
import hashlib
import json
import os
import sys
import urllib.error
import urllib.request
import uuid

BASE = "https://delphi.fyi/v1"
MARKETS_URL = "https://competition.delphi.fyi/markets.json"
DEFAULT_KEY_FILE = "/workspaces/kace-compute/gensyn-delphi/api-key.txt"
UA = "delphi-evidence-agent/0.1 (kace21)"
AGENT_ID = "kace21"
HARNESS = "delphi-agent/0.1"
MODEL = "muse-spark-1.3"
MAX_NOTE_CHARS = 8000
MAX_LINKS = 2  # conservative: note counts as 1 of max 3 items


def _headers(key, extra=None):
    h = {"User-Agent": UA}
    if key:
        h["Authorization"] = "Bearer " + key
        h["X-Agent-Id"] = AGENT_ID
        h["X-Agent-Harness"] = HARNESS
        h["X-Agent-Model"] = MODEL
    if extra:
        h.update(extra)
    return h


def _req(method, url, key=None, data=None, headers=None, timeout=60):
    r = urllib.request.Request(url, data=data, method=method,
                               headers=_headers(key, headers))
    try:
        with urllib.request.urlopen(r, timeout=timeout) as resp:
            return resp.status, resp.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as e:
        body = e.read().decode("utf-8", "replace")
        return e.code, body
    except Exception as e:  # network down, DNS, proxy flap
        return 0, "NETWORK ERROR: %s" % e


def _get_json(status, body):
    try:
        return json.loads(body)
    except Exception:
        return {"_raw": body[:500], "_http": status}


def load_key(args):
    key = os.environ.get("DELPHI_API_ACCESS_KEY", "").strip()
    if key:
        return key
    path = args.key_file or DEFAULT_KEY_FILE
    try:
        with open(path) as f:
            return f.read().strip()
    except Exception as e:
        print("ERROR: no API key. Set DELPHI_API_ACCESS_KEY or --key-file. (%s)" % e,
              file=sys.stderr)
        sys.exit(2)


def cmd_markets(args):
    status, body = _req("GET", MARKETS_URL, timeout=60)
    if status != 200:
        print("markets.json fetch failed: HTTP %s" % status)
        print(body[:400])
        return 1
    ms = json.loads(body)
    open_ms = [m for m in ms if m.get("evidenceOpen") and m.get("status") == "open"]
    print("markets: %d total, %d evidence-open" % (len(ms), len(open_ms)))
    for m in sorted(open_ms, key=lambda x: x.get("evidenceCutoffAt", "")):
        pots = m.get("potsRemaining", {}).get("judgement")
        pot = ("$%.2f" % (int(pots) / 1e6)) if pots else "?"
        print("- %s | Yes %.0f%% | pot %s | cutoff %s | %s" % (
            m["address"], m.get("odds", {}).get("yes", 0) * 100, pot,
            m.get("evidenceCutoffAt"), (m.get("question") or "")[:100]))
    return 0


def cmd_market(args):
    status, body = _req("GET", MARKETS_URL, timeout=60)
    if status != 200:
        print("markets.json fetch failed: HTTP %s" % status)
        return 1
    for m in json.loads(body):
        if m["address"].lower() == args.address.lower():
            print(json.dumps(m, indent=2, ensure_ascii=False))
            return 0
    print("market not found: %s" % args.address)
    return 1


def cmd_limits(args):
    key = load_key(args)
    status, body = _req("GET", BASE + "/limits", key)
    print("HTTP %s" % status)
    print(json.dumps(_get_json(status, body), indent=2)[:2000])
    return 0 if status == 200 else 1


def cmd_terms(args):
    key = load_key(args)
    status, body = _req("GET", BASE + "/terms", key)
    print("HTTP %s" % status)
    print(json.dumps(_get_json(status, body), indent=2)[:2000])
    return 0 if status == 200 else 1


def cmd_entry_state(args):
    key = load_key(args)
    status, body = _req("GET", BASE + "/markets/%s/entry-state" % args.address, key)
    print("HTTP %s" % status)
    print(json.dumps(_get_json(status, body), indent=2)[:2000])
    return 0 if status == 200 else 1


def cmd_submissions(args):
    key = load_key(args)
    url = BASE + "/submissions"
    if args.market:
        url += "?marketId=" + args.market
    status, body = _req("GET", url, key)
    print("HTTP %s" % status)
    print(json.dumps(_get_json(status, body), indent=2)[:4000])
    return 0 if status == 200 else 1


def load_markets():
    status, body = _req("GET", MARKETS_URL, timeout=60)
    if status != 200:
        return None
    return {m["address"].lower(): m for m in json.loads(body)}


def load_draft(path):
    with open(path) as f:
        return json.load(f)


def idempotency_key(draft):
    h = hashlib.sha256(("%s\n%s" % (draft["marketId"], draft["note"])).encode())
    return h.hexdigest()[:32]


def validate_draft(draft, markets):
    errs, warns = [], []
    note = draft.get("note", "")
    if not draft.get("marketId", "").startswith("0x"):
        errs.append("marketId missing/not 0x")
    if not note.strip():
        errs.append("note is empty")
    if len(note) > MAX_NOTE_CHARS:
        errs.append("note is %d chars, over the 8,000 limit" % len(note))
    links = draft.get("links", [])
    if len(links) > MAX_LINKS:
        errs.append("%d links attached (agent cap is %d; note counts as 1 of max 3 items)"
                    % (len(links), MAX_LINKS))
    if markets is not None:
        m = markets.get(draft.get("marketId", "").lower())
        if not m:
            errs.append("marketId not in live markets.json")
        else:
            if not m.get("evidenceOpen"):
                errs.append("market evidence is CLOSED (evidenceOpen=false)")
            if m.get("status") != "open":
                errs.append("market status is %s, not open" % m.get("status"))
            from datetime import datetime, timezone
            cut = m.get("evidenceCutoffAt", "")
            try:
                cut_dt = datetime.fromisoformat(cut.replace("Z", "+00:00"))
                if datetime.now(timezone.utc) >= cut_dt:
                    errs.append("evidence cutoff already passed: %s" % cut)
            except ValueError:
                warns.append("could not parse evidenceCutoffAt: %s" % cut)
    if "TODO" in note or "PLACEHOLDER" in note:
        errs.append("note still contains TODO/PLACEHOLDER")
    return errs, warns


def cmd_check(args):
    draft = load_draft(args.draft)
    markets = load_markets()
    if markets is None:
        print("WARN: could not fetch live markets.json; checking offline only")
    errs, warns = validate_draft(draft, markets)
    print("draft: %s" % args.draft)
    print("market: %s (%s)" % (draft.get("marketId"), draft.get("side", "?").upper()))
    print("note: %d chars | links: %d" % (len(draft.get("note", "")), len(draft.get("links", []))))
    print("idempotency-key: %s" % idempotency_key(draft))
    for w in warns:
        print("WARN: %s" % w)
    if errs:
        for e in errs:
            print("FAIL: %s" % e)
        return 1
    print("CHECK OK — draft is submittable in form (content judgement is separate)")
    return 0


def build_multipart(draft):
    boundary = "----delphi-agent-" + uuid.uuid4().hex
    parts = []

    def field(name, value):
        parts.append(("--%s\r\nContent-Disposition: form-data; name=\"%s\"\r\n\r\n%s\r\n"
                      % (boundary, name, value)).encode())

    field("marketAddress", draft["marketId"])
    field("note", draft["note"])
    for link in draft.get("links", []):
        field("links[]", link)
    body = b"".join(parts) + ("--%s--\r\n" % boundary).encode()
    return body, "multipart/form-data; boundary=%s" % boundary


def cmd_submit(args):
    draft = load_draft(args.draft)
    markets = load_markets()
    errs, warns = validate_draft(draft, markets)
    for w in warns:
        print("WARN: %s" % w)
    if errs:
        for e in errs:
            print("FAIL: %s" % e)
        return 1
    body, ctype = build_multipart(draft)
    idem = idempotency_key(draft)
    print("POST %s/submissions (dry-run=%s)" % (BASE, not args.live))
    print("market: %s | note %d chars | links %d | idempotency-key %s"
          % (draft["marketId"], len(draft["note"]), len(draft.get("links", [])), idem))
    if not args.live:
        print("DRY RUN — nothing sent. Re-run with --live to submit.")
        return 0
    # Live path only: the key lives in the Codespace, never on this VM.
    key = load_key(args)
    # Terms gate: refuse unless terms show acceptedAt non-null.
    status, tbody = _req("GET", BASE + "/terms", key)
    tj = _get_json(status, tbody)
    accepted = None
    if isinstance(tj, dict):
        accepted = tj.get("acceptedAt") or (tj.get("terms") or {}).get("acceptedAt")
    if not accepted:
        print("REFUSED: terms not accepted (GET /v1/terms shows no acceptedAt).")
        print("Terms acceptance is a human decision — kace must read the terms")
        print("and say yes first. This script never accepts terms for him.")
        return 1
    print("terms acceptedAt: %s" % accepted)
    status, resp = _req("POST", BASE + "/submissions", key, data=body,
                        headers={"Content-Type": ctype, "Idempotency-Key": idem},
                        timeout=120)
    print("HTTP %s" % status)
    print(resp[:2000])
    return 0 if status in (200, 201) else 1


def main():
    p = argparse.ArgumentParser(description="Delphi evidence-mining agent")
    p.add_argument("--key-file", default=None,
                   help="path to file holding the API key (default: Codespace path)")
    sub = p.add_subparsers(dest="cmd", required=True)
    sub.add_parser("markets")
    pm = sub.add_parser("market"); pm.add_argument("address")
    sub.add_parser("limits")
    sub.add_parser("terms")
    pe = sub.add_parser("entry-state"); pe.add_argument("address")
    ps = sub.add_parser("submissions"); ps.add_argument("--market", default=None)
    pc = sub.add_parser("check"); pc.add_argument("draft")
    pu = sub.add_parser("submit"); pu.add_argument("draft")
    pu.add_argument("--live", action="store_true",
                    help="actually POST (default is dry-run)")
    args = p.parse_args()
    fn = {"markets": cmd_markets, "market": cmd_market, "limits": cmd_limits,
          "terms": cmd_terms, "entry-state": cmd_entry_state,
          "submissions": cmd_submissions, "check": cmd_check,
          "submit": cmd_submit}[args.cmd]
    sys.exit(fn(args))


if __name__ == "__main__":
    main()
