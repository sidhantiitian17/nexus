# Upstox live quotes (read only)

`native/src/upstox_live.rs` reads last price, last quantity and trade time for
NSE or BSE equities from an Upstox account. It cannot place, change or see
orders: only five GET paths can be sent, and a test fails if the source names
any other kind of endpoint.

**Status: tested against a fake server only. It has never spoken to Upstox.**
Run the self check on the laptop before relying on it.

## Setup on the laptop

1. On Upstox's Developer Apps page, open the Analytics tab and press Generate
   Token. It lasts one year, is read-only and is free.
2. `nexus secret put --id upstox-analytics --host api.upstox.com`, paste the
   token, press Enter. Nothing shows while you paste; that is intended. Never
   put the token in a chat, a command line or a file.
3. In market hours: `nexus trade live-check --symbols RELIANCE,TCS`. Go on only
   if the last line starts with `OK`.

Steps 2 and 3 need the wiring in `main.rs`.

## What each fact rests on

Read on 2026-12-22 from Upstox's public pages under
`https://upstox.com/developer/api-documentation/`.

| Fact used | Page | State |
|---|---|---|
| Analytics token: read-only, one year, one per account; covers Market Quote and Websocket without a fixed IP | `analytics-token/` | Documented |
| API host `api.upstox.com`; header `Authorization: Bearer ..` | `request-structure` | Documented |
| `GET /v3/feed/market-data-feed/authorize` returns `data.authorized_redirect_uri` | `get-market-data-feed-authorize-v3` | Path and field documented. The page omits the host and the `/v3` prefix; both are inferred from the pages that show them |
| The address works once; sample host `xyz.upstox.com` | same | Documented. Rule used here: `wss`, port 443, a whole-label subdomain of `upstox.com` |
| Subscribe JSON in a binary frame; `ltpc` is the smallest mode; names `ltp`, `ltt`, `ltq`, `cp` | `v3/get-market-data-feed` | Documented |
| Limits: 2 connections, 5,000 `ltpc` keys | `rate-limiting` | Documented |
| Pings are sent when idle | `v3/get-market-data-feed` | Documented, but not how often. We ping too, at half the idle limit |
| REST limits 50/s, 500/min, 2,000/30 min; 429 when passed | `rate-limiting` | Documented |
| Circuit limits, `last_price`, `prev_close_price`: `GET /v3/market-quote/quotes` | `get-full-market-quote-v3` | Documented |
| Key, tick size, lot: `GET /v2/instruments/search` | `instrument-search` | Documented |
| Today's minutes: `GET /v3/historical-candle/intraday/:key/minutes/1`; earlier days: `GET /v3/historical-candle/:key/days/1/:to/:from`; rows of time, open, high, low, close, volume, open interest | `v3/get-intra-day-candle-data`, `v3/get-historical-candle-data` | Documented. Tried on a fake server only |
| The analytics token covers Historical Data | `analytics-token/` | Documented as a category |
| Status names such as `NORMAL_OPEN` | `appendix/market-status` | Names documented, numbers not |

## Not confirmed

- **Protobuf field numbers.** The docs point to
  `https://assets.upstox.com/feed/market-data-feed/v3/MarketDataFeed.proto`.
  It came back as unreadable binary data here and was not fetched another way.
  The numbers in `upstox_live/proto.rs` come from the builder's general
  knowledge of the format, not from a page read for this work. Compare them
  with that file before a live run.
- **Tick size unit.** The docs give none. Their samples (10.0 for RELIANCE, 5.0
  for JOCIL) fit paise, so paise is used.
- **Instrument search with this token.** The token page does not list it. If it
  is refused, connecting ends with `UPSTOX_TOKEN_REFUSED`.
- **Time unit of `ltt`.** Taken as milliseconds. Seconds or microseconds are
  refused with `UPSTOX_TIME`.

A wrong layout is caught in three ways. Every field's wire type is checked. A
feed that gives 20 unreadable frames and no tick stops with
`UPSTOX_FORMAT_MISMATCH`. The self check compares the feed's price and previous
close with the JSON quote, whose fields are documented by name. `Health.layout`
stays `Unchecked` or turns `Doubtful` until that close matches; a run should
start only on `Confirmed`.

- **When a minute's candle is final.** The docs do not say. It is asked for 5 s
  after the minute, and a later change replaces it.

## Behaviour

- `connect` looks up the symbols, then a background thread runs the feed. A
  symbol must match exactly one row; there is no guessing.
- Prices become whole paise. A value more than 0.0001 paisa away is refused.
- If the quote has no circuit limits, a band of 2% around the previous close is
  used. That is tighter than normal, so it can only refuse too much. A share
  with neither is an error.
- When the queue is full, the oldest tick that has a newer one of the same
  symbol goes. The newest of each symbol stays, and drops are counted.
- When a connection ends, waiting ticks are thrown away and the next `poll`
  returns `UPSTOX_STALE`. A symbol is fresh again after its next price.
- Reconnects wait 0.5 s, doubling to 30 s, plus up to half as much again.
- These stop for good: a 401 or 403 from the API, three 401 or 403 in a row
  from the socket, any redirect, a socket address off the domain.
- A tick equal to the last one is skipped. Two real trades with the same price,
  quantity and millisecond therefore count as one.
- There is no proxy support, and a system name lookup has no time limit.

## The token

- It goes only into the header of a request to `api.upstox.com`, after the
  certificate check. The socket code has no access to it.
- Errors are fixed codes. Nothing a server says is copied into one.
- Our own copies are overwritten when dropped. This is best effort: copies in
  the TLS library, freed memory or swap are out of reach.
- It rests in the vault as a 0600 file, not encrypted (see `SECRET.md`).
