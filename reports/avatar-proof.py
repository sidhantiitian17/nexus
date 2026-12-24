#!/usr/bin/env python3
"""AVATAR-21 alive motion + AVATAR-13 live proof (lips rows 24-28, upper+lower sync, dheema lip-sync); AVATAR-02: asal release binary par photo-template 100x43 laal-hood ASCII
character + word-sync lip-sync + WAV amplitude lip-sync."""
import json, math, struct, subprocess, sys, time, wave

BIN = sys.argv[1]
VOICE_WAV = sys.argv[2] if len(sys.argv) > 2 else None
checks = []
def check(name, ok, detail=""):
    checks.append((name, bool(ok), detail))
    print(f"{'PASS' if ok else 'FAIL'} {name} {detail}")

import os
import re
from pathlib import Path

FRAME_W, FRAME_H = 100, 43
MOUTH_ROW, MOUTH_COL, MOUTH_W, MOUTH_H = 24, 42, 17, 5
EYE_ROW, EYE_W = 17, 7

# Checked-in Rust template se exact expected rows pad karke load karo.
# Isse release binary aur current source ke beech drift bhi pakadta hai.
# Supplied original artwork ke against independent golden-file proof nahi hai.
source = (
    Path(__file__).resolve().parents[1] / "native" / "src" / "avatar.rs"
).read_text(encoding="utf-8")
template_match = re.search(
    r"pub const TEMPLATE:\s*\[&str;\s*43\]\s*=\s*\[(.*?)\n\];",
    source,
    re.S,
)
if template_match is None:
    raise RuntimeError("Rust TEMPLATE declaration not found")

template_literals = re.findall(
    r'avatar_row!\(("(?:[^"\\]|\\.)*")\)',
    template_match.group(1),
)
template = [json.loads(s) for s in template_literals]
if len(template) != FRAME_H or any(
    not s.isascii() or len(s) > FRAME_W for s in template
):
    raise RuntimeError("Invalid Rust ASCII template")
template = [s.ljust(FRAME_W) for s in template]

EYE_COLS = [
    template[EYE_ROW].index("8#@@#98"),
    template[EYE_ROW].index("89#@@#8"),
]


def fixed_frame(frame):
    return (
        isinstance(frame, list)
        and len(frame) == FRAME_H
        and all(
            isinstance(row, str) and row.isascii() and len(row) == FRAME_W
            for row in frame
        )
    )


def outside_overlays_matches(frame, allow_mouth=True, allow_eyes=True,
                             allow_motion=False):
    if not fixed_frame(frame):
        return False
    motion_cells = 0
    for row in range(FRAME_H):
        for col in range(FRAME_W):
            mouth = (
                allow_mouth
                and MOUTH_ROW <= row < MOUTH_ROW + MOUTH_H
                and MOUTH_COL <= col < MOUTH_COL + MOUTH_W
            )
            eye = (
                allow_eyes
                and row == EYE_ROW
                and any(x <= col < x + EYE_W for x in EYE_COLS)
            )
            # AVATAR-08: template ke asal glyph preserve; sirf
            # dono upar wale corner (rows 10-16) ke khaali cell
            # ':'/';' fill ho sakte hain, baaki pehle jaisa.
            if not mouth and not eye and frame[row][col] != template[row][col]:
                if 10 <= row <= 16 and template[row][col] == " " \
                        and frame[row][col] in ":;":
                    continue
                # AVATAR-21 alive motion: sirf halke glyph
                # (':'/';') ek density kadam badalte hain ya
                # kinare ke khaali cell mein halki rekha aati
                # hai; ghane glyph (8/9/#/@) kabhi nahi badalte
                # (8 sirf ';' se banta hai), aur kul badlaav
                # seemit hai — chehra bigda nahi.
                if allow_motion and (
                    (template[row][col] in ":;"
                     and frame[row][col] in ":;8")
                    or (template[row][col] == " "
                        and frame[row][col] in ":;")
                ):
                    motion_cells += 1
                    continue
                return False
    return motion_cells <= 160


def strip_ansi(text):
    return re.sub(r"\x1b\[[0-9;]*m", "", text)



def run(*args):
    r = subprocess.run([BIN, *args], capture_output=True, text=True, timeout=60)
    return r.returncode, r.stdout, r.stderr

