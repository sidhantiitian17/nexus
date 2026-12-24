//! Agent40 terminal-first UX renderer (Mission Dream 2026-12-20), integrated by agent43:
//! `nexus help [topic]` wired in main.rs; status/permission/error/
//! install renderers library-only for now (TTY wiring parked).
//! Zero deps, plain `rustc`. Design rules (docs/TERMINAL-UX.md):
//! - Machine path unchanged: piped stdout stays JSONL. Human rendering is
//!   for TTY / explicit `--human`-style display only, never mixed into JSONL.
//! - Every untrusted string (task id, chunk title, error message) is
//!   sanitized: control/ANSI stripped, length capped. Values that could be
//!   secrets are never echoed by the error renderer (flag names only,
//!   mirroring errcontract::ArgError).
//! - Partial success never renders as OK. Spent > cap renders as tamper
//!   refusal, not as a negative remaining balance.
//! - Deterministic: same input -> byte-identical output. ASCII only,
//!   <= 100 cols, no color unless caller proves TTY && NO_COLOR unset.

pub const MAX_COLS: usize = 100;
const MAX_FIELD: usize = 80;

/// Strip control chars (incl. ESC, so ANSI injection dies), collapse
/// whitespace runs to one space, cap at MAX_FIELD chars with `...`.
pub fn sanitize(raw: &str) -> String {
    let mut out = String::new();
    let mut last_space = true; // also trims leading space
    for ch in raw.chars() {
        if ch.is_control() || ch == '\u{7f}' {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
            continue;
        }
        if ch == ' ' || ch == '\t' {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
            continue;
        }
        out.push(ch);
        last_space = false;
    }
    let trimmed = out.trim_end().to_string();
    if trimmed.chars().count() > MAX_FIELD {
        let cut: String = trimmed.chars().take(MAX_FIELD - 3).collect();
        format!("{}...", cut.trim_end())
    } else {
        trimmed
    }
}

/// Color decision is the caller's proof, not a guess: only when stdout is
/// a TTY and NO_COLOR is absent. Piped/JSONL runs always plain.
pub fn color_enabled(is_tty: bool, no_color_env_present: bool) -> bool {
    is_tty && !no_color_env_present
}

fn paint(enabled: bool, code: &str, text: &str) -> String {
    if enabled {
        format!("\x1b[{}m{}\x1b[0m", code, text)
    } else {
        text.to_string()
    }
}

// ---------------------------------------------------------------- help

pub const TOPICS: [&str; 7] = [
    "root", "ops", "parallel", "bundle", "install", "errors", "status",
];

/// `nexus --help` today is one ~90-line wall (main.rs HELP_TEXT) with no
/// parallel/install/uninstall. Root help = task groups + where to go deep;
/// detail lives in per-topic help. Unknown topic: value-free refusal.
pub fn render_help(topic: &str) -> Result<String, String> {
    match topic {
        "root" => Ok(ROOT_HELP.to_string()),
        "ops" => Ok(OPS_HELP.to_string()),
        "parallel" => Ok(PARALLEL_HELP.to_string()),
        "bundle" => Ok(BUNDLE_HELP.to_string()),
        "install" => Ok(INSTALL_HELP.to_string()),
        "errors" => Ok(ERRORS_HELP.to_string()),
        "status" => Ok(STATUS_HELP.to_string()),
        _ => Err(format!(
            "unknown help topic; valid topics: {}",
            TOPICS.join(", ")
        )),
    }
}

const ROOT_HELP: &str = "\
Nexus - terminal browser runtime. Ek command, kaam khatam, saboot saath.

Chalao (run):
  nexus                          Interactive terminal (TTY) ya JSONL (pipe)
  nexus --jsonl                  Machine mode: ek line request, ek line jawab
  nexus replay <file.jsonl>      Deterministic replay, fail par rukta hai
  nexus parallel run <tasks>     Kai kaam ek saath, caps ke andar (help parallel)

Permission aur paisa (pehle approve, phir beech mein sawaal nahi):
  nexus bundle declare|approve|status   Permission chunks + budget cap
  nexus parallel status --journal <p>   Run ki haalat, journal se

Machine aur data:
  nexus schedule ...   nexus ledger ...   nexus secret list
  nexus defence audit                   Read-only jaanch, 0 writes

Install:
  nexus --version      Version jaancho (install ke baad ka smoke test)
  help install         Ek-command install / uninstall ka tareeka

