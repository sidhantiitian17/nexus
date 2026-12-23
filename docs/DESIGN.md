# DESIGN-01 — Premium design proven workflow

Design ke proven niyam machine-readable hain, sadharan page
design-as-code se premium banta hai, UI change millisecond se neeche.

## Niyam (machine-readable: `nexus design rules`)

- Spacing: har margin/padding 8pt grid par snap
- Typography: type scale 12/14/16/20/24/32/40/56 px, beech ka size nahi;
  body 16px/1.5 line-height, line <= 65ch; heading weight 700/1.15
- Color: text/background contrast WCAG AA >= 4.5:1, code enforce karta
  hai — kam ho toh text kadam-kadam gehra/halka hota hai jab tak pass na ho
- Hierarchy: ek hero sabse bada, phir subtitle, body, button, card, footer
- Radius 12px, button padding >= 16px, card padding >= 24px

## CLI

```
nexus design rules          # niyam JSON mein
nexus design demo [outdir]  # before/after HTML + metrics + bench
```

## Numbers (VM 1.5 shared CPU, release, n=1000)

- Before score 10/100 (spacing 0%, type 0%, contrast 0%, min contrast 1.61:1)
- After score 100/100 (spacing 100%, type 100%, contrast 100%, min 4.65:1)
- premiumize+render p50 0.018ms, p99 0.041ms
- Voice text -> change -> render p50 0.016ms, p99 0.034ms

## Voice command

Bolne se text tak STT model ka kaam hai — woh latency Nexus ke bahar hai
aur upar ke number mein nahi hai. Text aate hi deterministic grammar:
"background indigo karo", "heading bada karo", "spacing badhao",
"make the button teal", "title ... rakho". Change ke baad niyam dobara
enforce hote hain, isliye voice change se bhi contrast nahi tootta.

## Honest limits

- "Premium" ka naapne layak hissa hi enforce hota hai; brand, imagery,
  taste model/insaan ka hai.
- Render abhi HTML/CSS string hai; asli browser paint ka samay ismein
  nahi hai (warm click/extract numbers alag se naape hue hain).
- Contrast fix rang ko gehra/halka karta hai — brand rang exact rakhna
  ho toh background badalna padega, ye trade-off chhupaya nahi gaya.
- Layout ek column ka hai; grid/multi-section layout agla kadam hai.