rc, out, _ = run("avatar", "show", "--state", "speaking", "--viseme", "open")
rows = out.rstrip("\n").split("\n")
check("show exit 0", rc == 0)
check("frame 100x43", fixed_frame(rows),
      f"rows={len(rows)} first_widths={[len(r) for r in rows[:3]]}")
check("hood/face exact outside overlays", outside_overlays_matches(rows))
check("sirf ASCII", out.isascii())

# show ka existing timestamp 0 hua to blink expected hai.
# Open aur blink dono accept; unrelated eye corruption accept nahi.
if fixed_frame(rows):
    actual_eyes = [rows[EYE_ROW][x:x + EYE_W] for x in EYE_COLS]
    # AVATAR-04: narrow asymmetric slits ya deterministic blink.
    check("narrow slit eyes or deterministic blink",
          actual_eyes in [["  @@;  ", "  ;@@  "], [" ;---; ", " ;---; "]])
else:
    check("narrow slit eyes or deterministic blink", False)

frames = {}
for st in ["idle", "listening", "thinking", "speaking", "happy", "error"]:
    rc, o, _ = run("avatar", "show", "--state", st, "--viseme", "rest", "--json")
    frame = json.loads(o)["frame"]
    frames[st] = frame
    check(f"{st}: fixed frame + unchanged non-eye bytes",
          rc == 0 and outside_overlays_matches(frame))  # AVATAR-12 rest outline

check("idle/speaking resting appearance same",
      frames["idle"] == frames["speaking"])

# blink ke waqt saare states ki eyes band ho sakti hain.
# Non-blink par 5 distinct appearances; idle/speaking intentionally equal.
blink_eyes = [" ;---; ", " ;---; "]
valid_state_frames = all(fixed_frame(f) for f in frames.values())
all_blink = valid_state_frames and all(
    [frame[EYE_ROW][x:x + EYE_W] for x in EYE_COLS] == blink_eyes
    for frame in frames.values()
)
check("state appearance (non-blink distinct; blink shared)",
      valid_state_frames
      and (
          all_blink
          or len({tuple(frame) for frame in frames.values()}) == 5
      ))
# Non-blink state distinction is additionally covered explicitly by Rust tests.

# 3. color: laal ANSI
rc, out, _ = run("avatar", "show", "--color")
check("laal three-tier ANSI (dim/normal/bright)",
      "\x1b[2;31m" in out and "\x1b[31m" in out
      and "\x1b[1;91m" in out and "\x1b[0m" in out)

# 4. speak: word-sync viseme timeline
rc, out, _ = run("avatar", "speak", "--text",
                 "Namaste bhai, mera naam Nexus terminal hai", "--fps", "12")
d = json.loads(out)
fr = d["frames"]
visemes = {f["viseme"] for f in fr}
words = [f["word"] for f in fr]
check("speak frames", rc == 0 and d["frameCount"] == len(fr) and len(fr) >= 20,
      f"frames={len(fr)} dur={d['durationMs']}ms")
check("munh hilta hai (>=5 viseme)", len(visemes) >= 5, str(sorted(visemes)))
check("word-sync: shabd kram mein",
      words.index("namaste") < words.index("bhai") < words.index("nexus"))
check("m/b/p par honth band (closed aata hai)", "closed" in visemes)
mouth_rows = {
    tuple(
        row[MOUTH_COL:MOUTH_COL + MOUTH_W]
        for row in f["frame"][MOUTH_ROW:MOUTH_ROW + MOUTH_H]
    )
    for f in fr
}
check("munh ki shape badalti hai",
      len(mouth_rows) >= 4, f"shapes={len(mouth_rows)}")
check("speak: all frames 100x43",
      all(fixed_frame(f["frame"]) for f in fr))
check("speak: template preserved outside mouth/eyes (alive motion seemit)",
      all(outside_overlays_matches(f["frame"], allow_motion=True) for f in fr))

# Existing timeline se non-blink narrow slit eyes ka live proof.
check("speak: narrow glowing slit eyes appear",
      any(
          fixed_frame(f["frame"])
          and [f["frame"][EYE_ROW][x:x + EYE_W] for x in EYE_COLS]
          == ["  @@;  ", "  ;@@  "]
          for f in fr
      ))

# 5. duration stretch (TTS audio ke saath milana)
rc, out, _ = run("avatar", "speak", "--text", "Namaste bhai",
                 "--fps", "10", "--duration-ms", "2000")