Gehrai ke liye:  nexus help <ops|parallel|bundle|install|errors|status>
                 nexus <command> --help   (help kabhi execute nahi karta)
Exit codes: 0 ok - 1 fail/refuse - 2 galat istemal - 130 roka gaya
";

const OPS_HELP: &str = "\
nexus ops - blind agent contract: page dekho, ref se kaam karo

  JSONL mein pehle {\"op\":\"help\"} bhejo: yahi contract machine
  roop mein milega, browser khule bina.

  navigate {url}        Page kholo
  discover              Elements ki list: har ek ka ref (e1, e2...),
                        label, tag, type, disabled, sensitive flag.
                        Id ho ya na ho, ref hi pehchan hai.
  click {target:ref}    Button/link dabao (bina-id wizard button bhi)
  fill {target:ref, value}       Aam field bharo
  fill {target:ref, secretRef}   sensitive:true field (password/code)
                        sirf aise bharega; plain value refuse hoga.
                        Secret pehle insaan rakhta hai:
                        nexus secret put --id <id> --host <host>
  extract {target:ref}  Text padho    observe  Sirf badlaav dekho
  wait / assert / press / reset / ping / exit

  Niyam: har click/step ke baad rediscover karo - purane ref naye
  page/step par stale ho sakte hain, galat element par kaam kabhi
  nahi hoga (fail-closed). Wizard = discover, Next ka ref click,
  rediscover, dohrao. Login = username value se, password
  secretRef se, phir submit ka ref click.
";

const PARALLEL_HELP: &str = "\
nexus parallel - kai independent kaam ek saath, deterministic caps ke andar

  nexus parallel validate <tasks.jsonl|->     Sirf jaanch, kuch chalta nahi
  nexus parallel run <tasks.jsonl|-> --journal <path> --bundle <id> [--jobs 8] [--per-origin 2]
  nexus parallel resume <tasks.jsonl> --journal <path>
  nexus parallel status --journal <path>

Niyam jo terminal par saaf dikhne chahiye:
  --journal zaroori hai, koi chhupa default nahi; purani journal overwrite nahi hoti
  Har task apna alag process; ek origin par cap, garam origin baaki ko nahi rokta
  Auto-retry hai hi nahi: mutating kaam dobara chalana duplicate side effect hai
  Crash ke baad resume journal se faisla karta hai, andaza kabhi nahi
  Partial success exit 0 kabhi nahi (1 = kuch fail/cancel/unknown)
  Browser tasks bina approved --bundle ke chalte hi nahi (default safe);
  har worker apne task ke exact origin par pin hota hai. --allow-ungated
  sirf explicit opt-out hai, loud warning ke saath - egress gate band.
Pehle validate, phir run. Status dekhna hai toh: nexus help status
";

const BUNDLE_HELP: &str = "\
nexus bundle - permission pehle, ek approval, phir beech mein sawaal nahi

  nexus bundle declare --file <manifest.json>   Chunks mein permission declare
  nexus bundle approve --id <id>                Tumhare sudo wale sign ko lagata hai
  nexus bundle status --id <id>                 Cap / spent / remaining
  nexus bundle check --id <id> --action <op> --site <host>

  Budget cap hard hai: cap se upar kharcha ho hi nahi sakta, overspend
  rukega, warning nahi milegi. Bundle se bahar ki action apne aap reject.
  Approval screen par har chunk ke sites, actions, budget aur expiry
  dikhta hai. WARNING wali line sajawat nahi hai: padh ke approve karo.
";

const INSTALL_HELP: &str = "\
Install / uninstall - ek command, sudo nahi, chhupa badlaav nahi

  bash install.sh --payload nexus-<version>.tar.gz [--prefix ~/.local]
  nexus --version                       Smoke test: yahi pehla saboot hai
  bash install.sh --rollback            Pichhle version par wapas (reversible)
  nexus-uninstall --prefix ~/.local     Program hatao, user data bacha rahega
  nexus-uninstall --prefix ~/.local --purge   Data bhi hatao (sirf explicit)

  Default prefix ~/.local hai; system jagah bina explicit flag ke refuse.
  Checksum verify pehle, phir atomic swap; smoke fail = auto-rollback.
  PATH ki exact line print hoti hai, shell rc kabhi edit nahi hota.
  Uninstall sirf manifest-listed files hatata hai; foreign file kabhi
  delete nahi hoti, sirf report hoti hai. Leftover scan har run ke end mein.
";

const ERRORS_HELP: &str = "\
Errors - har galti teen sawaalon ka jawab deti hai

  Kya hua?     code + chhota message (value kabhi echo nahi hoti)
  Dobara?      retryable true/false - false par blind retry kabhi nahi
  Ab kya?      nextStep: correction ki qisam + flag ka naam, taiyaar
               command kabhi nahi (sahi command bhi approval se guzregi)

Exit codes: 0 sab ok - 1 runtime fail/refuse - 2 galat istemal ya
malformed input - 130 signal se roka gaya (journal pehle likha gaya).
Machine mode mein wahi error JSONL envelope mein jaata hai; human
rendering sirf terminal par, stdout ki JSONL kabhi kharab nahi hoti.
";

const STATUS_HELP: &str = "\
Status - ek nazar mein haalat, jhoothi hari batti kabhi nahi

  nexus parallel status --journal <path>   Counts journal se, andaza nahi
  nexus bundle status --id <id>            Budget cap/spent/remaining

  OK sirf tab jab total > 0 aur sab succeeded. Ek bhi failed, timed out,
  cancelled, skipped ya unknown hai toh verdict FAIL/INCOMPLETE rahega,
  chahe 99% kaam ho gaya ho. Unknown ka matlab hai outcome pata nahi:
  resume ya reconcile, guess kabhi nahi.
";

// ---------------------------------------------------------------- status

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub total: u64,
    pub succeeded: u64,
    pub failed: u64,
    pub timed_out: u64,
    pub cancelled: u64,
    pub skipped_dependency: u64,
    pub unknown: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    Fail,
    Incomplete,
    Empty,
}

