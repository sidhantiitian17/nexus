//! Learns a form task for `lane.rs`. Chrome fills the form with each sample,
//! and the request that it would send is caught before it leaves. Only if the
//! lane builds the same request, byte for byte, from the same page source is
//! the task learned. Then it is done once for real, to see the check hold.

use super::Engine;
use crate::lane::{self, stop, Inputs, Page, Request, Stop, Task, Wire, Workflow};
use serde_json::{json, Value};

impl Engine {
    fn lane_op(&mut self, op: Value) -> Result<Value, Stop> {
        let r = self.execute(&op);
        if r["ok"] == true {
            return Ok(r["result"].clone());
        }
        let code = r["error"]["code"].as_str().unwrap_or("unknown");
        Err(stop(
            "LANE_NOT_LEARNED",
            format!("{} failed in the browser ({code})", op["op"]),
        ))
    }

    fn lane_enter(&mut self, task: &Task, inputs: &Inputs) -> Result<(), Stop> {
        // Each round is a first visit, with nothing left over from the last.
        self.lane_op(json!({"id": "l", "op": "reset"}))?;
        self.lane_op(json!({"id": "l", "op": "navigate", "url": task.url, "timeoutMs": 20000}))?;
        for s in &task.steps {
            let mut op = json!({"id": "l", "op": s.op, "target": s.target});
            if s.op == "check" {
                op["op"] = json!("click");
            } else {
                op["value"] = json!(lane::put(&s.value, inputs)?);
            }
            self.lane_op(op)?;
        }
        Ok(())
    }

    /// The page as the site sent it, before any script touched it.
    fn lane_source(&mut self) -> Result<(String, String, Vec<String>), Stop> {
        let no = |_| stop("LANE_NOT_LEARNED", "The page source is not available");
        let (url, _) = self.main_frame_info(3000).map_err(|_| no(String::new()))?;
        let chrome = self.chrome.as_mut().ok_or_else(|| no(String::new()))?;
        let tree = chrome
            .call("Page.getFrameTree", json!({}), 3000)
            .map_err(no)?;
        let frame = &tree["frameTree"]["frame"];
        let p = json!({"frameId": frame["id"], "url": frame["url"]});
        let src = chrome
            .call("Page.getResourceContent", p, 3000)
            .map_err(no)?;
        let jar = chrome
            .call("Network.getCookies", json!({}), 3000)
            .map_err(no)?;
        let mut names: Vec<String> = jar["cookies"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| c["name"].as_str().map(str::to_string))
            .collect();
        names.sort();
        let html = src["content"].as_str().ok_or_else(|| no(String::new()))?;
        if src["base64Encoded"] == true {
            return Err(no(String::new()));
        }
        Ok((url, html.to_string(), names))
    }

    pub(crate) fn lane_learn(
        &mut self,
        task: &Task,
        samples: &[Inputs],
        allow: &dyn Fn(&str, &str) -> bool,
    ) -> Result<Workflow, Stop> {
        let no = |why: &str| stop("LANE_NOT_LEARNED", why);
        // Two values for every blank, so that a script that changes some value
        // has two chances to be seen.
        let [a, b, ..] = samples else {
            return Err(no("Give two samples"));
        };
        if a.is_empty() || a.iter().any(|(k, v)| b.get(k).is_none_or(|w| w == v)) {
            return Err(no("Every blank needs two different sample values"));
        }
        let mut wire = Wire {
            allow,
            cookies: Default::default(),
            requests: 0,
        };
        let (_, _, shape) = lane::open(&mut wire, task, None)?;
        for sample in samples {
            self.lane_enter(task, sample)?;
            let (at, html, cookies) = self.lane_source()?;
            if cookies != wire.cookies.keys().cloned().collect::<Vec<_>>() {
                return Err(no("A script of the page sets a cookie"));
            }
            let page = Page::parse(&html, "", false);
            if page.shape(&task.submit)? != shape {
                return Err(no("The browser and Nexus are given different pages"));
            }
            let mine = page.request(&at, task, sample)?;
            let caught = self.lane_catch(&task.submit)?;
            if caught != mine {
                return Err(no("A script of the page changes what is sent"));
            }
        }
        self.lane_enter(task, a)?;
        self.lane_op(json!({"id": "l", "op": "click", "target": task.submit}))?;
        let want = lane::put(&task.check.contains, a)?;
        let r = self.lane_op(json!({"id": "l", "op": "extract", "target": task.check.target}));
        let seen = r.is_ok_and(|r| r["text"].as_str().is_some_and(|t| t.contains(&want)));
        if !seen {
            let mut s = no("The real run did not show the expected result");
            s.sent = true;
            return Err(s);
        }
        Ok(Workflow {
            version: 1,
            task: task.clone(),
            shape,
            cookies: wire.cookies.into_keys().collect(),
        })
    }

    /// Presses the button and catches the page's request in the browser.
    fn lane_catch(&mut self, submit: &str) -> Result<Request, Stop> {
        let chrome = self
            .chrome
            .as_mut()
            .ok_or_else(|| stop("LANE_NOT_LEARNED", "No browser"))?;
        chrome.catch = Some(Vec::new());
        // The answer is an error by design: the request is stopped.
        let _ = self.execute(&json!({"id": "l", "op": "click", "target": submit}));
        let _ =
            self.execute(&json!({"id": "l", "op": "wait", "event": "settled", "timeoutMs": 1500}));
        let got = self
            .chrome
            .as_mut()
            .and_then(|c| c.catch.take())
            .unwrap_or_default();
        let [one] = got.as_slice() else {
            let why = format!("The button makes {} page requests, not one", got.len());
            return Err(stop("LANE_NOT_LEARNED", why));
        };
        let text = |k: &str| one[k].as_str().unwrap_or_default().to_string();
        Ok(Request {
            method: text("method"),
            url: text("url"),
            body: text("postData"),
        })
    }
}
