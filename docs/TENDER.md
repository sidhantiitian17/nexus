# TENDER-01 — tender/form filling, secured way mein

Form ki scanned copy ko Word mein badal kar company details bharna —
tender filing ka roz ka kaam. Data model ke paas ho toh bhara form
millisecond mein, aur sensitive details model ko dikhe bina.

## Commands

```
# Sensitive details ek baar vault mein (human, stdin se, purpose-bound)
printf %s "$GSTIN" | nexus secret put --id company-gstin --host tender-form
printf %s "$PAN"   | nexus secret put --id company-pan   --host tender-form

# Text-layer form se field skeleton
pdftotext form.pdf form.txt
nexus tender scan-text form.txt skeleton.json

# Asli image scan / scanned PDF se skeleton (local OCR, image
# machine se bahar kabhi nahi). --docx ho toh OCR text ka
# seedha Word bhi. Hindi labels ke liye eng+hin auto (traineddata
# maujood ho toh), speed ke liye --lang eng.
nexus tender scan-image form.png skeleton.json [--lang eng+hin] [--docx scanned.docx]

# Bharo: public values spec mein, sensitive sirf secretRef
nexus tender fill spec.json filled.docx

# Nakli fixture demo + bench
nexus tender demo [outdir]
```

Spec ka roop:

```json
{
  "title": "Tender Application Form",
  "tenderRef": "NIT-2026-001",
  "fields": [
    {"key": "companyName", "label": "Company Name", "value": "Acme Infra Pvt Ltd"},
    {"key": "gstin", "label": "GSTIN", "secretRef": "company-gstin"},
    {"key": "pan", "label": "PAN", "secretRef": "company-pan"}
  ]
}
```

## Secured way — niyam jo code enforce karta hai

- Sensitive key (gst/gstin/pan/aadhaar/account/ifsc/bank/cin/tan/
  udyam/msme, token-based pehchan) ka **plain value spec mein aana
  hi refuse** hai (`TENDER_SECRET_PLAIN_REFUSED`). Value transcript,
  argv ya JSON mein ghumegi hi nahi — sirf `secretRef` naam jaata hai.
- Secret vault se **purpose-bound** (`tender-form`) resolve hota hai.
  Kisi website ke liye bandha secret tender mein nahi chalega, aur
  tender secret kisi site par fill nahi hoga (`SECRET_HOST_MISMATCH`).
- Receipt mein sirf field keys, secret lengths, bytes, SHA-256.
  Value stdout/stderr/audit/list — kahin nahi. Audit har attempt par
  `{id, purpose, outcome}` likhta hai, value kabhi nahi.
- Bhari file **0600** par likhti hai, symlink target refuse. Bhara
  form khud sensitive hai.
- Fail-closed: duplicate key, khaali field, value+ref dono, unknown
  secret — file banti hi nahi. Aadha bhara form kabhi nahi nikalta.
- Same spec + same vault = byte-identical file (deterministic).

Imaandaar seema: bhari file jise milegi use values dikhengi — wahi
tender filing ka maksad hai. Guarantee ye hai ki model/agent aur har
Nexus output channel andha rehta hai, aur value sirf sahi file mein
jaati hai. Vault at-rest 0600 plaintext hai (SECRET-01 wali hi class).

## Scanned form -> Word: kya mumkin hai, kya nahi

- **Text layer wala PDF/scan**: `pdftotext` + `scan-text`, upar
  wala raasta.
- **Asli image scan** (photo/scan, text layer nahi): OCR-01 se
  `scan-image` local tesseract chalata hai aur wahi skeleton
  banata hai jo scan-text banata hai — sensitive label par apne
  aap `secretRef`, har field par `ocrConfidence`. Phir wahi
  secret-blind `fill`. `--docx` se OCR lines ka seedha Word bhi
  banta hai (0600). Scanned PDF poppler (`pdftoppm`, 300dpi,
  max 10 page) se private temp dir mein render hota hai, drop
  par saaf.
- **Route choice**: tesseract subprocess (optional external
  engine), embedded crate/model nahi. Wajah: (1) binary slim —
  OCR code koi nayi dependency nahi laata, binary 6.4MB;
  traineddata+libs alag ~11-12MB (eng 4.0MB + hin 1.1MB +
  libtesseract 3.1MB + liblept 2.6MB; osd 10.6MB nahi chahiye,
  psm fixed hai). Embedded model bhi model files + inference
  runtime ship karega, Hindi support kamzor/aspasht, build
  bhaari. (2) Engine absent ho toh fail-closed
  `OCR_ENGINE_MISSING`, jhootha skeleton kabhi nahi.
  (3) **Vision-model route reject**: form image model ke paas
  jaana secured-way maksad ke khilaaf hai — image machine se
  bahar kabhi nahi jaati.