d2 = json.loads(out)
check("duration-ms stretch", 1900 <= d2["durationMs"] <= 2100, str(d2["durationMs"]))

# 6. WAV synthetic: khamoshi band, awaaz khula
path = "/tmp/avatar-proof.wav"
with wave.open(path, "wb") as w:
    w.setnchannels(1); w.setsampwidth(2); w.setframerate(24000)
    samples = [0] * 12000 + [int(20000 * math.sin(2 * math.pi * 200 * i / 24000))
                             for i in range(12000)]
    w.writeframes(b"".join(struct.pack("<h", s) for s in samples))
rc, out, _ = run("avatar", "wav", "--file", path, "--fps", "10")
d3 = json.loads(out)
op = [f["openness"] for f in d3["frames"]]
check("wav khamoshi munh band", op[1] < 0.1, f"op={op[1]}")
check("wav awaaz munh khula", op[8] > 0.7, f"op={op[8]}")

# 7. Asli bolti WAV, agar di gayi ho
if VOICE_WAV:
    rc, out, _ = run("avatar", "wav", "--file", VOICE_WAV, "--fps", "12")
    d4 = json.loads(out)
    op4 = [f["openness"] for f in d4["frames"]]
    moving = sum(1 for a, b in zip(op4, op4[1:]) if abs(a - b) > 0.05)
    check("asli voice wav frames", rc == 0 and len(op4) > 100,
          f"frames={len(op4)} dur={d4['durationMs']}ms")
    check("asli awaaz par munh hilta hai", moving > 30 and max(op4) > 0.8,
          f"moving={moving} max={max(op4):.2f} min={min(op4):.2f}")
    # AVATAR-03: lip-sync dheema — viseme changes/second bandha hua.
    # Pehle 121 changes / 154 frame = 9.43/sec tha (flickery).
    vis4 = [f["viseme"] for f in d4["frames"]]
    changes = sum(1 for a, b in zip(vis4, vis4[1:]) if a != b)
    per_sec = changes / (len(vis4) / 12)
    check("lip-sync dheema (changes/sec <= 6.5)", per_sec <= 6.5,
          f"changes={changes} per_sec={per_sec:.2f} (pehle 9.43)")
    # AVATAR-21: chin ke ghane glyph waisi hi; halke
    # ':'/';' saans se ek kadam badal sakte hain.
    check("lips chin se upar (row 29-30 ghane glyph template jaise)",
          all(all(f["frame"][r][c] == template[r][c]
                  for r in (29, 30) for c in range(FRAME_W)
                  if template[r][c] not in " :;")
              for f in d4["frames"]))

# 8. strict args: galat flag/state refuse, exit 2
for args in [["avatar", "show", "--state", "pagal"],
             ["avatar", "speak"],
             ["avatar", "speak", "--text", "hi", "--fps", "99"],
             ["avatar", "wav", "--file", "/nonexistent.wav"],
             ["avatar", "kuchbhi"]]:
    rc, out, _ = run(*args)
    check(f"refuse {' '.join(args[1:])}", rc == 2 and json.loads(out)["ok"] is False)

for name, code in [
    ("red", "31"), ("blue", "34"), ("green", "32"), ("yellow", "33")
]:
    rc, out, _ = run("avatar", "show", "--color", name)
    plain_rows = strip_ansi(out).rstrip("\n").split("\n")
    check(f"rang {name}",
          rc == 0 and f"\x1b[{code}m" in out and fixed_frame(plain_rows))

rc, out, _ = run("avatar", "show", "--color", "pagal")
check("galat rang refuse", rc == 2)

# AVATAR-11: random side code gaya, width hamesha 100
for columns, expected_width in [(100, 100), (108, 100), (109, 100), (120, 100)]:
    env = dict(os.environ, COLUMNS=str(columns), NEXUS_AVATAR_COLOR="red")
    r = subprocess.run(
        [BIN, "avatar", "show", "--hacker"],
        capture_output=True, text=True, env=env, timeout=60,
    )
    wrapped = strip_ansi(r.stdout).split("\n")
    if wrapped and wrapped[-1] == "":
        wrapped.pop()  # println ka aakhri newline; khaali footer line bachi rahe
    dimensions_ok = (
        len(wrapped) == FRAME_H + 2
        and all(len(line) <= expected_width for line in wrapped)
    )
    check(f"hacker COLUMNS={columns}: bounded layout",
          r.returncode == 0 and dimensions_ok)
    check(f"hacker COLUMNS={columns}: status + red",
          "> NEXUS" in r.stdout and "\x1b[31m" in r.stdout)

    if dimensions_ok:
        interior = wrapped[1:-1]
        check(f"hacker COLUMNS={columns}: intact template",
              outside_overlays_matches(interior))
    else:
        check(f"hacker COLUMNS={columns}: intact template", False)

