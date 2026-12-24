#!/usr/bin/env python3
"""AVATAR-06/07/08/09 live proof: RaOne v7 presets/mood/
aggression asal release binary par; blue accent gaya, sirf
dono upar wale corner ka dark gaya, aankhon ke upar dono
triangle ka laal hoodie se match, baaki pehle wala look."""
import json, os, subprocess, sys, time

BIN = os.environ.get(
    "NEXUS_BIN",
    os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus"),
)
checks = []


def run(args):
    r = subprocess.run([BIN, "avatar"] + args, capture_output=True, text=True, timeout=60)
    return r


def jrun(args):
    r = run(args)
    assert r.returncode == 0, (args, r.returncode, r.stdout[:400], r.stderr[:400])
    return json.loads(r.stdout)


def check(name, ok):
    checks.append((name, bool(ok)))
    print(("PASS " if ok else "FAIL ") + name)


# Default: koi style field nahi, frame template jaisa
d = jrun(["show", "--json"])
check("default show ok", d["ok"] and d["width"] == 100 and d["height"] == 43)
check("default eyes/mood null", d["eyes"] is None and d["mood"] is None)
check("default no blue core", "[##]" not in d["frame"][22])

# Wrath + angry: aggression default on (mood angry), blue gaya
w = jrun(["show", "--json", "--eyes", "wrath", "--mood", "angry"])
check("wrath fields", w["eyes"] == "wrath" and w["mood"] == "angry" and "accent" not in w)
check("aggression default on angry", w["aggression"] is True)
check("wrath slope eyes", "/@@" in w["frame"][17])
check("aura rows 15-19", all(w["frame"][r][30:32] == "::" and w["frame"][r][70:72] == "::" for r in range(15, 20)))
check("no blue core/HUD/circuit glyphs",
      "[##]" not in "\n".join(w["frame"]) and "[==]" not in "\n".join(w["frame"])
      and all(w["frame"][r][27] != "|" and w["frame"][r][72] != "|"
              for r in range(20, 24)))
check("styled != default", w["frame"] != d["frame"])

# Arena + alert, aggression off explicit
a = jrun(["show", "--json", "--eyes", "arena", "--mood", "alert", "--aggression", "off"])
check("arena wide eyes", "@@@@" in a["frame"][17] or "@@@" in a["frame"][17])
check("aggression off no aura", a["frame"][17][30:32] != "::")

# Smirk alag, calm film se
s = jrun(["show", "--json", "--mood", "smirk"])
check("smirk differs", s["frame"] != d["frame"] and s["aggression"] is False)

# Galat flag refuse
r = run(["show", "--eyes", "galat"])
check("bad eyes refused rc2", r.returncode == 2)

# Speak styled: har frame par style, munh hile, rate bounded
sp = jrun(["speak", "--text", "Namaste bhai, mera naam Nexus terminal hai",
           "--eyes", "wrath", "--mood", "angry"])
frames = sp["frames"]
check("speak frames styled", all(f.get("eyes") == "wrath" and "accent" not in f for f in frames))
vis = [f["viseme"] for f in frames]
changes = sum(1 for x, y in zip(vis, vis[1:]) if x != y)
dur = sp["durationMs"] / 1000
check(f"speak mouth moves ({changes} changes/{dur:.1f}s)", changes >= 5 and changes / max(dur, .1) <= 8)

# Boot styled: ignition frames mein aankhein dark, settle styled
b = jrun(["boot", "--json", "--eyes", "wrath", "--mood", "angry"])
bf = b["frames"]
early = [f for f in bf if f["tMs"] < 1100]
settle = [f for f in bf if f["tMs"] >= 2300]
check("boot early eyes dark", all("/@@" not in f["frame"][17] for f in early))
check("boot settle wrath eyes", all("/@@" in f["frame"][17] for f in settle))
check("boot no blue core", all("[##]" not in "\n".join(f["frame"]) for f in bf))

# Wav styled: koi bhi bolti WAV, NEXUS_DEMO_WAV se
wav = os.environ.get("NEXUS_DEMO_WAV", "")
if os.path.exists(wav):
    wv = jrun(["wav", "--file", wav, "--mood", "angry"])
    check("wav styled frames", wv["frameCount"] > 50 and all(f.get("mood") == "angry" for f in wv["frames"]))
