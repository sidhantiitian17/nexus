// Launcher-owned grants. JSON, workflow operands and DOM content cannot add grants.
use serde_json::{json, Map, Value};
use std::time::{Duration, Instant};
use url::Url;

#[derive(Default)]
pub struct Config {
    pub human: bool,
    pub pace: Option<String>,
    pub page: Option<String>,
    pub field: Option<String>,
    pub click: Option<String>,
    pub limit: Option<u32>,
    pub tab: bool,
}
pub fn id(s: &str) -> bool {
    s.starts_with('#')
        && s.len() > 1
        && s.len() <= 96
        && s.as_bytes()[1].is_ascii_alphabetic()
        && s[1..]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
impl Config {
    pub fn build(self) -> Result<Option<Policy>, ()> {
        if self.pace.is_some() && !self.human {
            return Err(());
        }
        let gap = match self.pace.as_deref() {
            Some("fast") => 50,
            Some("balanced") => 200,
            Some("conservative") => 600,
            None if self.human => 200,
            None => 0,
            _ => return Err(()),
        };
        if self.page.is_none()
            && (self.click.is_some() || self.field.is_some() || self.tab || self.limit.is_some())
        {
            return Err(());
        }
        if !self.human && self.page.is_none() {
            return Ok(None);
        }
        for s in [&self.click, &self.field].into_iter().flatten() {
            if !id(s) {
                return Err(());
            }
        }
        let limit = self.limit.unwrap_or(30);
        if !(1..=120).contains(&limit) {
            return Err(());
        }
        let page = self
            .page
            .map(|s| {
                let u = Url::parse(&s).map_err(|_| ())?;
                if !u.username().is_empty()
                    || u.password().is_some()
                    || u.fragment().is_some()
                    || u.query().is_some()
                    || !(u.scheme() == "https"
                        || (u.scheme() == "http" && u.host_str() == Some("127.0.0.1")))
                {
                    return Err(());
                }
                Ok(u.to_string())
            })
            .transpose()?;
        Ok(Some(Policy {
            page,
            field: self.field,
            click: self.click,
            tab: self.tab,
            gap,
            limit,
            actions: Vec::new(),
            failures: 0,
            halted: false,
            spent: false,
            delay_us: 0,
            sequence: 0,
            last: None,
        }))
    }
}
pub struct Policy {
    pub page: Option<String>,
    field: Option<String>,
    click: Option<String>,
    tab: bool,
    gap: u64,
    limit: u32,
    actions: Vec<Instant>,
    failures: u32,
    halted: bool,
    spent: bool,
    pub delay_us: u64,
    sequence: u64,
    last: Option<Instant>,
}
impl Policy {
    pub fn permits(&self, op: &str, target: Option<&str>) -> bool {
        match op {
            "click" => self.click.is_some() && target == self.click.as_deref(),
            "fill" => self.field.is_some() && target == self.field.as_deref(),
            "press" => self.tab && target.is_none(),
            _ => false,
        }
    }
    pub fn begin(&mut self, op: &str, obj: &Map<String, Value>) -> Result<(), &'static str> {
        self.delay_us = 0;
        if self.halted {
            return Err("HANDOFF_REQUIRED");
        }
        if op == "fill" && !obj.get("value").is_some_and(Value::is_string) {
            return Err("ACCESS_DENIED");
        }
        if op == "navigate" {
            let url = obj
                .get("url")
                .and_then(Value::as_str)
                .and_then(|s| Url::parse(s).ok())
                .ok_or("ACCESS_DENIED")?;
            if url.query().is_some()
                || url.fragment().is_some()
                || !url.username().is_empty()
                || url.password().is_some()
                || !(url.scheme() == "https"
                    || (url.scheme() == "http" && url.host_str() == Some("127.0.0.1")))
            {
                return Err("ACCESS_DENIED");
            }
            if self.page.as_ref().is_some_and(|p| p != url.as_str()) {
                return Err("ACCESS_DENIED");
            }
            if self.page.is_none() {
                self.page = Some(url.to_string())
            }
        } else {
            if !self.permits(op, obj.get("target").and_then(Value::as_str))
                || obj.contains_key("selector")
                || obj.contains_key("ref")
                || (op == "press"
                    && (obj.contains_key("target")
                        || obj.get("key").and_then(Value::as_str) != Some("Tab")))
            {
                return Err("ACCESS_DENIED");
            }
            if op == "click" && self.spent {
                return Err("DUPLICATE_BLOCKED");
            }
        }
        let now = Instant::now();
        self.actions
            .retain(|t| now.duration_since(*t) < Duration::from_secs(60));
        if self.actions.len() >= self.limit as usize {
            return Err("BUDGET_EXHAUSTED");
        }
        if let Some(last) = self.last {
            let gap = self.gap.max(match self.failures {
                0 => 0,
                1 => 500,
                _ => 2000,
            });
            let wait = Duration::from_millis(gap).saturating_sub(last.elapsed());
            if !wait.is_zero() {
                if wait.as_millis()
                    >= obj.get("timeoutMs").and_then(Value::as_u64).unwrap_or(5000) as u128
                {
                    return Err("TIMEOUT");
                }
                let t = Instant::now();
                std::thread::sleep(wait);
                self.delay_us = t.elapsed().as_micros() as u64;
            }
        }
        if op == "click" {
            self.spent = true
        }
        self.sequence += 1;
        self.actions.push(Instant::now());
        Ok(())
    }
    pub fn finish(&mut self, ok: bool, handoff: bool) {
        self.last = Some(Instant::now());
        self.failures = if ok { 0 } else { self.failures + 1 };
        self.halted |= handoff || self.failures >= 3;
    }
    pub fn report(&self) -> Value {
        json!({"sequence":self.sequence,"pacingUs":self.delay_us,"failures":self.failures,"handoff":self.halted,"clickConsumed":self.spent})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_rejects_ambiguous_authority() {
        for page in [
            "http://example.org/",
            "https://user@example.org/",
            "https://example.org/?private",
        ] {
            assert!(Config {
                page: Some(page.into()),
                ..Default::default()
            }
            .build()
            .is_err());
        }
        assert!(Config {
            click: Some("#charge".into()),
            ..Default::default()
        }
        .build()
        .is_err());
        assert!(!id("#a, #b"));
        assert!(!id("#a:focus"));
    }

    #[test]
    fn failed_attempt_consumes_grant_and_opens_breaker() {
        let mut policy = Config {
            page: Some("https://example.org/".into()),
            click: Some("#submit".into()),
            ..Default::default()
        }
        .build()
        .unwrap()
        .unwrap();
        let args = json!({"target":"#submit"});
        let cmd = args.as_object().unwrap();
        policy.begin("click", cmd).unwrap();
        policy.finish(false, false);
        assert_eq!(policy.begin("click", cmd), Err("DUPLICATE_BLOCKED"));
        policy.finish(false, false);
        policy.finish(false, false);
        assert_eq!(policy.begin("click", cmd), Err("HANDOFF_REQUIRED"));
    }
    #[test]
    fn pacing_is_explicit() {
        for (pace, ms) in [("fast", 50), ("balanced", 200), ("conservative", 600)] {
            let policy = Config {
                human: true,
                pace: Some(pace.to_string()),
                ..Default::default()
            }
            .build()
            .unwrap()
            .unwrap();
            assert_eq!(policy.gap, ms);
        }
        assert!(Config::default().build().unwrap().is_none());
    }
}
