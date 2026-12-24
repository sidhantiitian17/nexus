# `nexus app`: ek screen, apna AI, apni files

Insaan ek page par kaam likhta hai aur file jodta hai. Uska apna AI agent kaam karta hai, sirf Nexus
ke commands se. Nexus plan dikhata hai, sirf zaroorat par poochhta hai, aur file tab deta hai jab
insaan dekh kar haan kare. Bharna, naapna aur jaanchna Nexus (Rust) karta hai; samajhna AI karta hai.

    nexus app            # page khulta hai, link ek baar chalta hai
    nexus app --port 47700 --no-open

## Ek kaam ka raasta

1. Page: kaam, files, AI. "Pehle plan dikhayein" lagayein toh plan ki haan ke bina kuch nahi chalta.
2. Nexus AI program ko shuru karta hai. AI ke paas paanch commands: `app_look`, `app_read`,
   `app_plan`, `app_run`, `app_finish`.
3. Plan ke bahar ka step nahi chalta. Plan ke shabd Nexus khud likhta hai, AI ki baat alag dikhti hai.
4. Jo jaankari kahin nahi hai uske liye AI `{{ask:label}}` likhta hai. Page insaan se poochhta hai aur
   value seedha file mein jaati hai. Khaali chhoda toh jagah khaali rehti hai, kuch banaya nahi jaata.
5. Insaan har bhari hui jagah dekhta hai, phir "Sab sahi hai, file dein". Usse pehle download band hai.

| Step | Kya karta hai | Poochhta hai? |
| --- | --- | --- |
| `fill_form` | Word, Excel, PPT form ki khaali jagah bharna. Chhape shabd, formula aur band khaane nahi badal sakte. | nahi |
| `rewrite` | Wahi design, naya text. Har purani line par faisla zaroori, warna `LINES_FORGOTTEN`. | nahi |
| `new_file` | Bina template nayi file (docgen) | nahi |
| `open_path` | Home folder ki ek aur file padhna | haan |
| `save_copy` | Taiyaar file kisi folder mein rakhna. Purani file kabhi nahi badalti. | haan |

Naya step `steps.rs` ki `ACTIONS` list mein judta hai. Koi step ek use case ke liye nahi hai.
Payment, bhejna, delete aur browser ke step abhi nahi hain; woh aayenge toh `approve` ke password
wale raaste se ([HUMAN-APPROVAL.md](HUMAN-APPROVAL.md)).

## Format waisa hi kaise rehta hai

File kholkar sirf text ki jagah badli jaati hai. Tasveer, master, chart aur baaki hisse ke packed bytes
waise hi copy hote hain. Taiyaar file dobara padhi jaati hai: text ke alawa kuch bhi alag ho toh file
phenk di jaati hai (`FORMAT_CHECK_FAILED`).

**Form ki khaali jagah:** `____`, `.....`, `[...]`, `(to be filled)`, lambi khaali lakeer, ek line ke do
label, tick box (haan ya nahi), "Yes / No" wala khaana, aur Word ka "Click or tap here" wala box.
Jis box ki line mein declaration ho use sirf insaan tick karta hai (`PERSON_ONLY`).
"Strike out whichever is not applicable" aur dropdown abhi insaan ke liye chhoot jaate hain.

**Excel aur formula:** formula kabhi nahi badalta, array formula ka koi hissa bhi nahi (`FORMULA_KEPT`).
Pehle se likha number sirf `replace` maangne par badalta hai aur page par "pehle: ..." dikhta hai. Protected
sheet ka band khaana band rehta hai (`CELL_LOCKED`). Har formula ka purana result hatta hai aur file khulte
hi Excel dobara hisaab karta hai. Computer par LibreOffice ho toh Nexus usse nateeje nikalwa kar page par
dikhata hai, `#DIV/0!` jaisi galti ke saath; AI ko sirf galti wale khaane ka naam milta hai. LibreOffice na
ho, ya file bahar se data leti ho, toh page saaf kehta hai ki nateeje jaanche nahi gaye. Asli Microsoft
Excel mein test nahi hua. Pivot table ko Refresh All chahiye.

## AI ko kya dikhta hai

- **Nahi dikhta:** saved details ki value (use `{{GSTIN}}` dikhta hai), insaan ke page par likhe jawab,
  aur PAN, GSTIN, IFSC, Udyam, company number, email, UPI id, 9 se 18 ank ke number, chahe file mein
  hon ya kaam ke text mein (`{{hidden:PAN 1}}`). Error aur `steps.jsonl` mein bhi value nahi hoti.
- **Dikhta hai:** file ka baaki text. Kisi aadmi ka naam, pata, rate ya koi sharton ki line, agar woh
  saved details mein nahi hai, toh cloud wala AI use padhta hai. Form samajhne ke liye yeh zaroori hai.
- 4 akshar se chhoti value aur ek-ek khaane mein tooti hui value chhup nahi paati.
- Model isi computer par chale (`agents.json` se) toh yeh text bhi bahar nahi jaata.

## AI program

Claude Code install ho toh Nexus use bina badle chalata hai. Login us program ka apna hai, Nexus use na
maangta hai na dekhta hai. Use Nexus ke alawa koi tool nahi milta. Woh khud apni tool list batata hai;
usme kuch aur nikle toh permission wale step band ho jaate hain, kyunki aisa AI page ka button khud
daba sakta hai.

Doosra program `~/.nexus/app/agents.json` mein: `[{"name": "Mera AI", "command": ["program", "arg",
"{mcp_config}"]}]`. `{mcp_config}` MCP server wali file ka path hai, `{rules}` niyam ka text. Aise AI
ke liye permission wale step abhi band hain. Codex, OpenCode aur Antigravity ke saath test nahi hua.

Product ke saath Claude Code chalane ke liye Anthropic ke Commercial Terms maanne hote hain:
https://code.claude.com/docs/en/legal-and-compliance (Dec 23, 2026 ko padha).

## Kahan kya rehta hai

`~/.nexus/app` (0700): `facts.json`, `jobs/<id>/` mein `in/`, `out/`, `job.json`, `private.json`,
`steps.jsonl` (command, step, code, samay; AI ki soch nahi). Files encrypt nahi hain, jaise browser ki
apni cookies nahi hoti. Page se kaam mitane par uska folder hat jaata hai.

## Yeh kisse nahi bachata

- Isi user ka koi aur program page ki key ya `facts.json` padh sakta hai. Asli ilaaj alag user hai.
- Insaan bina dekhe haan kar de.
- Jo program `claude` naam se PATH mein pehle mile, wahi chalta hai.
- Jaanch usi parser se hoti hai jisse file badli; tests mein LibreOffice aur Python se alag se dekha gaya.

## Abhi nahi hai

PDF aur scan padhna, portal par upload, digital sign, khaali placeholder wali slide, slide jodna ya
hatana, chart aur SmartArt ka text, voice. Voice sirf `task` ka text likhne ka doosra tareeka hoga.