impl Counts {
    pub fn terminal(&self) -> u64 {
        self.succeeded
            + self.failed
            + self.timed_out
            + self.cancelled
            + self.skipped_dependency
            + self.unknown
    }
    pub fn bad(&self) -> u64 {
        self.failed + self.timed_out + self.cancelled + self.skipped_dependency + self.unknown
    }
    pub fn verdict(&self) -> Verdict {
        if self.total == 0 {
            Verdict::Empty
        } else if self.terminal() < self.total {
            Verdict::Incomplete
        } else if self.bad() > 0 || self.succeeded != self.total {
            Verdict::Fail
        } else {
            Verdict::Ok
        }
    }
    /// Exit class mirrors agent06 contract: 0 only all-succeeded.
    pub fn exit_code(&self) -> u8 {
        match self.verdict() {
            Verdict::Ok => 0,
            _ => 1,
        }
    }
}

fn bar(done: u64, total: u64, width: usize) -> String {
    if total == 0 {
        return "-".repeat(width);
    }
    let filled = ((done as u128 * width as u128) / total as u128) as usize;
    let filled = filled.min(width);
    format!("{}{}", "#".repeat(filled), "-".repeat(width - filled))
}

pub fn render_status(run_id: &str, counts: &Counts, color: bool) -> String {
    let verdict = counts.verdict();
    let (label, code) = match verdict {
        Verdict::Ok => ("OK", "32"),
        Verdict::Fail => ("FAIL", "31"),
        Verdict::Incomplete => ("INCOMPLETE", "33"),
        Verdict::Empty => ("EMPTY", "33"),
    };
    let pct = (counts.terminal() * 100)
        .checked_div(counts.total)
        .unwrap_or(0);
    let mut out = String::new();
    out.push_str(&format!(
        "run {}  [{}] {}%  {}\n",
        sanitize(run_id),
        bar(counts.terminal(), counts.total, 20),
        pct,
        paint(color, code, label)
    ));
    out.push_str(&format!(
        "  total {}  succeeded {}  failed {}  timed_out {}  cancelled {}  skipped {}  unknown {}\n",
        counts.total,
        counts.succeeded,
        counts.failed,
        counts.timed_out,
        counts.cancelled,
        counts.skipped_dependency,
        counts.unknown
    ));
    match verdict {
        Verdict::Ok => out.push_str("  Sab kaam ho gaya. Exit 0.\n"),
        Verdict::Empty => out.push_str("  Koi task nahi tha. Validate pehle chalao.\n"),
        Verdict::Incomplete => {
            out.push_str("  Run adhoora hai. Resume journal se hoga, dobara shuru mat karo.\n")
        }
        Verdict::Fail => {
            if counts.unknown > 0 {
                out.push_str(
                    "  Unknown outcome hai: resume/reconcile karo, guess kabhi nahi. Exit 1.\n",
                );
            } else {
                out.push_str("  Kuch kaam nahi hua. Partial success OK nahi hai. Exit 1.\n");
            }
        }
    }
    out
}

