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
    const DF: &str = "--disable-features=";
    let mut feats: Vec<String> = Vec::new();
    args.retain(|a| match a.strip_prefix(DF) {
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
    for f in CPU_TRIM_DISABLED_FEATURES {
        if !feats.iter().any(|x| x == f) {
            feats.push((*f).to_string());
        }
    }
    feats.dedup();
    args.push(format!("{DF}{}", feats.join(",")));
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
        assert!(!cmd.contains("--no-sandbox"), "{cmd}");
    }
}
