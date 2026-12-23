# Paper run engine

`nexus trade live` runs one paper trading life in the person's own terminal.
Paper money only: the venue is a model inside the process (`trade_run/venue.rs`)
and nothing here can reach a broker. A paper result proves nothing about a real
account.

    scripts/paper-run.sh                  # practice day, made-up prices
    scripts/paper-run.sh live SYM1,SYM2   # Upstox prices, paper money
    scripts/paper-run.sh replay FILE      # a recorded day (.nxday) or a CSV
    scripts/paper-run.sh days             # which live days are recorded

## What the person is told first

`PAPER TRADING, nakli paisa. Max loss Rs 80. Rs 20 bachega hi.`

The Rs 20 is cash that is never used, so no price can touch it. At Rs 100 it
does **not** cover a broker's auto square-off fee (Rs 75 + GST = Rs 88.50 per
position, a sample value). The engine says so at once and names the amount that
would be enough. If a position is still locked at the close, the paper account
is charged that fee, and the report shows two answers that are never merged:
`priceFloorHeld` and `allChargesFloorHeld`.

## The flow

1. An agent reads `trade_goal`, `trade_market`, `trade_snapshot`.
2. It sends a calculation graph per stock to `trade_check`. Nexus recomputes it
   and returns a certificate, or every mistake with a hint. Five wrong tries and
   the stock is out for this plan.
3. `trade_propose` turns certificates into one plan, or into no trade. Quantity
   never exceeds the certificate; limit, stop and target come only from it, and
   the expected move is worked out from those. `confidenceBps` stays an opinion:
   too low keeps a stock out, but it never moves one ahead. The
   result is tried on a copy of the real floor book before anyone sees it.
4. The person reads the plan and approves it with their own password. There is
   no approve operation for agents: `TRADE_HUMAN_ONLY`.
5. A compiled program trades. No model is called from here on.
6. `trade_status`, `trade_report`; `trade_kill` at any time. The report's
   `fills` list has every buy and sale with its time, price and reason: `STOP`,
   `TARGET`, `DAY_END`, `RESCUE`, `KILL`, `LATE_FILL` or `EARLIER_DAY`. Orders
   recorded by an older version say `NOT_RECORDED`.

No trade is a whole answer. When a proposal ends in no trade, or an agent sends
an empty candidates list, a plan that was still waiting is taken back with its
files, and an approval already signed for it does nothing.

## Rules the engine keeps

- Capital and max loss are fixed at the first start. A later flag that differs is
  refused (`TRADE_TERMS_FIXED`). There is no reset command; the signed reset in
  `tradecore/floor.rs` is not wired up.
- Practice money and live-price money never share a directory
  (`TRADE_SOURCE_MIXED`).
- A buy needs the floor **and** the approved grant. If the grant refuses, the
  floor's reservation is undone. A sale needs neither, only shares that are held.
- The record is on disk before order bytes leave. If it cannot be saved, nothing
  is sent and the engine stops.
- After a crash the engine continues from its journal. Orders that were at the
  venue are looked up in the venue's own record, never sent again. If the
  approval cannot be checked again, only selling goes on.
- Only the newest pending plan can be approved, and none after a no trade. An approval works once.
- Buying stops at 14:45, everything is sold from 15:00, the day closes at 15:30
  IST. What could not be sold is sold first thing on the next day, and no new
  plan starts before that.
- Kill lasts for the day. A new day starts without it, but also without a plan.

## Files (directory mode 0700)

| File | Meaning |
|---|---|
| `engine.journal` | hash-chained state, one line per change, synced to disk |
| `venue.journal` | the paper venue's own orders and fills |
| `engine.sock` | agents talk here, one JSON object per line, at most 256 KiB |
| `pending/<code>.plan` | the plan to approve |
| `recordings/<date>.nxday` | live prices of that day, for a replay |
| `approved/<code>.approval` | `planDigest`, `runId`, `keyId`, `signature` |

`code` is the first 8 hex digits of the `RunPlan` digest. The signature covers
the `RunPlan`, whose `plan_binding` is the hash of the trade text. So a changed
word, like a changed number, makes `pending::decode` refuse.

The journals show damage and edits. They do not stop a program of the same user
from rewriting a whole file with fresh hashes.

## Price history

With Upstox prices the engine asks for today's 1-minute candles at the start and
once a minute, and for the last 30 or so daily candles once a day
(`upstox_live/candles.rs`, two more read-only GET paths).

- `trade_market` then shows the exchange's own open, high, low and volume of the
  day, and `dayFiguresFrom` says so. Without history it says that the figures
  cover only what Nexus has seen since it started.
- A finished minute is taken from the exchange, because ticks name only the last
  quantity and their sum is too low. The running minute is still a low count.
- New snapshot fields: `prev_close`, `daily_closes`, `daily_highs`, `daily_lows`,
  `daily_volumes`, oldest day first.
- A candle never sets the last price, so no order, stop or limit comes from one.
- If history cannot be fetched, one line says why and trading goes on as before.
- Candles are written to the recorded day too, so a replay sees the same charts.
  A version from before this cannot read such a file.

## Recorded days

A live run writes every tick and every data fault to
`recordings/<date>.nxday` as they arrive (`trade_run/record.rs`), with the
engine's own clock reading, tick size, lot and circuit limits. `--record off`
stops that; `--record on` also records a practice day.

- A replay gives the engine the same ticks at the same clock. The same plan then
  gives a byte-identical venue journal
  (`a_recorded_day_gives_byte_identical_orders_and_fills`). An agent asked again
  can still make another plan.
- A replay runs on practice money and on the date of the practice day. Times of
  day stay as they were.
- A crash loses at most the row being written; a power cut can lose the last
  seconds, because rows are not forced to disk one by one.
- If the file cannot be written, passes 512 MB, or the disk has under 256 MB
  free, recording stops with a line on the screen and trading goes on.
- A row that cannot be read refuses the whole file, with its line number.
- Upstox allows keeping its data for private use only, so a recorded day never
  goes into a repository or to anyone else. `.gitignore` leaves `*.nxday` out.

## Known limits

- Paper fills are a model: at most 10% of a tick's volume, never on the tick that
  caused the order, no order book.
- The holiday list ends with 2027 and has no special sessions, like Muhurat
  trading. The charge rates were read from Upstox's public page on 23 December
  2026 and not compared with a real contract note.
- A CSV has no exchange facts, so lot 1, the usual tick size and a 20% band round
  the first price are assumed. One file holds one day; it is replayed on the date
  of the practice day.
- Practice days carry a future date, so that an approval is not already expired.
