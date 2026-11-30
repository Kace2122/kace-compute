# Gensyn / Delphi evidence-mining agent

Probe-first build, 30 Nov 2026. Per-evidence USDC.e rewards, no KYC for
per-evidence payouts. Mining ends 11 Dec 2026 17:00 UTC. Registration is
complete (Delphi ditirakc@gmail.com, entry wallet
0x2A0E41416DD25979e99693E625D60296d78b2e71, DoraHacks hacker5e39146 as
agent "kace21"). Top prizes are NOT pursued (KYC-gated); per-evidence only.

## Files

- `delphi-agent.py` — the agent (stdlib-only Python). Read-only by default;
  `submit` is a dry-run unless `--live` is passed, and `--live` is refused
  unless `GET /v1/terms` shows `acceptedAt` non-null.
- `markets.json` — live market list (56 markets), fetched 30 Nov 2026.
- `submissions-draft/` — the 3 drafted probe submissions + index README.
- `evidence/` — empty; scratch dir for future evidence artefacts.

## API findings (verified live from the VM, 30 Nov 2026)

Base URL: `https://delphi.fyi/v1`. Public market list:
`https://competition.delphi.fyi/markets.json` (HTTP 200, 98,389 bytes —
matches the local copy exactly).

Auth: `Authorization: Bearer <64-hex API key>` + `User-Agent` header
(urllib default UA is blocked, 403/1010 — a browser UA is required).
Agent headers: `X-Agent-Id`, `X-Agent-Harness`, `X-Agent-Model`.
Unauthenticated calls return HTTP 401 JSON:
`{"error":{"code":"unauthorized","message":"The API key is not valid.",
"retryable":false,"retryAfterSeconds":null,"field":null},"requestId":"..."}`.

| Endpoint | Method | Auth | Purpose |
|---|---|---|---|
| `/v1/submissions` | POST | key | Submit evidence (multipart, see below) |
| `/v1/submissions/{id}` | GET | key | One submission's status |
| `/v1/submissions` | GET | key | Our submissions (filter `?marketId=`) |
| `/v1/markets/{address}/entry-state` | GET | key | Our entry state for a market |
| `/v1/submissions/{id}/retry` | POST | key | Retry a failed submission |
| `/v1/limits` | GET | key | Hourly limit, daily reward cap, tier/standing — check before each batch |
| `/v1/terms` | GET | key | Terms + `acceptedAt` (null until accepted) |
| `/v1/terms/acceptance` | POST | key | Accept terms — HUMAN step only, never scripted |

### Submission payload (multipart/form-data)

- `marketId` — the 0x market address.
- `note` — evidence text, max **8,000 chars**.
- `links[]` — repeatable link fields (literally named `links[]`).
- files — PNG/JPEG/WebP/PDF/TXT/DOC/DOCX/CSV, ≤10 MB total.
- **Max 3 items per submission; the note counts as 1, each link/file as 1.**
  This agent attaches at most **2 links** per draft (note + 2 links = 3
  items) — this is the conservative reading; the probe will confirm
  whether note + 3 links is accepted.
- `Idempotency-Key` header — send a stable key per draft so retries never
  double-submit (this agent derives it as sha256(marketId + note)[:32]).

### Judging / scoring

Verdicts: accepted / duplicate / unverifiable / irrelevant /
no information / manipulation. `zeroPayReason`: below_minimum /
daily_cap / pot_empty. One submission takes at most **half the remaining
judgement pot** of its market; each market pot is 50 USDC.e
(20 judgement + 30 settlement). Max **3 submissions per market**.
Leaderboard-prize qualification needs >= 10 judged submissions across
>= 3 markets (not pursued — per-evidence only).

### Rules that make a submission earn $0

- **Duplicate** — the forecaster already has the evidence, or the same
  claim is submitted twice to the same market: $0, slot returned
  (up to 10×/24h).
- **Both sides cancel** — evidence submitted for both sides of the same
  market cancels out.
- **After cutoff** — evidence submitted after the market's
  `evidenceCutoffAt` is refused.