// ---------------------------------------------------------------- budget

#[derive(Debug, Clone)]
pub struct Chunk {
    pub title: String,
    pub sites: Vec<String>,
    pub actions: Vec<String>,
    pub budget_minor: Option<u64>,
}

pub fn fmt_money(currency: &str, minor: u64) -> String {
    format!("{} {}.{:02}", sanitize(currency), minor / 100, minor % 100)
}

/// Permission-budget approval screen. Fail-closed: spent > cap is a
/// tamper refusal line, never a negative remaining. The read-first
/// warning is part of the contract (bundle.rs human_readable), kept.
pub fn render_permission(
    task: &str,
    expires_unix: u64,
    chunks: &[Chunk],
    currency: &str,
    spent_minor: u64,
    color: bool,
) -> String {
    let cap: u64 = chunks.iter().filter_map(|c| c.budget_minor).sum();
    let mut out = String::new();
    out.push_str(&format!("Task: {}\n", sanitize(task)));
    out.push_str(&format!(
        "Ye permission {} (unix) tak valid hai. Iske baad kaam ruk jayega.\n",
        expires_unix
    ));
    for (i, chunk) in chunks.iter().enumerate() {
        out.push_str(&format!("\nChunk {}: {}\n", i + 1, sanitize(&chunk.title)));
        let sites: Vec<String> = chunk.sites.iter().map(|s| sanitize(s)).collect();
        let actions: Vec<String> = chunk.actions.iter().map(|s| sanitize(s)).collect();
        out.push_str(&format!("  Sites: {}\n", sites.join(", ")));
        out.push_str(&format!("  Actions: {}\n", actions.join(", ")));
        if let Some(b) = chunk.budget_minor {
            out.push_str(&format!(
                "  Budget: zyada se zyada {} (isse upar kharcha ho hi nahi sakta)\n",
                fmt_money(currency, b)
            ));
        }
    }
    if cap > 0 {
        out.push_str(&format!("\nKul budget cap: {}\n", fmt_money(currency, cap)));
        if spent_minor > cap {
            out.push_str(&paint(
                color,
                "31",
                "REFUSE: spent cap se zyada hai - haalat tamper jaisi hai, aage nahi badhenge.\n",
            ));
        } else {
            out.push_str(&format!(
                "  Spent {}  Remaining {}\n",
                fmt_money(currency, spent_minor),
                fmt_money(currency, cap - spent_minor)
            ));
        }
    }
    out.push_str(
        "\nWARNING: Padh ke approve karo, seedha button mat dabao.\nEk baar approve karne ke baad beech mein permission nahi maangi jayegi;\nis bundle se bahar ki har action apne aap reject ho jayegi.\n",
    );
    out
}

// ---------------------------------------------------------------- error

/// Mirrors errcontract::exit_code_for exactly; unknown code = 1.
pub fn exit_code_for(code: &str) -> u8 {
    match code {
        "MALFORMED_INPUT" | "UNSUPPORTED_OP" | "INVALID_URL" | "INVALID_CDP_URL"
        | "MISSING_PARAM" | "BUNDLE_INVALID" | "LEDGER_INVALID" => 2,
        _ => 1,
    }
}

pub struct ErrorView<'a> {
    pub code: &'a str,
    pub message: &'a str,
    pub retryable: bool,
    pub next_step_kind: Option<&'a str>,
    pub next_step_flag: Option<&'a str>,
}

