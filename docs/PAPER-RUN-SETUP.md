# Paper run on your own laptop (Linux, x86-64)

Paper money only. Nothing here can place a real order.

Every command has the full path `/usr/local/bin/nexus`. If you have an older `nexus` somewhere else, a bare
`nexus` may start that one.

## Once
1. Install the program as root, so no other program can swap it:
   `sudo install -o root -g root -m 0755 nexus /usr/local/bin/nexus`
   `sudo install -o root -g root -m 0755 scripts/paper-run.sh /usr/local/bin/nexus-paper-run`
2. Make your approval key. It asks for your password:
   `sudo -k /usr/local/bin/nexus approve init`
3. Connect Claude Code to the live run:
   `claude mcp add nexus -- /usr/local/bin/nexus --mcp`
   If it says that `nexus` already exists, run `claude mcp remove nexus` first, then the line again.
   `claude mcp get nexus` must show `/usr/local/bin/nexus`.
4. Live prices only: make a read-only Analytics Token in Upstox, then store it. What you type stays hidden:
   `/usr/local/bin/nexus secret put --id upstox-analytics --host api.upstox.com`

Never paste the token into a chat or an agent.

## Newer version
Stop the engine with `Ctrl+C`, run the two lines of step 1 again from the new folder, and open Claude Code again.
Key, token, Claude Code entry and paper money stay as they are.

## Every trading day
1. After 9:15 check the prices: `/usr/local/bin/nexus trade live-check --symbols IDEA,YESBANK`
2. Start the engine and leave its window open: `nexus-paper-run live`
3. Tell Claude Code: `trade_goal padho aur kaam shuru karo`
4. Read the plan. If you agree, run the approve command shown with it, with the full path:
   `sudo -k /usr/local/bin/nexus trade approve <code>`. Then type the short code.

Look: `/usr/local/bin/nexus trade ctl status`. Stop: `/usr/local/bin/nexus trade ctl kill`.

The live run records the day by itself, as long as its window stays open. See what is recorded with
`nexus-paper-run days`, and run a day again on practice money with `nexus-paper-run replay <file>`.
Recorded prices are for your own use only: do not share the files or put them in a repository.

## Practice without Upstox
`nexus-paper-run practice` uses made-up prices and prints the matching `claude mcp add` line.
Practice money and live-price money are kept apart.
To see a sale at the stop, practise on a falling day: `SCENARIO=slow_bleed SPEED=10 nexus-paper-run practice`.

## Known limits
- Upstox prices came in on a real day (23 December 2026), but no buy or sale has been tried on them yet. The engine
  refuses to start when its price check fails.
- Charge rates are from Upstox's public page of the same day, not from a contract note. A money life that has started
  keeps the rates it started with.
- A program running as your own user can still show you false text or change your own files.
  See HUMAN-APPROVAL.md. A separate Linux user for the agent is the stronger setup.