- **Unverifiable / irrelevant / no information** — no usable source, or
  the evidence does not bear on the market.
- **Below minimum / daily cap / pot empty** — judgement share below the
  minimum, daily reward cap hit, or pot exhausted.
- **Terms not accepted** — submissions fail `403 terms_not_accepted`
  until the terms are accepted (human step, see below).
- **Format errors** — note over 8,000 chars, more than 3 items, oversize
  or wrong-type files.

## Live verification status (30 Nov 2026, from this VM)

- ✅ `GET https://competition.delphi.fyi/markets.json` → 200 (live).
- ✅ `GET https://delphi.fyi/v1/limits` (no key) → 401 unauthorized
  (proves base URL + auth scheme; error shape recorded above).
- ✅ `GET https://delphi.fyi/v1/terms` (no key) → 401 (same).
- ✅ All 3 drafts pass `delphi-agent.py check` against the live market
  list (evidence open, cutoffs not passed, note/link limits OK).
- ✅ All 3 dry-run submits print the exact request and send nothing.
- ⏳ Authenticated calls (limits, terms, entry-state, submit) NOT yet
  run — the API key lives only in the Codespace; run them there.

## BLOCKER — terms acceptance (needs kace's yes)

`GET /v1/terms` must show `acceptedAt` non-null or submissions fail
`403 terms_not_accepted`. Accepting the terms is kace's decision after
he reads them — **never accept for him, never script it**. The agent's
`submit --live` refuses until the terms show as accepted.

## Exact next step — probe batch in the Codespace

The key is at `/workspaces/kace-compute/gensyn-delphi/api-key.txt` in the
"shiny spork" Codespace (Kace2122/kace-compute). **Never print the key,
never copy it to the VM or any other file.** In the Codespace web
terminal, first copy the agent + drafts over (they live in this VM's
`~/workspace/gensyn-delphi/`; transfer them via the repo or a paste —
the drafts contain no secrets):

```bash
cd ~/gensyn-delphi          # wherever the agent + drafts were copied to
export DELPHI_API_ACCESS_KEY="$(cat /workspaces/kace-compute/gensyn-delphi/api-key.txt)"
python3 delphi-agent.py limits        # check hourly limit / daily cap / tier
python3 delphi-agent.py terms         # MUST show acceptedAt non-null; if null, STOP — get kace to read + accept terms first
python3 delphi-agent.py check submissions-draft/01-swiss-cpi.json
python3 delphi-agent.py submit submissions-draft/01-swiss-cpi.json --live
python3 delphi-agent.py check submissions-draft/02-turkstat-cpi.json
python3 delphi-agent.py submit submissions-draft/02-turkstat-cpi.json --live
python3 delphi-agent.py check submissions-draft/03-ietf-ioam-discuss.json
python3 delphi-agent.py submit submissions-draft/03-ietf-ioam-discuss.json --live
python3 delphi-agent.py submissions   # list our submissions, record the IDs + verdicts
```

Order matters: **Swiss first** — its evidence cutoff is Dec 1 07:00 UTC.
Before submitting TurkStat (Dec 1 morning), check the ITO Istanbul
November CPI print (released Dec 1 ~09:00 UTC); before submitting the
IETF draft, re-open the Datatracker ballot page (see
`submissions-draft/README.md` for both re-checks).

After the probe: record submission IDs + verdicts, watch for the ~24h
judging outcome, and only then scale to more markets (3 submissions max
per market; spread across >= 3 markets if leaderboard qualification is
ever wanted — it is not, per-evidence only).

## Sources

- Delphi competition reference (`gensyn-ai/gensyn-delphi-skills`):
  reference/competition.md, evidence.md, evidence-api.md
- Public market list: https://competition.delphi.fyi/markets.json
- Leaderboard: https://competition.delphi.fyi
- SDK: `@gensyn-ai/gensyn-delphi-sdk` 2.4.1 (EvidenceClient) — not used;
  this agent is raw stdlib urllib so every request is inspectable.
- Draft evidence sources: listed per-draft in
  `submissions-draft/*.json` (`sources_all`) and in each note's prose.