/// Human error: kya hua / dobara? / ab kya? Flag naam hi dikhta hai,
/// value kabhi nahi; nextStep taiyaar command nahi banta.
pub fn render_error(err: &ErrorView, color: bool) -> String {
    let exit = exit_code_for(err.code);
    let mut out = String::new();
    out.push_str(&format!(
        "{} {} (exit {})\n",
        paint(color, "31", "ERROR"),
        sanitize(err.code),
        exit
    ));
    out.push_str(&format!("  {}\n", sanitize(err.message)));
    if err.retryable {
        out.push_str("  Dobara try ho sakta hai (retryable).\n");
    } else {
        out.push_str("  Blind retry mat karo (retryable nahi hai).\n");
    }
    if let Some(kind) = err.next_step_kind {
        match err.next_step_flag {
            Some(flag) => out.push_str(&format!(
                "  Ab kya: {} - flag {}\n",
                sanitize(kind),
                sanitize(flag)
            )),
            None => out.push_str(&format!("  Ab kya: {}\n", sanitize(kind))),
        }
    }
    out
}

// ---------------------------------------------------------------- install

pub struct InstallView<'a> {
    pub version: &'a str,
    pub prefix: &'a str,
    pub files_verified: u64,
    pub smoke_ok: bool,
}

pub fn render_install(view: &InstallView, color: bool) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Nexus {} -> {} ({} files checksum-verified)\n",
        sanitize(view.version),
        sanitize(view.prefix),
        view.files_verified
    ));
    if view.smoke_ok {
        out.push_str(&format!(
            "  {} nexus --version chala. PATH ke liye: export PATH=\"{}/bin:$PATH\"\n",
            paint(color, "32", "OK"),
            sanitize(view.prefix)
        ));
        out.push_str("  Shell rc edit nahi kiya gaya; upar wali line khud jodo.\n");
        out.push_str("  Wapas jaana hai toh: bash install.sh --rollback\n");
    } else {
        out.push_str(&format!(
            "  {} smoke fail - auto-rollback ho gaya, purana version hi chal raha hai.\n",
            paint(color, "31", "FAIL")
        ));
    }
    out
}

pub struct UninstallView<'a> {
    pub prefix: &'a str,
    pub removed_files: u64,
    pub preserved_userdata: u64,
    pub foreign_kept: u64,
    pub owned_leftover: u64,
    pub purge: bool,
}

pub fn render_uninstall(view: &UninstallView, color: bool) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Uninstall {} ({}): removed {} files, preserved userdata {}, foreign kept {}\n",
        sanitize(view.prefix),
        if view.purge { "purge" } else { "data preserve" },
        view.removed_files,
        view.preserved_userdata,
        view.foreign_kept
    ));
    if view.owned_leftover > 0 {
        out.push_str(&format!(
            "  {} owned leftover {} - saaf nahi hua, exit 5. Report dekho.\n",
            paint(color, "31", "FAIL"),
            view.owned_leftover
        ));
    } else {
        out.push_str(&format!(
            "  {} owned leftover 0. Foreign files chhui nahi gayin.\n",
            paint(color, "32", "OK")
        ));
        if !view.purge && view.preserved_userdata > 0 {
            out.push_str("  Data bhi hatana hai toh wahi command --purge ke saath.\n");
        }
    }
    out
}

// ---------------------------------------------------------------- demo

#[cfg(test)]
mod tests {
    use super::*;

    fn lines_ok(text: &str) {
        assert!(text.ends_with('\n'), "trailing newline");
        for line in text.lines() {
            assert!(line.chars().count() <= MAX_COLS, "line too wide: {line:?}");
            assert!(!line.contains('\t'), "tab in: {line:?}");
            assert!(!line.contains('\x1b'), "ansi in plain render: {line:?}");
        }
    }

    #[test]
    fn all_topics_render_within_width() {
        for topic in TOPICS {
            lines_ok(&render_help(topic).unwrap());
        }
    }

    #[test]
    fn root_help_is_short_and_routes_deep() {
        let root = render_help("root").unwrap();
        assert!(root.lines().count() <= 30, "root help wall ban gaya");
        for needle in ["parallel", "bundle", "install", "help <"] {
            assert!(root.contains(needle), "root missing {needle}");
        }
    }

    #[test]
    fn unknown_topic_value_free_refusal() {
        let err = render_help("secret-value-xyz").unwrap_err();
        assert!(!err.contains("secret-value-xyz"));
        assert!(err.contains("parallel"));
    }

    #[test]
    fn parallel_help_states_hard_rules() {
        let h = render_help("parallel").unwrap();
        for needle in [
            "--journal zaroori",
            "Auto-retry hai hi nahi",
            "Partial success exit 0 kabhi nahi",
            "validate",
        ] {
            assert!(h.contains(needle), "missing {needle}");
        }
    }