env = dict(os.environ, COLUMNS="120", NEXUS_AVATAR_COLOR="green")
r = subprocess.run(
    [BIN, "avatar", "show", "--hacker"],
    capture_output=True, text=True, env=env, timeout=60,
)
check("env se rang badla (green)",
      r.returncode == 0 and "\x1b[32m" in r.stdout)

# 9. play smoke: animation + shabd dikhta hai
rc, out, _ = run("avatar", "play", "--text", "Namaste bhai", "--fps", "30")
check("play animation", rc == 0 and "\x1b[H" in out and "namaste" in out
      and "\x1b[31m" in out)

# 10. bench: lamba text frames kitni der mein
t0 = time.time()
rc, out, _ = run("avatar", "speak", "--text", "Namaste bhai, Nexus taiyaar hai. " * 40,
                 "--fps", "12")
ms = (time.time() - t0) * 1000
n = json.loads(out)["frameCount"]
check("bench frames tez", ms < 2000, f"{n} frames {ms:.0f}ms ({ms/max(n,1):.3f}ms/frame)")

# 11. AVATAR-05 crazy boot: code assembly -> scan -> ignition ->
# glitch -> stillness, asal release binary par.
t0 = time.time()
rc, out, _ = run("avatar", "boot", "--json", "--fps", "12")
boot_ms = (time.time() - t0) * 1000
db = json.loads(out)
bf = db["frames"]
phases = [f["phase"] for f in bf]
check("boot frames + phases",
      rc == 0 and db["durationMs"] == 3000 and len(bf) >= 30
      and phases[0] == "assemble" and phases[-1] == "still"
      and all(p in phases for p in
              ["assemble", "scan", "ignite", "settle", "still"]),
      f"frames={len(bf)} gen={boot_ms:.0f}ms ({boot_ms/max(len(bf),1):.3f}ms/frame)")
check("boot: all frames 100x43",
      all(fixed_frame(f["frame"]) for f in bf))
nonspace = [sum(c != " " for row in f["frame"] for c in row) for f in bf]
check("boot: code tukdon se chehra banta hai",
      nonspace[0] * 4 < nonspace[-1],
      f"first={nonspace[0]} last={nonspace[-1]}")
check("boot: aankhein ignition par jalti hain, pehle andhera",
      any("@@@" in f["frame"][EYE_ROW] for f in bf if f["phase"] == "ignite")
      and all("@@" not in f["frame"][EYE_ROW]
              for f in bf if f["phase"] in ("assemble", "scan")))
check("boot: scan sweep row scan phase mein",
      all(isinstance(f["scanRow"], int) for f in bf if f["phase"] == "scan"))
still = [f["frame"] for f in bf if f["phase"] == "still"]
check("boot: stillness mein frame bilkul sthir (zero badlaav)",
      len(still) >= 5 and all(f == still[0] for f in still)
      and outside_overlays_matches(still[0]))
glitch = [f for f in bf if f.get("glitch")]
check("boot: glitch localized, chehra untouched",
      len(glitch) >= 1 and all(
          all(f["frame"][r][33:68] == still[0][r][33:68]
              for r in range(11, 32))
          for f in glitch)
      and any(f["frame"] != still[0] for f in glitch))
# boot play smoke: terminal animation + sachcha HUD label
rc, out, _ = run("avatar", "boot", "--fps", "30")
check("boot play terminal + HUD",
      rc == 0 and "\x1b[H" in out and "ASSEMBLING" in out
      and "IGNITION" in out and "READY" in out and "\x1b[31m" in out)

passed = sum(1 for _, ok, _ in checks if ok)
print(f"\n{passed}/{len(checks)} PASS")
sys.exit(0 if passed == len(checks) else 1)
