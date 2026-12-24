//! CPU-COST: Chrome launch trimming (BROWSER-GOAL §5 "Cost per task",
//! §6 blocker 2). Protocol and numbers: docs/CPU-COST.md.
//!
//! Measured on the shared 4 vCPU box (cold task, Chrome for Testing 159):
//! nexus itself burns ~0.00-0.01 CPU-s per task; the Chrome process tree
//! burns the rest (~0.9-1.0 CPU-s cold). Of that, the CfT field-trial
//! testing config (extra experimental features in every renderer) and two
//! component-extension renderers that start even with
//! `--disable-extensions` are the largest removable parts. The switches
//! below only stop background/optional Chrome work. None touches the
//! sandbox: the launch still goes through `assert_launch_args_sandboxed`
//! after this runs, and a test pins that.
//!
//! Opt out (for A/B on the same binary): `NEXUS_NO_CPU_TRIM=1`.

/// Switches appended to every Chrome launch.
pub(crate) const CPU_TRIM_SWITCHES: &[&str] = &[
    // CfT field-trial testing config: extra experimental features in every
    // process; largest single renderer-CPU cut in the ablation.
    "--disable-field-trial-config",
    // Component extensions start two extension renderers even with
    // --disable-extensions.
    "--disable-component-extensions-with-background-pages",
    "--disable-component-update",
    "--disable-breakpad",
    "--disable-domain-reliability",
    "--metrics-recording-only",
];

/// Features merged into the single `--disable-features=` argument.
pub(crate) const CPU_TRIM_DISABLED_FEATURES: &[&str] = &[
    "Translate",
    "OptimizationHints",
    "MediaRouter",
    "DialMediaRouteProvider",
];

/// `NEXUS_NO_CPU_TRIM=1` turns trimming off; anything else (or unset)
/// keeps it on.
pub(crate) fn enabled_from_env_value(v: Option<&str>) -> bool {
    v != Some("1")
}

pub(crate) fn enabled_from_env() -> bool {
    enabled_from_env_value(std::env::var("NEXUS_NO_CPU_TRIM").ok().as_deref())
}

/// NETWORK-QUIET: background Google fetches Chrome for Testing 159 makes on
/// every launch even with `--disable-background-networking` (netlog of a
/// bare launch through a logging proxy): network-time query
/// (clients2.google.com/time), AI-mode eligibility (www.google.com/async/
/// folae), default-search preconnect (www.google.com), Gaia ListAccounts
/// (accounts.google.com) and autofill server queries on form pages
/// (content-autofill.googleapis.com). They are not task traffic, so they
/// are switched off on every launch, independent of the CPU-trim A/B
/// opt-out. Feature toggles only: nothing here touches the sandbox.
pub(crate) const QUIET_DISABLED_FEATURES: &[&str] = &[
    "NetworkTimeServiceQuerying",
    "AimEnabled",
    "PreconnectToSearch",
    "PreconnectToSearchDesktop",
    "AutofillServerCommunication",
];

/// Features enabled for quiet: skip Gaia ListAccounts when the profile has
/// no Gaia cookies (always true for a fresh automation profile).
pub(crate) const QUIET_ENABLED_FEATURES: &[&str] = &["SkipListAccountsWithoutGaiaCookies"];

/// Merge `feats` into the single `prefix` argument (`--disable-features=`
/// or `--enable-features=`). Chrome reads only the last occurrence, so all
/// lists end up in one argument, existing entries first, no duplicates.
fn merge_features(args: &mut Vec<String>, prefix: &str, feats_in: &[&str]) {
    let mut feats: Vec<String> = Vec::new();
    args.retain(|a| match a.strip_prefix(prefix) {
        Some(list) => {
            feats.extend(
                list.split(',')
                    .filter(|f| !f.is_empty())
                    .map(str::to_string),
            );
            false
        }
        None => true,
    });
    for f in feats_in {
        if !feats.iter().any(|x| x == f) {
            feats.push((*f).to_string());
        }
    }
    let mut seen: Vec<String> = Vec::new();
    feats.retain(|f| {
        let new = !seen.contains(f);
        if new {
            seen.push(f.clone());
        }
        new
    });
    if !feats.is_empty() {
        args.push(format!("{prefix}{}", feats.join(",")));
    }
}

