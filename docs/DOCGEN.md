# DOCGEN-01 — Local document generation

Jo cheez code se likhi ja sakti hai woh turant ho jaye. Data milne par
Word/PPT/Excel millisecond mein, design reference se pixel-to-pixel ki
disha, RAG search local — data centre ki latency hi nahi.

## Kaise

OOXML asal mein zip ke andar XML hai. `native/src/docgen.rs` apna
stored-zip writer (CRC32 samet) rakhta hai — **zero nayi dependency**,
koi network nahi, koi model call nahi. Generation shudh CPU kaam hai,
isliye normal laptop par bhi waisa hi tez. Binary 5,947,680 bytes
(docgen se pehle ke aas-paas hi; alag se naapa nahi gaya).

```sh
nexus docgen demo <outdir>                  # report.docx sales.xlsx pitch.pptx
nexus docgen gen docx input.json out.docx   # JSON data se
nexus docgen gen xlsx input.json out.xlsx
nexus docgen gen pptx input.json out.pptx
nexus docgen bench                          # numbers JSON mein
```

JSON shapes: DocSpec `{title, paragraphs:[{text,style}], table:[[..]]}`,
SheetSpec `{sheetName, rows:[[text|number]]}`,
DeckSpec `{title, slides:[{title,bullets,shapes:[{x,y,w,h,fill,text}]}]}`
(shape coords px @96dpi, andar EMU mein badalte hain).

## Naape hue numbers (VM 1.5 shared CPU, n=1000, release)

| Kaam | p50 | p99 | Size |
|---|---|---|---|
| docx (20 para + table) | 0.032ms | 0.042ms | 8,751B |
| xlsx (101 rows) | 0.115ms | 0.157ms | 18,991B |
| pptx (10 slides) | 0.104ms | 0.127ms | 34,302B |
| design raster+diff 1280×720 | pair 3.76ms | — | diff 0.0% |
| RAG query (10,000 docs) | 0.74ms | 0.80ms | build 33ms |

Raw: `reports/baseline-logs/docgen-01.json`.

## Verification

- python-docx: 21 paras, table cell sahi. openpyxl: A1:D101, values sahi.
- LibreOffice headless: teeno format PDF mein convert hue (Writer/Calc/Impress).
- Deterministic: same spec → byte-identical file (test hai).
- Design: reference layout code se dobara → pixel diff 0.0%;
  10px shift par diff 0.65% (naap sach mein pakadta hai).

## Honest limits

- Stored zip hai, compression nahi — file badi hoti hai, generation tez.
  Bade documents par size ka fark badhega; deflate baad mein.
- Styles minimal hain (title/heading/body, ek theme). Pixel-to-pixel
  design abhi rect-layout tak hai; text/font rendering ka pixel match
  nahi naapa — font metrics machine par nirbhar hain.
- RAG TF-IDF hai, embedding nahi — matlab ki samajh model ki hai,
  search ki speed infrastructure ki. Query 0.74ms isliye hai kyunki
  network roundtrip hi nahi; data centre wala RAG wahi latency khata hai.
- Images/charts/formulas abhi nahi. xlsx mein formula ki jagah value jaati hai.
