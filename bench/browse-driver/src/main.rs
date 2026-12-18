// Research harness only. Fixed single-document local fixture, no relay or extension.
#[allow(dead_code)]
#[path = "../../../native/src/cdp.rs"]
mod cdp;
use browse_cdp::{Cdp, CdpError, CdpEvent, CdpTabDriver};
use browse_core::{CallOptions, Evaluated, Realm, TabDriver, World};
use browse_page::TabPage;
use serde_json::{json, Value};
use std::{
    io::BufRead,
    sync::{Arc, Mutex},
};
use tokio::sync::broadcast;

struct Pipe(Mutex<cdp::Chrome>, broadcast::Sender<CdpEvent>);
#[async_trait::async_trait]
impl Cdp for Pipe {
    async fn send(&self, m: &str, p: Value, s: Option<&str>) -> Result<Value, CdpError> {
        if s.is_some()
            || !matches!(
                m,
                "Page.enable"
                    | "Page.setLifecycleEventsEnabled"
                    | "Page.getFrameTree"
                    | "Page.createIsolatedWorld"
                    | "Runtime.evaluate"
                    | "Runtime.callFunctionOn"
                    | "Runtime.releaseObject"
                    | "Runtime.releaseObjectGroup"
                    | "Runtime.getProperties"
                    | "DOM.describeNode"
            )
        {
            return Err(CdpError::Protocol("fixture restriction".into()));
        }
        self.0
            .lock()
            .unwrap()
            .call(m, p, 5000)
            .map_err(CdpError::Protocol)
    }
    fn events(&self) -> broadcast::Receiver<CdpEvent> {
        self.1.subscribe()
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let port = std::env::args().nth(1).unwrap().parse::<u16>().unwrap();
    assert!(port > 1024);
    let mut chrome = cdp::Chrome::launch().unwrap();
    chrome.call("Page.enable", json!({}), 5000).unwrap();
    chrome.clear_events();
    chrome
        .call(
            "Page.navigate",
            json!({"url":format!("http://127.0.0.1:{port}/?delay=20")}),
            5000,
        )
        .unwrap();
    chrome.wait_event("Page.loadEventFired", 5000).unwrap();
    let driver = CdpTabDriver::new(Arc::new(Pipe(Mutex::new(chrome), broadcast::channel(16).0)));
    let page = TabPage::attach(1, driver.clone()).await.unwrap();
    let frame = page.main_frame();
    let realm = Realm {
        frame: frame.clone().into(),
        world: World::Isolated,
    };
    let eval = |src: &'static str| {
        driver.evaluate(
            &realm,
            src,
            CallOptions {
                await_promise: true,
                ..Default::default()
            },
        )
    };
    assert!(
        matches!(eval("document.title").await,Ok(Ok(Evaluated::Json(ref v))) if v=="Nexus Dynamic Fixture")
    );
    println!("ready");
    for line in std::io::stdin().lock().lines() {
        let op = line.unwrap();
        let v = if op == "discover" {
            page.call_value(&frame,"capture",vec![browse_page::page::Arg::Value(json!({"interactive":true,"compact":true,"maxCandidates":500,"maxItems":50,"depth":12}))],false).await.expect("capture")
        } else {
            let script=match op.as_str(){
                "extract"=>"document.querySelector('#result-status').textContent",
                "fill"=>"(()=>{const e=document.querySelector('#query-input');e.value='sample';e.dispatchEvent(new Event('input',{bubbles:true}));e.dispatchEvent(new Event('change',{bubbles:true}));return e.value==='sample'})()",
                "click"=>"(()=>{document.querySelector('#submit-btn').click();return document.querySelector('#result-status').textContent==='pending'})()",
                "wait"=>"new Promise(resolve=>{const e=document.querySelector('#result-status');const o=new MutationObserver(check);function check(){if(e.textContent==='ready'){o.disconnect();resolve(true)}}o.observe(e,{childList:true});check()})",
                "result"=>"document.querySelector('#result-value').textContent",
                _=>break
            };
            match eval(script).await {
                Ok(Ok(Evaluated::Json(v))) => v,
                _ => panic!("fixture evaluation failed"),
            }
        };
        println!("{}", v);
    }
    page.release().await;
}