/// Switch off Chrome's background Google traffic (always on).
pub(crate) fn apply_network_quiet(args: &mut Vec<String>) {
    merge_features(args, "--disable-features=", QUIET_DISABLED_FEATURES);
    merge_features(args, "--enable-features=", QUIET_ENABLED_FEATURES);
}

/// Add the trim switches to a launch argument list. Chrome reads only the
/// last `--disable-features=` occurrence, so the features are merged into
/// one argument instead of appended as a second one.
pub(crate) fn apply_cpu_trim(args: &mut Vec<String>, enabled: bool) {
    if !enabled {
        return;
    }
    for s in CPU_TRIM_SWITCHES {
        if !args.iter().any(|a| a == s) {
            args.push((*s).to_string());
        }
    }
    merge_features(args, "--disable-features=", CPU_TRIM_DISABLED_FEATURES);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disable_features_args(args: &[String]) -> Vec<&String> {
        args.iter()
            .filter(|a| a.starts_with("--disable-features="))
            .collect()
    }

    #[test]
    fn cpu_trim_adds_every_switch_and_feature_when_enabled() {
        let mut args = vec!["--headless=new".to_string()];
        apply_cpu_trim(&mut args, true);
        for s in [
            "--disable-field-trial-config",
            "--disable-component-extensions-with-background-pages",
            "--disable-component-update",
        ] {
            assert!(args.iter().any(|a| a == s), "missing {s}: {args:?}");
        }
        for s in CPU_TRIM_SWITCHES {
            assert!(args.iter().any(|a| a == s), "missing {s}");
        }
        let df = disable_features_args(&args);
        assert_eq!(df.len(), 1, "{args:?}");
        for f in ["Translate", "OptimizationHints", "MediaRouter"] {
            assert!(
                df[0].split(['=', ',']).any(|x| x == f),
                "{f} not in {}",
                df[0]
            );
        }
    }

    #[test]
    fn cpu_trim_off_leaves_args_untouched() {
        let before = vec![
            "--headless=new".to_string(),
            "--disable-features=DeferRendererTasksAfterInput".to_string(),
        ];
        let mut args = before.clone();
        apply_cpu_trim(&mut args, false);
        assert_eq!(args, before);
    }

    #[test]
    fn cpu_trim_merges_into_existing_disable_features_once() {
        let mut args = vec!["--disable-features=DeferRendererTasksAfterInput".to_string()];
        apply_cpu_trim(&mut args, true);
        apply_cpu_trim(&mut args, true);
        let df = disable_features_args(&args);
        assert_eq!(df.len(), 1, "{args:?}");
        let feats: Vec<&str> = df[0]["--disable-features=".len()..].split(',').collect();
        assert!(feats.contains(&"DeferRendererTasksAfterInput"));
        for f in CPU_TRIM_DISABLED_FEATURES {
            assert_eq!(
                feats.iter().filter(|x| *x == f).count(),
                1,
                "{f}: {feats:?}"
            );
        }
        for s in CPU_TRIM_SWITCHES {
            assert_eq!(args.iter().filter(|a| a == s).count(), 1, "{s} duplicated");
        }
    }

    #[test]
    fn cpu_trim_never_weakens_the_sandbox() {
        let mut args = vec!["--headless=new".to_string()];
        apply_cpu_trim(&mut args, true);
        assert!(crate::cdp::assert_launch_args_sandboxed(&args).is_ok());
        for s in CPU_TRIM_SWITCHES.iter().chain(CPU_TRIM_DISABLED_FEATURES) {
            let l = s.to_ascii_lowercase();
            assert!(
                !l.contains("sandbox") && !l.contains("zygote") && !l.contains("site-per-process"),
                "{s} must not touch process isolation"
            );
        }
        // The guard still runs after trimming: a forbidden flag next to
        // the trim switches is still refused.
        args.push("--no-sandbox".to_string());
        assert!(crate::cdp::assert_launch_args_sandboxed(&args).is_err());
    }

    fn feature_list<'a>(args: &'a [String], prefix: &str) -> Vec<&'a str> {
        let hits: Vec<&String> = args.iter().filter(|a| a.starts_with(prefix)).collect();
        assert_eq!(hits.len(), 1, "exactly one {prefix}: {args:?}");
        hits[0][prefix.len()..].split(',').collect()
    }

    #[test]
    fn network_quiet_adds_features_once_and_merges() {
        let mut args = vec![
            "--headless=new".to_string(),
            "--disable-features=DeferRendererTasksAfterInput".to_string(),
        ];
        apply_network_quiet(&mut args);
        apply_network_quiet(&mut args);
        apply_cpu_trim(&mut args, true);
        let off = feature_list(&args, "--disable-features=");
        let on = feature_list(&args, "--enable-features=");
        assert!(off.contains(&"DeferRendererTasksAfterInput"), "{off:?}");
        for f in QUIET_DISABLED_FEATURES
            .iter()
            .chain(CPU_TRIM_DISABLED_FEATURES)
        {
            assert_eq!(off.iter().filter(|x| *x == f).count(), 1, "{f}: {off:?}");
        }
        for f in QUIET_ENABLED_FEATURES {
            assert_eq!(on.iter().filter(|x| *x == f).count(), 1, "{f}: {on:?}");
        }
        // The four background Google fetches seen on every test launch.
        for f in [
            "NetworkTimeServiceQuerying",
            "AimEnabled",
            "PreconnectToSearch",
            "AutofillServerCommunication",
        ] {
            assert!(off.contains(&f), "{f} not disabled: {off:?}");
        }
        assert!(on.contains(&"SkipListAccountsWithoutGaiaCookies"), "{on:?}");
        assert!(crate::cdp::assert_launch_args_sandboxed(&args).is_ok());
        for f in QUIET_DISABLED_FEATURES.iter().chain(QUIET_ENABLED_FEATURES) {
            let l = f.to_ascii_lowercase();
            assert!(!l.contains("sandbox") && !l.contains("isolation"), "{f}");
        }
    }

    #[test]
    fn cpu_trim_env_opt_out_is_exactly_one() {
        assert!(enabled_from_env_value(None));
        assert!(enabled_from_env_value(Some("0")));
        assert!(enabled_from_env_value(Some("")));
        assert!(enabled_from_env_value(Some("yes")));
        assert!(!enabled_from_env_value(Some("1")));
    }

    /// The real launch path carries the switches (browser process
    /// command line). Chrome refuses root, so on root this test only
    /// prints a skip; run it as nobody with nobody-test.sh.
    #[test]
    fn cpu_trim_reaches_real_chrome_launch_in_chrome() {
        if crate::moli::wanted() {
            return; // Chrome's own switches.
        }
        if unsafe { libc::geteuid() } == 0 || !crate::cdp::chrome_found() {
            eprintln!("SKIP cpu_trim_reaches_real_chrome_launch_in_chrome: root or no Chrome");
            return;
        }
        let mut chrome =
            crate::cdp::Chrome::launch(&crate::cdp::LaunchOpts::default()).expect("launch");
        let pid = chrome.child_pid().expect("child pid");
        let raw = std::fs::read(format!("/proc/{pid}/cmdline")).expect("cmdline");
        chrome.close();
        let cmd = String::from_utf8_lossy(&raw).replace('\0', " ");
        if enabled_from_env() {
            assert!(cmd.contains("--disable-field-trial-config"), "{cmd}");
            for s in CPU_TRIM_SWITCHES {
                assert!(cmd.contains(s), "{s} not in browser cmdline: {cmd}");
            }
            assert!(cmd.contains("--disable-features="), "{cmd}");
        }
        // Network quiet is not part of the A/B trim: always on.
        for f in QUIET_DISABLED_FEATURES.iter().chain(QUIET_ENABLED_FEATURES) {
            assert!(cmd.contains(f), "{f} not in browser cmdline: {cmd}");
        }
        assert!(!cmd.contains("--no-sandbox"), "{cmd}");
    }
}
