# Nexus terminal-first UX — draft (Agent 40, Mission Dream 2026-12-20)

Prototype: `code/termux.rs` (zero-dep renderer + tests). Ye draft hai,
shared tree mein kuch edit nahi hua. Integration lane ke liye wiring
neeche hai.

## Aaj ki haalat (padh ke, andaza nahi)

- `native/src/main.rs` `HELP_TEXT` ek hi ~90-line wall hai: har mode,
  har option, ek saath. `parallel`, install, uninstall usmein hain hi
  nahi. Pehli baar terminal kholne wale ko "kaam kya hai" nahi,
  "options ki list" milti hai.
- README phase-history order mein hai (Phase 4, Phase 3, integration,
  phir overview/install). Task order nahi hai: naya user "install kaise,
  pehla kaam kaise" dhoondhta reh jaata hai.
- Achhi cheezein jo pehle se sahi hain aur UX ko todna nahi hai:
  `--help`/`-h` kahin bhi ho toh help, execute kabhi nahi
  (`help_requested` gate); error value-free + `nextStep{kind,flag}`
  (errcontract); bundle approval text chunks + budget cap +
  "padh ke approve karo" warning (bundle.rs `human_readable`);
  exit classes 0/1/2/130 ek hi scheme mein.

## Sidhant (terminal-first)

1. **Ek screen, ek faisla.** Har human screen ek sawaal ka jawab deti
   hai: help = "kya kar sakta hu", status = "haalat kya hai",
   permission = "approve karu ya nahi", error = "ab kya karu",
   install = "chal gaya ya rollback hua".
2. **Machine path pavitra hai.** Pipe par stdout JSONL hi rahega.
   Human rendering sirf TTY par (ya explicit human flag par);
   dono kabhi ek stream mein mix nahi. Agent jo JSONL parse karta hai
   uske liye byte-stable output, insaan ke liye padhne layak screen.
3. **Jhoothi hari batti kabhi nahi.** Partial success = FAIL,
   unknown outcome = reconcile bolo, guess kabhi nahi, spent > cap =
   REFUSE (negative remaining dikhana tamper ko normal banana hai).
4. **Value kabhi echo nahi.** Error/flag rendering mein sirf flag ka
   naam; task id/title/message sanitize (ANSI/control strip, length
   cap) taaki page se aaya text terminal ko hijack na kare.
5. **Rang sajawat hai, matlab nahi.** Color sirf TTY + `NO_COLOR`
   absent par; har verdict shabd mein bhi hai (OK/FAIL/INCOMPLETE),
   pipe/log mein plain text poora matlab deta hai. ASCII, <=100 cols.
6. **Bhasha wahi jo user ki hai.** Human screens Roman Hinglish
   (bundle approval pehle se aisa hai); machine codes/flags English
   canonical. Command naam kabhi translate nahi hote.

## Help hierarchy

```
nexus --help                 Root: task groups, <=30 lines, deep links
nexus help <topic>           parallel | bundle | install | errors | status
nexus <command> --help       Wahi topic screen (existing gate barkarar:
                             help execute nahi karta, chahe value ki
                             jagah hi kyun na aaye)
nexus help <galat>           Exit 2, value-free, valid topics ki list
```

Root help kaam ke hisaab se group hai (chalao / permission-paisa /
machine-data / install), mode ke hisaab se nahi. Har topic screen
pehle command, phir woh niyam jo todne par nuksaan hota hai
(journal zaroori, auto-retry nahi, purge explicit, cap hard).

## Status screen

Agent06 `run_finished` counts se seedha render: run id, progress bar,
%, verdict shabd, poori counts line, aur ek "ab kya" line
(OK / resume / reconcile / validate). Verdict niyam: OK sirf
total>0 aur sab succeeded; terminal < total = INCOMPLETE;
koi bad count = FAIL. Exit code wahi jo contract ka hai (0 sirf OK).
`bundle status` bhi isi pattern par: cap/spent/remaining ek line mein,
spent>cap par REFUSE.

## Permission-budget screen

Bundle `human_readable` ka hi aage ka roop: task, expiry, har chunk
(sites/actions/budget), kul cap, spent, remaining, read-first warning
aakhri line mein — warning sajawat nahi, approval ka hissa hai.
Ek approval ke baad beech mein sawaal nahi, ye screen par likha hai
taaki user ko pata ho woh kis cheez par haan bol raha hai.

## Error screen

Teen sawaal: kya hua (code+message, value-free), dobara try?
(retryable shabd mein; false = "blind retry mat karo"), ab kya?
(nextStep kind + flag naam — taiyaar command kabhi nahi, sahi command
bhi normal approval se guzregi, errcontract ka niyam). Exit class
screen par dikhta hai taaki script aur insaan ek hi baat samjhein.

## Install / uninstall screens

Agent17/18 ke saboot par: install screen version, prefix,
checksum-verified file count, smoke (`nexus --version`) ka verdict,
exact PATH line (rc edit kabhi nahi), rollback ka raasta. Smoke fail
= auto-rollback screen, PATH line tab dikhti hi nahi. Uninstall
screen removed/preserved/foreign/owned-leftover counts; leftover >0
= FAIL + exit 5; data preserve default, `--purge` ka raasta screen
par tabhi jab data bacha ho.

## README ka sujhaav (integration lane ke liye)

Upar task order: 1) ek-command install + `--version` smoke,
2) pehla kaam (interactive + ek JSONL example), 3) parallel,
4) permission/budget, 5) errors/exit codes, 6) uninstall.
Phase-history neeche "design history" mein. Har section ke end mein
`nexus help <topic>` ka pointer, taaki docs aur binary ek doosre se
bichhdein nahi.

## Integration wiring (patch sketch, applied nahi)

1. `native/src/termux.rs` = ye prototype (tests samet); `main.rs`
   `HELP_TEXT` ki jagah `render_help(topic)`, topic pehle subcommand
   se (`parallel --help` -> parallel topic), warna root.
2. `nexus help <topic>` naya mode; unknown topic exit 2 value-free.
3. `parallel status` / `bundle status`: TTY par human render,
   pipe par existing JSONL — `isatty` check ek jagah, renderer pure.
4. Error envelope waisa hi; human error render sirf TTY stderr par.
5. Install/uninstall scripts ke end mein yahi summary lines
   (agent17/18 counts se), taaki teen jagah teen bhasha na ho.

## Imaandaar limits

- Renderer prototype hai: asli binary mein TTY detection, `help`
  mode wiring, README rewrite — kuch bhi shared tree mein nahi gaya.
- ASCII avatar / voice / lip-sync is lane mein nahi hai; ye sirf
  text terminal ki neev hai jispar woh baad mein khada hoga.
- Width fixed <=100 cols hai; chhote terminal par wrap test baaki hai.
- Hinglish strings ka native-speaker review baaki hai; command/flag
  naam jaan-boojh kar canonical rakhe hain.