    #[test]
    fn ops_help_teaches_blind_contract() {
        // BLIND-WIZARD-LOGIN-01: blind agent ko discover->ref,
        // secretRef login aur har step par rediscover product se
        // hi milna chahiye (sealed blind login/wizard 0/5+0/5).
        let h = render_help("ops").unwrap();
        for needle in ["discover", "ref", "secretRef", "rediscover", "sensitive"] {
            assert!(h.contains(needle), "ops help missing {needle}");
        }
        assert!(render_help("root").unwrap().contains("ops"));
    }

    #[test]
    fn install_help_states_safety() {
        let h = render_help("install").unwrap();
        for needle in [
            "sudo nahi",
            "--purge",
            "auto-rollback",
            "rc kabhi edit nahi",
            "foreign",
        ] {
            assert!(h.contains(needle), "missing {needle}");
        }
    }

    #[test]
    fn sanitize_kills_ansi_and_controls() {
        let s = sanitize("\x1b[31mRED\x1b[0m\nnext\tline\x07");
        assert_eq!(s, "[31mRED [0m next line");
        assert!(!s.contains('\x1b'));
    }

    #[test]
    fn sanitize_caps_and_trims() {
        let s = sanitize(&"a".repeat(200));
        assert_eq!(s.chars().count(), MAX_FIELD);
        assert!(s.ends_with("..."));
        assert_eq!(sanitize("  a   b  "), "a b");
    }

    #[test]
    fn color_only_tty_without_no_color() {
        assert!(color_enabled(true, false));
        assert!(!color_enabled(false, false));
        assert!(!color_enabled(true, true));
        assert!(!color_enabled(false, true));
    }

    #[test]
    fn status_all_ok_exit0() {
        let c = Counts {
            total: 8,
            succeeded: 8,
            ..Default::default()
        };
        assert_eq!(c.verdict(), Verdict::Ok);
        assert_eq!(c.exit_code(), 0);
        let s = render_status("r1", &c, false);
        lines_ok(&s);
        assert!(s.contains("OK") && s.contains("100%"));
    }

    #[test]
    fn status_partial_never_ok() {
        for c in [
            Counts {
                total: 8,
                succeeded: 7,
                failed: 1,
                ..Default::default()
            },
            Counts {
                total: 8,
                succeeded: 7,
                unknown: 1,
                ..Default::default()
            },
            Counts {
                total: 8,
                succeeded: 7,
                cancelled: 1,
                ..Default::default()
            },
            Counts {
                total: 8,
                succeeded: 7,
                skipped_dependency: 1,
                ..Default::default()
            },
            Counts {
                total: 8,
                succeeded: 7,
                timed_out: 1,
                ..Default::default()
            },
        ] {
            assert_eq!(c.verdict(), Verdict::Fail);
            assert_eq!(c.exit_code(), 1);
            assert!(render_status("r", &c, false).contains("FAIL"));
        }
    }

    #[test]
    fn status_incomplete_and_empty() {
        let inc = Counts {
            total: 8,
            succeeded: 3,
            ..Default::default()
        };
        assert_eq!(inc.verdict(), Verdict::Incomplete);
        assert_eq!(inc.exit_code(), 1);
        assert!(render_status("r", &inc, false).contains("Resume journal se"));
        let empty = Counts::default();
        assert_eq!(empty.verdict(), Verdict::Empty);
        assert_eq!(empty.exit_code(), 1);
    }

    #[test]
    fn status_unknown_says_reconcile_not_guess() {
        let c = Counts {
            total: 2,
            succeeded: 1,
            unknown: 1,
            ..Default::default()
        };
        assert!(render_status("r", &c, false).contains("guess kabhi nahi"));
    }

    #[test]
    fn status_run_id_sanitized() {
        let c = Counts {
            total: 1,
            succeeded: 1,
            ..Default::default()
        };
        let s = render_status("\x1b[31mevil", &c, false);
        assert!(!s.contains('\x1b'));
    }

    #[test]
    fn permission_shows_cap_spent_remaining_warning() {
        let chunks = vec![Chunk {
            title: "Shop".into(),
            sites: vec!["shop.example.com".into()],
            actions: vec!["spend".into()],
            budget_minor: Some(10000),
        }];
        let s = render_permission("order", 1893456000, &chunks, "INR", 2500, false);
        lines_ok(&s);
        for needle in [
            "INR 100.00",
            "Spent INR 25.00",
            "Remaining INR 75.00",
            "Padh ke approve karo",
            "beech mein permission nahi",
        ] {
            assert!(s.contains(needle), "missing {needle}");
        }
    }