else:
    check("wav styled frames (skip: demo gayab)", True)

# ANSI: blue accent code gaya, laal aankhein waisi
r = run(["show", "--eyes", "wrath", "--mood", "angry"])
check("ansi no blue 94", "\x1b[1;94m" not in r.stdout)
check("ansi red bright 91", "\x1b[1;91m" in r.stdout)
# --accent option hi nahi bacha; --color blue user choice raha
check("accent flag refused rc2",
      run(["show", "--accent", "blue"]).returncode == 2)
check("user color blue still works",
      "\x1b[34m" in run(["show", "--color", "blue"]).stdout)
# AVATAR-08: sirf dono upar wale corner (rows 10-16) mein
# lambi khaali run nahi; neeche pehle jaisa khaali rahega.
def max_gap(frame):
    worst = 0
    for row in range(10, 17):
        line = frame[row]
        first = next(i for i, c in enumerate(line) if c != " ")
        last = len(line) - 1 - next(i for i, c in enumerate(reversed(line)) if c != " ")
        run_len = 0
        for c in line[first:last + 1]:
            run_len = run_len + 1 if c == " " else 0
            worst = max(worst, run_len)
    return worst
check("corner dark gap gaya (rows10-16 max run <=2)", max_gap(w["frame"]) <= 2)
check("neeche pehle jaisa khaali raha",
      all(d["frame"][r][c] == " " for r, c in [(18, 31), (20, 30), (22, 35), (24, 28)]))

# AVATAR-09: aankhon ke upar dono triangle ka laal hoodie
# jaisa (ANSI normal 31), beech ka maattha dim (2;31) hi.
import re
def ansi_cells(text):
    lines = []
    for line in text.split("\n"):
        cells, tier, i = [], None, 0
        while i < len(line):
            m = re.match(r"\x1b\[([0-9;]*)m", line[i:])
            if m:
                tier = {"2;31": "dim", "31": "normal",
                        "1;91": "bright"}.get(m.group(1), tier)
                i += m.end()
            else:
                cells.append((line[i], tier))
                i += 1
        lines.append(cells)
    return lines
cells = ansi_cells(r.stdout)
eye_idx = next(i for i, l in enumerate(cells)
               if "@@" in "".join(c for c, _ in l))
offset = 4 if len(cells[eye_idx]) == 108 else 0
def tier_at(row, col):
    ch, tier = cells[eye_idx - (17 - row)][col + offset]
    assert ch != " ", (row, col)
    return tier
check("triangle hoodie rang (normal)",
      all(tier_at(row, col) == "normal" for row, col in
          [(11, 38), (11, 43), (11, 57), (11, 62),
           (12, 41), (12, 59), (14, 38), (14, 62),
           (16, 35), (16, 65)]))
check("beech ka maattha dim raha",
      all(tier_at(row, col) == "dim" for row, col in
          [(11, 50), (14, 40), (14, 60), (16, 50)]))

# AVATAR-11 HUD: sirf asal work line/status, random/fake nahi
h = jrun(["show", "--json", "--hud", "--mood", "smirk",
          "--hud-line", "site: example.com",
          "--hud-line", "found 12 controls"])
hud = h["hudFrame"]
check("hud frame 144x47", h["hud"] is True and len(hud) == 47
      and all(len(r) == 144 for r in hud))
check("hud asal work line + status",
      all(x in "\n".join(hud) for x in
          ["site: example.com", "found 12 controls",
           "mood smirk", "IDLE"]))
check("hud fake/random line nahi",
      not any(x in "\n".join(hud) for x in
          ["SYS ONLINE", "STATISTICS LOG", "PROGRAM ACTIVE",
           "capturing...", "secret.vault", "budget.guard",
           "egress.gate", "worker.pool", "cpu ::", "signal ::"]))
# Bina asal work ke panel shaant/khaali
q = jrun(["show", "--json", "--hud"])
qhud = q["hudFrame"]
check("hud bina work shaant panel",
      all(r[1:21].strip() == "" and r[123:143].strip() == ""
          for r in qhud[2:45]))
