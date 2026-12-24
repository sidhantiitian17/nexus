# `nexus build`: app par click karo, badlaav bolo, copy par dekho, phir haan ya wapas

    nexus build <project-folder>        # page khulta hai, link ek baar chalta hai
    nexus build mcp <project-folder>    # insaan ke apne AI ke liye; woh haan nahi kar sakta

Pehla version ek React project chalata hai jisme `index.html` aur `src/` ho (Vite jaisa). Project ke
packages pehle se `node_modules` mein hone chahiye. Nexus kuch install nahi karta.

## Ek chakkar

1. Page par app do baar dikhti hai: **Abhi** (project jaisa hai) aur **Badlaav ke saath** (alag copy).
2. Insaan kisi hisse par click karta hai. Nexus us element ki file, line aur column jaanta hai.
3. Text, rang, size, jagah, class badalna ya hissa hatana seedha hota hai, bina AI ke. Baaki badlaav
   insaan apne shabdon mein likhta hai aur uska apna AI karta hai.
4. Har badlaav ki purani aur nayi line dikhti hai. "Ek kadam wapas" ek badlaav hatata hai.
5. "Haan, project mein lagayein" par hi project ki file likhi jaati hai. Uske baad bhi "Lagaya hua wapas
   lein" chalta hai, jab tak file kisi aur ne na badli ho.

## Kaise bana hai

| File | Kaam |
| --- | --- |
| `compile.rs` | JSX aur TypeScript se seedha JavaScript, Rust mein. Node, Vite ya dev server nahi chalta |
| `project.rs` | kaunsi file padhi ya badli ja sakti hai, import kahan jaata hai |
| `edit.rs` | ek jaancha hua badlaav. Naya code parse na ho toh kuch nahi badalta |
| `draft.rs` | alag copy: sirf badli hui files, project ke bahar. `accept` hi project mein likhta hai |
| `serve.rs` | teen alag address (page, abhi, copy), sirf isi computer par |
| `agent.rs` | AI ke chaar command: `builder_next`, `builder_read`, `builder_edit`, `builder_done` |

- **Click se code tak:** compile karte waqt har asli element ke saath uski jagah likhi jaati hai
  (`data-nx="src/App.tsx:41:9"`). Yeh sirf dikhaye gaye code mein hota hai, project ki file mein kabhi nahi.
- **Copy halki hai:** poora folder copy nahi hota. Dono view ek hi process se aate hain aur jo file nahi
  badli uska taiyaar code dono mein ek hi hai.
- **Line number wahi rehte hain,** kyunki code dobara chhapa nahi jaata, sirf jagah par badla jaata hai.

## Kya pakka hai (test ke saath)

- Haan se pehle project ki koi file nahi badalti. Do files mein se ek bhi beech mein kisi aur ne badli ho
  (`STALE_FILE`) toh dono nahi likhi jaati.
- Haan usi version ki hoti hai jo screen par tha. Uske baad AI ne kuch badla toh `DRAFT_CHANGED`.
- AI tabhi badal sakta hai jab insaan ka request khula ho, aur sirf copy mein. Accept, undo aur hatane ka
  koi command uske paas nahi (`BUILDER_HUMAN_ONLY`). AI ka request khula ho toh haan band rehti hai.
- `.env`, chhupi files aur project ke bahar ki files na dikhti hain na padhi jaati hain, link se bhi nahi.
- App ka apna code page ke button tak nahi pahunchta: address alag hai, key alag hai, aur button sirf
  insaan ke asli click par chalta hai.

## Yeh kisse nahi bachata

- Jo AI usi user ke terminal mein koi bhi command chala sakta hai, woh project ki file seedha badal sakta
  hai ya khud `nexus build` khol sakta hai. Yeh rok sirf Nexus ke raaste par hai. Asli ilaaj alag user hai.
- Insaan bina dekhe haan kar de.
- App ka code browser mein chalta hai aur internet tak ja sakta hai, jaise dev server par.

## Abhi nahi chalta (naam lekar mana hota hai, chupchaap galat nahi)

- CSS modules, Sass, Tailwind, Vue, Svelte, `vite.config` ke plugin, `VITE_` wali settings.
- TypeScript ke `enum`, `namespace`, decorator aur constructor ke `private x`.
- `export * from` kisi CommonJS package se. App ka apna server (`/api`), Node.js aur PostgreSQL.
- Badlaav par page poora dobara khulta hai, isliye app ki state (jaise bhara hua form) chali jaati hai.
- Ek click ek hi jagah chunta hai; ek saath kai versions nahi, sirf "abhi" aur "copy".
- Halka engine (Moli) insaan ko page nahi dikha sakta, isliye page insaan ke apne browser mein khulta hai.

## Onlook se kya liya

Apache 2.0 ke tahat, `guest.js` mein: margin aur padding ka rangeen dikhna (`spacingBands`, `hatchTile`,
`paintSpacing`) aur component ka naam padhna (`nameOf`). Notice
[THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md) mein hai. Unke icons, logo, naam, sounds aur images us
license mein nahi hain aur nahi liye gaye.

Onlook element ki jagah chalte page ke React fiber aur source map se nikalta hai. Nexus khud compile
karta hai, isliye woh jagah pehle se likhi hoti hai aur kisi React version par nirbhar nahi.