- **One-command install note**: installer ko tesseract + eng +
  hin traineddata bundle karna hoga (~11-12MB extra) ya
  apt/brew se lagana hoga. Bundled copy ke liye
  `NEXUS_TESSERACT=/path/tesseract` aur `TESSDATA_PREFIX`
  env kaam karte hain. Bina engine ke baaki Nexus pura chalta
  hai, sirf scan-image saaf error deta hai.
- **Security**: argv-only subprocess (shell kabhi nahi,
  canonical absolute input path), 30s timeout par process-group
  kill, input cap 20MB, PDF page cap 10, stdout cap 8MB,
  language list validate (`eng+hin` roop hi). Receipt mein
  sirf field keys/confidence/pages/samaye — OCR text/value
  kabhi nahi. Skeleton aur docx 0600, symlink refuse. Bhare
  form ki scan mein printed value field nahi banti (high-conf
  ya lamba token = value), skeleton mein capture nahi hoti.
- **Confidence niyam**: label mean < 40 wala candidate drop +
  receipt mein `droppedLowConfidence` report; kuch na bache ya
  overall mean < 60 (galat language jaisi haalat) toh poora
  scan refuse `OCR_LOW_CONFIDENCE`. 70 se neeche field
  `lowConfidence` mein flag. Aadha galat form chup-chaap nahi.
- Layout fidelity: bhara form saaf table roop mein banta hai,
  asli form ka exact layout/logo/stamp wala roop nahi. Stamp/
  logo OCR text mein nahi aate (kabhi junk token ban sakte
  hain, confidence niyam unhe drop/flag karta hai). Jahan
  tender authority ka apna format lazmi ho, wahan ye
  draft/attachment ke kaam aayega.
- Handwriting: tesseract printed-text engine hai; haath ki
  likhai is cycle mein test nahi hui aur samarthit nahi maani
  jaaye. Table-heavy form mein label-value jodi line-based
  pehchan par hai; multi-column layout mein field choot sakta
  hai — skeleton hamesha jaanch kar bharo.

## Numbers (VM 1.5 shared CPU, release, nakli fixture)

- 12-field form, 4 secret resolve + docx generation, n=1000:
  p50 0.084ms, p99 0.151ms, file 4451 bytes.
- Skeleton se bhara 5-field form: 0.18ms.
- Live proof 24/24 (reports/tender-proof.py, raw
  baseline-logs/tender-01.json): leak check stdout/audit/list,
  0600 mode, python-docx values, plain-refusal par file nahi bani,
  scan-text raasta, image-scan par khaali skeleton.

## OCR-01 numbers (VM 1.5 shared CPU, tesseract 5.3.4, nakli fixture)

Proof 20/20 (reports/ocr-proof.py, raw baseline-logs/ocr-01.json),
synthetic A4 form PIL se render, 13 fields (12 + signature):

- Clean 300dpi PNG, eng: 13/13 field sahi, mean confidence 95.4,
  wall p50 875ms / p95 989ms (n=20). eng+hin p50 1201ms (n=10) —
  Hindi ke liye ~37% slow, isliye `--lang eng` speed option hai.
- Hindi labels (8, eng+hin): 8/8 sahi key (कंपनी का नाम ->
  companyName, पैन -> pan + secretRef, जीएसटीआईएन -> gstin,
  बैंक खाता -> bankAccount...), mean confidence 95.7. Wahi form
  eng-only par garbage fields bane aur overall-confidence niyam
  ne refuse kiya — jhootha skeleton nahi nikla.
- Brutal noisy variant (1.2° rotation + 60k salt-noise pixel +
  contrast 0.75 + JPEG q65 + 200dpi): 11/13 field mile, 9/13
  exact key (Bank -> accountNumber, Bid Amount (INR) ->
  bidAmountIn; Registered Address aur PAN label noise mein
  nasht). Ye jaan-boojh kar sakht variant hai; saaf scan par
  13/13 hai.
- Image-only scanned PDF 2 page (eng+hin): 16 field, dono page
  ke label mile, dedup ke saath.
- Bhara form scan: GSTIN/PAN/Company value skeleton/receipt
  mein kahin nahi, bhari lines field nahi bani.
- Skeleton -> fill -> docx end-to-end: fill 0.27ms, values
  python-docx se verify, receipt leak-free.
- Engine missing: `OCR_ENGINE_MISSING`, skeleton file bani hi
  nahi.
- Gates: native 261 + 6 supervisor pass (18 naye OCR test),
  unit 42/42, fmt/clippy clean.