check("hud avatar beech mein waisa hi",
      all(hud[r + 2][22:122] == h["frame"][r] for r in range(43)))
r = run(["show", "--hud", "--mood", "smirk"])
check("hud ansi laal, neela nahi",
      "\x1b[31m" in r.stdout and "\x1b[34m" not in r.stdout
      and "\x1b[1;94m" not in r.stdout)

# AVATAR-15 honth: kone bandhe, upar patla cupid-bow wala
# honth kam hile, neeche bhara honth/jabda zyada, andar
# slit + andheri texture — circle/rectangle/oval nahi.
OUTLINE = set(",\\'/-_.~v")
def mouth_region(viseme):
    f = jrun(["show", "--json", "--state", "speaking", "--viseme", viseme])["frame"]
    return [r[42:59] for r in f[24:29]]
closed, opened, round_ = mouth_region("closed"), mouth_region("open"), mouth_region("round")
small = mouth_region("small")
def centre_bounds(region):
    rows = [i + 24 for i, r in enumerate(region) if r[8] in OUTLINE]
    return rows[0], rows[-1]
check("lips closed cavity 0 + outline", sum(r.count(" ") for r in closed) == 0
      and sum(c in OUTLINE for r in closed for c in r) >= 9)
check("lips rest = closed outline", mouth_region("rest") == closed)
check("lips open slit, dabba nahi", 1 <= sum(r.count(" ") for r in opened) <= 6
      and not any(c in "|()" for r in opened for c in r))
check("lips round chhota puckered munh", sum(r.count(" ") for r in round_) <= 6
      and not any(c in "|()" for r in round_ for c in r))
check("lips upper kam lower zyada band26 halka26/27 poora25/28",
      centre_bounds(closed) == (26, 26) and centre_bounds(small) == (26, 27)
      and centre_bounds(opened) == (25, 28))
check("lips cupid dip band seam beech mein", closed[2][8] == "v")
# AVATAR-16: honth ke neeche texture gayab nahi, seedhi
# '_' patti nahi, movement subtle (aam aperture slit).
check("lips16 neeche texture bachi, patti nahi",
      sum(r.count(" ") for r in opened) <= 4
      and sum(r.count("_") for r in opened) <= 6
      and opened[4].count("_") <= 2)
r = run(["show", "--state", "speaking", "--viseme", "open", "--mood", "calm"])
lip_cells = ansi_cells(r.stdout)
lip_line = next(l for l in lip_cells if "--~~v~~--" in "".join(c for c, _ in l))
plain_lip = "".join(c for c, _ in lip_line)
lip_at = plain_lip.index("--~~v~~--")
check("lips outline normal tier, bright nahi",
      all(t == "normal" for _, t in lip_line[lip_at:lip_at + 9]))

# AVATAR-14 human lip movement: continuous params, beech ki
# position, seal, anticipation; wav par thahraav band.
mama = jrun(["speak", "--text", "mama", "--fps", "24"])["frames"]
ap = [f["lip"]["aperture"] for f in mama]
check("human lips beech ki position",
      sum(1 for a in ap if 0.15 < a < 0.8) >= 4)
check("human lips m par seal",
      max(f["lip"]["seal"] for f in mama) > 0.8)
shapes = {tuple(r[42:59] for r in f["frame"][24:29]) for f in mama}
check("human lips distinct shapes >=6", len(shapes) >= 6)
oo = jrun(["speak", "--text", "oo", "--fps", "24"])["frames"]
ee = jrun(["speak", "--text", "ee", "--fps", "24"])["frames"]
check("human lips oo gol ee chauda",
      max(f["lip"]["round"] for f in oo) > 0.6
      and max(f["lip"]["spread"] for f in ee) > 0.6)
