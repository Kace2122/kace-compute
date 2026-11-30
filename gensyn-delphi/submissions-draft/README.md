# Draft submissions — probe batch 1 (DRAFTS ONLY, nothing submitted)

Created 30 Nov 2026 ~16:40–17:00 WIB. Each JSON is the exact payload the
agent will send (marketId + note + links[]); `research_notes` and
`sources_all` are local-only and are never sent. All three pass
`delphi-agent.py check` against the live markets list (verified from the VM
30 Nov 2026). Notes are 1,545–2,251 chars (limit 8,000); 2 links each
(conservative cap — the note counts as 1 of max 3 items).

## The three drafts

| # | Market | Side | Odds at draft | Evidence cutoff | Why it may earn |
|---|--------|------|---------------|-----------------|-----------------|
| 01-swiss-cpi | Swiss FSO Nov CPI YoY >= 1.6% (`0xecace7b6…`) | **NO** | Yes 46% | **Dec 1 07:00 UTC — SUBMIT FIRST** | Exact threshold calc (Nov MoM must be >= -0.10%) + Brent -20% in Nov reverses the energy driver that pushed Oct MoM up |
| 02-turkstat-cpi | TurkStat Nov CPI YoY >= 30.00% (`0x48c2f4d7…`) | **YES** | Yes 67% | Dec 2 05:00 UTC | Exact threshold calc (Nov MoM must be >= +1.05%) — far below recent Nov prints (2023 +3.28%, 2024 +2.24%); only the record-low 2025 print (+0.87%) missed |
| 03-ietf-ioam-discuss | IESG DISCUSS on draft-ietf-mpls-mna-ioam by Dec 3 20:00 UTC (`0xda5d046f…`) | **YES** | Yes 31% | Dec 2 12:00 UTC | Dec 3 telechat is inside the window; 3 ADs filed substantive comments 26 Nov; -21 posted 27 Nov with no commenter confirming resolution; ~11 of ~15 IESG members unballoted |

## Before submitting — Dec 1 morning re-checks (in the Codespace)

1. **Swiss (urgent, cutoff Dec 1 07:00 UTC):** submit as-is; nothing new can
   arrive before the cutoff except the FSO release itself (Dec 2). No update
   needed — do not wait for anything.
2. **TurkStat:** check the Istanbul Chamber of Commerce (ITO) November
   Istanbul CPI, released Dec 1 (~09:00 UTC). If ITO MoM >= ~2%, append one
   line to the note before submitting; if ITO MoM is very soft (<1%),
   reconsider the draft. Cutoff Dec 2 05:00 UTC.
3. **IETF:** re-open the Datatracker ballot page. If any of
   Vyncke / Van de Velde / Linkova has moved to Yes or confirmed -21
   resolves their comments, HOLD this draft (case weakened). If a DISCUSS
   has already been recorded, do NOT submit (evidence about an event that
   already happened earns $0 / duplicate). Cutoff Dec 2 12:00 UTC.

## $0-risk flags (per draft)

- **01 Swiss:** the bar is only -0.10% MoM — a flat November (+0.0%) still
  prints Yes. This is a probability claim, not a certainty. If the judge
  already has the Brent-reversal argument, the duplicate rule may zero it.
- **02 TurkStat:** if November repeats the anomalous 2025 seasonal-discount
  pattern, the print lands just below 30%. The threshold arithmetic itself
  is the novel contribution; a forecaster that already computed +1.05%
  makes this a duplicate.
- **03 IETF:** zero DISCUSS exists so far; the modal outcome remains
  approval. The evidence is a mechanism (telechat + unanswered comments),
  not a recorded event. Weakens fast if commenters confirm -21.
- **All:** one submission takes at most half the remaining judgement pot;
  judgement pots here are $12.60–$18.07 remaining, so a single accepted
  submission is worth at most ~$6.30–$9.03 before any quality split.
  Submitting the same claim twice to the same market earns $0 the second
  time (max 3 submissions/market, but duplicates pay nothing).
