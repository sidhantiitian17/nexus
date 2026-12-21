# TEMPLATE-01 — Template PPT recreation

User problem statement de, template de, bole same-to-same design mein
naya PPT chahiye thode color variation ke saath — millisecond mein.

## Kaise kaam karta hai

Design-as-code: template ek data structure hai (`TemplateSpec` —
layouts, har slot ka exact x/y/w/h, palette, title/body fonts).
Naya content (`ContentSpec` — problem statement ke fields/bullets)
usi template par render hota hai. Geometry aur fonts by construction
exact hain; color variation sirf palette swap hai, layout kabhi
nahi badalta.

```sh
nexus template demo [--out-dir <dir>]   # topic A template + topic B recreation
nexus template parse <file.pptx>        # asli template file parse
```

Demo: builtin `nexus-pitch` template (1280x720, 4 layouts:
title/problem/solution/closing, Georgia/Calibri, teal/amber).
Topic A "Kirana Ledger" template par, topic B "Paani Bachao" wahi
template + indigo/rose variation par.

## Numbers (VM, 1.5 shared CPU)

- Render (4 slides, n=1000): p50 0.079 ms, p99 0.112 ms
- Fidelity: 21 slots, geometry exact, fonts exact, variation mein
  bhi geometry exact; bina variation shape pixel diff 0%
- LibreOffice render: 4 pages, naya text sahi; primary shape ka
  pixel bbox dono decks mein identical (slide1 [0,0,959,9])
- Zero nayi dependency: apna zip writer (docgen) + apna inflate
  reader. Poori nexus binary ~5.9 MB

## Asli user template parse — kya mumkin hai, kya nahi

Parse hota hai (asli deflated .pptx par verify, LibreOffice export):
slide size, theme colors/fonts, har slide ke shapes ka position/size
(EMU exact), solid fill hex, text, font size/bold/typeface.
Isse template ka design-as-code roop ban sakta hai aur naya content
usi geometry par render ho sakta hai.

Parse/recreate nahi hota (imaandaar list, CLI bhi yahi bolta hai):
- Slide master/layout se inherited design (background, placeholder
  style) slide XML mein hota hi nahi
- Pictures ke bytes copy ho sakte hain, design-as-code nahi bante
- Charts/tables/SmartArt (graphicFrame), animations/transitions
- Gradient/pattern fill, shadow/effects, line style
- Grouped shapes ke nested transform
- schemeClr seedha hex nahi — theme se resolve karna padega
- Text wrap/line-break viewer ke font metrics par hai: geometry
  exact, lekin lamba text slot se bahar ja sakta hai

Matlab: saaf template (shapes + text + solid colors) same-to-same
recreate hoga; photo/chart/animation bhara template aadha recreate
hoga aur woh hissa pehle se bata diya jayega, chhupaya nahi jayega.