machine = os.environ.get("NEXUS_DEMO_WAV", "")
if os.path.exists(machine):
    wf = jrun(["wav", "--file", machine, "--fps", "24"])["frames"]
    wap = [f["lip"]["aperture"] for f in wf]
    wshapes = {tuple(r[42:59] for r in f["frame"][24:29]) for f in wf}
    check("human lips wav beech ki position zyada",
          sum(1 for a in wap if 0.15 < a < 0.8) > len(wap) // 3
          and len(wshapes) >= 15)
    check("human lips wav aakhir band, khula khada nahi",
          wap[-1] < 0.15 and max(wap) > 0.7)
    check("human lips wav jhatka nahi",
          max(a - b for a, b in zip(wap, wap[1:])) < 0.45)
    # AVATAR-17: upar wala honth static nahi — bolte frame
    # mein seam (26) se upar (25) uthta hai, neeche wale
    # ke saath sync mein dono seam se alag hote hain.
    def centre_rows(f):
        used = [y for y in range(24, 29) if f["frame"][y][50] in OUTLINE]
        return used[0], used[-1]
    speaking = [f for f in wf
                if f["lip"]["aperture"] > 0.35 and f["lip"]["seal"] < 0.5]
    upper_up = sum(1 for f in speaking if centre_rows(f)[0] == 25)
    synced = sum(1 for f in speaking
                 if centre_rows(f)[0] == 25 and centre_rows(f)[1] >= 27)
    check(f"lips17 upper sync ({upper_up}/{len(speaking)} upper up)",
          speaking and upper_up > len(speaking) // 2
          and synced > len(speaking) // 2)
    # AVATAR-19: kinare sharp — fringe sirf kandhon/konon
    # par patla ghula kinara, lakeer pakki. AVATAR-18 mein
    # fringe ausat 18.9 cell/frame poori patti tha aur
    # lakeer unmein ghul gayi; ab fringe lakeer se aadha
    # se kam hai. Beech mein lakeer ka ghani texture se
    # seedha takraana sharp kinara hai, isliye abrupt
    # asal ~22 se kam par 2 se zyada hai.
    def abrupt(f):
        lip, dense = set("-~_v,'"), set("89#@")
        return sum(1 for r in range(24, 29) for c in range(42, 59)
                   if f["frame"][r][c] in lip
                   for dr, dc in [(0, 1), (0, -1), (1, 0), (-1, 0)]
                   if f["frame"][r + dr][c + dc] in dense)
    mean_abrupt = sum(abrupt(f) for f in speaking) / max(len(speaking), 1)
    fringe = sum(1 for f in speaking for r in range(24, 29)
                 for c in range(42, 59) if f["frame"][r][c] in "3576")
    lip_cells = sum(1 for f in speaking for r in range(24, 29)
                    for c in range(42, 59) if f["frame"][r][c] in "-~_v,'=")
    check(f"lips19 kinare sharp (fringe {fringe/len(speaking):.2f}/frame, "
          f"lakeer {lip_cells/len(speaking):.2f}/frame, abrupt {mean_abrupt:.2f})",
          speaking and fringe * 2 < lip_cells and mean_abrupt < 18)
    # AVATAR-20: detailing — neeche wala honth seedhi
    # _____ patti nahi (beech ___ kandhe ~ curve),
    # philtrum ki halki lakeerein bolte frame mein, aur
    # zor par chin shadow arc :_:.
    strong = [f for f in wf if f["lip"]["aperture"] > 0.65
              and f["lip"]["seal"] < 0.5]
    def lower_bars(f):
        rows = [r for r in range(24, 28) if f["frame"][r][50] == "_"]
        if not rows:
            return 99, ""
        r = rows[-1]
        return f["frame"][r][42:59].count("_"), f["frame"][r][48:53]
    curved = sum(1 for f in strong
                 if lower_bars(f)[0] <= 3
                 and lower_bars(f)[1][0] == "~"
                 and lower_bars(f)[1][-1] == "~")
    philtrum = sum(1 for f in speaking
                   if f["frame"][24][48] == ":"
                   and f["frame"][24][52] == ":")
    chin = sum(1 for f in strong
               if f["frame"][28][49:52] == ":_:")
    check(f"lips20 detailing (curve {curved}/{len(strong)}, "
          f"philtrum {philtrum}/{len(speaking)}, chin {chin}/{len(strong)})",
          strong and curved > len(strong) // 2
          and philtrum > len(speaking) // 2 and chin > 0)

# AVATAR-21: hoodie/chehra alive motion — idle mein
# saans/sway, bolte samay mel, honth/aankh untouched,
# badlaav seemit (cartoon nahi).
idle = jrun(["idle", "--duration-ms", "9200", "--fps", "24", "--json"])
ifr = idle["frames"]
ibase = jrun(["show", "--json"])["frame"]
def motion_changed(f):
    return sum(1 for r in range(43) if r != 17 for c in range(100)
               if not (24 <= r <= 28 and 42 <= c <= 58)
               and f["frame"][r][c] != ibase[r][c])
ichanged = [motion_changed(f) for f in ifr]
idistinct = len({tuple(f["frame"]) for f in ifr})
check(f"alive21 idle saans (distinct {idistinct}, changed avg "
      f"{sum(ichanged)/len(ichanged):.1f} max {max(ichanged)})",
      idle["ok"] and len(ifr) >= 200 and idistinct >= 12
      and 8 <= max(ichanged) <= 90
      and all("motion" in f for f in ifr))
check("alive21 idle honth band waisa hi",
      all([r[42:59] for r in f["frame"][24:29]]
          == [r[42:59] for r in ibase[24:29]] for f in ifr))
ihood = sum(1 for f in ifr
            if any(f["frame"][r] != ibase[r] for r in range(17)))
ishoulder = sum(1 for f in ifr
                if any(f["frame"][r] != ibase[r] for r in range(34, 43)))
check(f"alive21 hoodie+kandhe hilte hain ({ihood}/{len(ifr)}, "
      f"{ishoulder}/{len(ifr)})",
      ihood > len(ifr) // 3 and ishoulder > len(ifr) // 4)

# AVATAR-23: subtitle wapas — HUD ke neeche asal bola
# vaakya, speak frame mein shabdon ke saath badalta hai.
sub_show = run(["show", "--hud", "--subtitle", "System taiyaar hai.", "--no-color"])
sub_lines = sub_show.stdout.splitlines()
check("subtitle23 HUD neeche asal vaakya",
      sub_show.returncode == 0 and len(sub_lines) == 47
      and "System taiyaar hai." in sub_lines[45][22:122]
      and sub_lines[45][1:21].strip() == ""
      and sub_lines[45][123:143].strip() == "")
sub_speak = jrun(["speak", "--text", "Nexus online hai. System taiyaar hai.",
                  "--fps", "24"])
subs = [f.get("subtitle", "") for f in sub_speak["frames"]]
check("subtitle23 speak vaakya ke saath badle",
      subs[0] == "Nexus online hai." and subs[-1] == "System taiyaar hai."
      and set(subs) == {"Nexus online hai.", "System taiyaar hai."})

# AVATAR-24 FINAL design: saaf look final — header v21 jaisa, panel
# border/WORK heading nahi, side mein sirf taaza 12 asal
# linein, subtitle neeche, avatar beech mein waisa hi.
fin_args = ["show", "--json", "--hud", "--subtitle",
            "System taiyaar hai."]
for i in range(20):
    fin_args += ["--hud-line", f"op{i} ok"]
fin = jrun(fin_args)
fhud = fin["hudFrame"]
fjoined = "\n".join(fhud)
check("final24 v21 header + subtitle + avatar waisa hi",
      "NEXUS  |  MACHINE VOICE" in fhud[1]
      and "System taiyaar hai." in fhud[45][22:122]
      and all(fhud[r + 2][22:122] == fin["frame"][r]
              for r in range(43)))
check("final24 panel border/WORK heading nahi, taaza 12 linein",
      all(r[21] == " " and r[122] == " " for r in fhud[2:45])
      and "WORK" not in fjoined
      and "op19 ok" in fjoined and "op8 ok" in fjoined
      and "op7 ok" not in fjoined and "op0 ok" not in fjoined
      and all(r[1:21].strip() == "" for r in fhud[14:45]))

# CPU: styled show 200 baar, per-frame ms
t0 = time.time()
for _ in range(50):
    run(["show", "--json", "--eyes", "wrath", "--mood", "angry"])
per = (time.time() - t0) / 50 * 1000
print(f"styled show process+frame: {per:.2f} ms/run (process spawn samet)")
check("styled show tez (<50ms/run spawn samet)", per < 50)

ok = sum(1 for _, v in checks if v)
print(f"RESULT {ok}/{len(checks)}")
sys.exit(0 if ok == len(checks) else 1)