    #[test]
    fn permission_spent_over_cap_refuses() {
        let chunks = vec![Chunk {
            title: "Shop".into(),
            sites: vec!["a.example.com".into()],
            actions: vec!["spend".into()],
            budget_minor: Some(1000),
        }];
        let s = render_permission("order", 1, &chunks, "INR", 1001, false);
        assert!(s.contains("REFUSE"));
        assert!(!s.contains("Remaining INR -"));
    }

    #[test]
    fn permission_no_budget_no_money_lines() {
        let chunks = vec![Chunk {
            title: "Read".into(),
            sites: vec!["a.example.com".into()],
            actions: vec!["navigate".into()],
            budget_minor: None,
        }];
        let s = render_permission("read", 1, &chunks, "INR", 0, false);
        assert!(!s.contains("Kul budget cap"));
        assert!(s.contains("WARNING"));
    }

    #[test]
    fn error_exit_classes_mirror_errcontract() {
        assert_eq!(exit_code_for("MALFORMED_INPUT"), 2);
        assert_eq!(exit_code_for("BUNDLE_INVALID"), 2);
        assert_eq!(exit_code_for("PARALLEL_TIMEOUT"), 1);
        assert_eq!(exit_code_for("WHATEVER"), 1);
    }

    #[test]
    fn error_render_flag_only_no_value() {
        let s = render_error(
            &ErrorView {
                code: "MALFORMED_INPUT",
                message: "unknown argument --retries",
                retryable: false,
                next_step_kind: Some("drop_or_correct_flag"),
                next_step_flag: Some("--retries"),
            },
            false,
        );
        lines_ok(&s);
        assert!(s.contains("exit 2"));
        assert!(s.contains("Blind retry mat karo"));
        assert!(s.contains("drop_or_correct_flag"));
    }

    #[test]
    fn error_retryable_wording() {
        let s = render_error(
            &ErrorView {
                code: "NETWORK",
                message: "timeout",
                retryable: true,
                next_step_kind: None,
                next_step_flag: None,
            },
            false,
        );
        assert!(s.contains("retryable"));
        assert!(s.contains("exit 1"));
    }

    #[test]
    fn install_ok_and_smoke_fail() {
        let ok = render_install(
            &InstallView {
                version: "0.1.0",
                prefix: "~/.local",
                files_verified: 2,
                smoke_ok: true,
            },
            false,
        );
        lines_ok(&ok);
        assert!(ok.contains("export PATH="));
        assert!(ok.contains("--rollback"));
        let bad = render_install(
            &InstallView {
                version: "0.1.0",
                prefix: "~/.local",
                files_verified: 2,
                smoke_ok: false,
            },
            false,
        );
        assert!(bad.contains("auto-rollback"));
        assert!(!bad.contains("export PATH="));
    }

    #[test]
    fn uninstall_leftover_and_preserve() {
        let ok = render_uninstall(
            &UninstallView {
                prefix: "~/.local",
                removed_files: 3,
                preserved_userdata: 2,
                foreign_kept: 1,
                owned_leftover: 0,
                purge: false,
            },
            false,
        );
        lines_ok(&ok);
        assert!(ok.contains("owned leftover 0"));
        assert!(ok.contains("--purge"));
        let bad = render_uninstall(
            &UninstallView {
                prefix: "~/.local",
                removed_files: 3,
                preserved_userdata: 0,
                foreign_kept: 0,
                owned_leftover: 2,
                purge: true,
            },
            false,
        );
        assert!(bad.contains("exit 5"));
        assert!(bad.contains("FAIL"));
    }

    #[test]
    fn deterministic_same_input_same_bytes() {
        let c = Counts {
            total: 4,
            succeeded: 3,
            failed: 1,
            ..Default::default()
        };
        assert_eq!(render_status("r", &c, false), render_status("r", &c, false));
        assert_eq!(render_help("root").unwrap(), render_help("root").unwrap());
    }

    #[test]
    fn money_format() {
        assert_eq!(fmt_money("INR", 0), "INR 0.00");
        assert_eq!(fmt_money("INR", 5), "INR 0.05");
        assert_eq!(fmt_money("INR", 123456), "INR 1234.56");
    }
}
