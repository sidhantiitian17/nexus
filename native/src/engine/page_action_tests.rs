//! select, date and time fill, upload, drag and scroll on real Chrome and a
//! local made-up page. Every effect is read back from the page or the server.

use super::*;
use crate::bundle::{append_bundle, Bundle, Manifest};
use std::io::{Read as _, Write as _};
use std::sync::{Arc, Mutex};

const PAGE: &str = r##"<!doctype html><title>Form</title>
<style>#list li,#box,#bin,#knob{width:120px;height:24px;touch-action:none}#knob{position:relative;left:0}
#cover{position:absolute;left:0;top:0;width:100%;height:100%}#wrap{position:relative;width:120px;height:24px}</style>
<div id=log></div>
<select id=city onchange="log.textContent+='c:'+this.value+';'">
<option value="">Pick</option><option value=pat>Patna</option><option value=pun>Pune</option>
<option value=x1>Twin</option><option value=x2>Twin</option><option value=old disabled>Closed</option></select>
<select id=many multiple><option>red</option><option>green</option><option>blue</option></select>
<select id=stubborn onchange="this.selectedIndex=0"><option>a</option><option>b</option></select>
<select id=autopost onchange="fetch('/order',{method:'POST',body:'qty=1'})"><option>1</option><option>2</option></select>
<select id=jump onchange="location.href='/'+this.value"><option>one</option><option>two</option></select>
<select id=off disabled><option>1</option><option>2</option></select>
<select id=gone style="display:none"><option>1</option><option>2</option></select>
<input id=d type=date min=2026-01-01 max=2026-12-31 onchange="log.textContent+='d:'+this.value+';'">
<input id=t type=time><input id=dt type=datetime-local><input id=m type=month><input id=w type=week>
<input id=r type=range min=0 max=10 step=5 value=0><input id=col type=color><input id=cb type=checkbox>
<input id=tracked type=date><input id=bad type=date onchange="this.value=''">
<input id=ro type=date readonly>
<input id=file type=file><input id=files type=file multiple>
<input id=eager type=file onchange="fetch('/order',{method:'POST',body:this.files[0]})">
<input id=clears type=file onchange="log.textContent+='f:'+this.files[0].name+';';this.value=''">
<button id=send onclick="fetch('/up',{method:'POST',body:file.files[0]}).then(()=>document.title='sent')">Go</button>
<ul id=list><li id=li1 draggable=true>one</li><li id=li2 draggable=true>two</li></ul>
<div id=bin></div><div id=closed>no</div>
<div id=track style="width:400px"><div id=knob></div></div>
<button id=buy onclick="log.textContent+='BOUGHT;'" style="width:200px">Buy</button>
<div id=wrap><div id=hidden>x</div><div id=cover></div></div>
<div id=box style="height:60px;overflow:auto"><div style="height:600px"></div><p id=deep>deep</p></div>
<div style="height:3000px"></div><p id=foot>foot</p>
<script>
// A framework that watches the value through its own setter, as React does.
{const p=Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value');let seen='';
Object.defineProperty(tracked,'value',{get(){return p.get.call(this)},set(v){seen=v;p.set.call(this,v)}});
tracked.addEventListener('input',()=>{if(p.get.call(tracked)!==seen)log.textContent+='t:'+tracked.value+';'})}
let held=null;for(const li of list.children)li.ondragstart=e=>{held=li;e.dataTransfer.setData('text/plain',li.id)};
bin.ondragover=e=>e.preventDefault();
bin.ondrop=e=>{e.preventDefault();bin.append(held);log.textContent+='drop:'+e.dataTransfer.getData('text/plain')+';'};
let from=null;knob.onpointerdown=e=>{from=e.clientX-(parseInt(knob.style.left)||0);knob.setPointerCapture(e.pointerId)};
knob.onpointermove=e=>{if(from!==null)knob.style.left=(e.clientX-from)+'px'};knob.onpointerup=()=>{from=null};
let more=0;addEventListener('scroll',()=>{if(!more&&scrollY+innerHeight>document.documentElement.scrollHeight-50){more=1;
const p=document.createElement('p');p.id='lazy';p.textContent='more';p.style.height='900px';document.body.append(p)}});
</script>"##;

type Seen = Arc<Mutex<Vec<(String, String)>>>;

/// Serves the page and keeps every request but the page's own, with its body.
fn site() -> (u16, Seen) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Seen = Arc::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for mut s in listener.incoming().flatten() {
            let log = log.clone();
            std::thread::spawn(move || {
                let mut all = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let n = s.read(&mut buf).unwrap_or(0);
                    all.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&all).into_owned();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else {
                        if n == 0 {
                            return;
                        }
                        continue;
                    };
                    let want = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length: ")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if body.len() < want && n > 0 {
                        continue;
                    }
                    let line = head.lines().next().unwrap_or("");
                    let line = line.trim_end_matches(" HTTP/1.1").to_string();
                    if line != "GET /" && line != "GET /favicon.ico" {
                        log.lock().unwrap().push((line, body.to_string()));
                    }
                    break;
                }
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n{PAGE}",
                    PAGE.len()
                );
            });
        }
    });
    (port, seen)
}

fn root() -> bool {
    // SAFETY: no preconditions.
    let root = unsafe { libc::geteuid() } == 0;
    if root {
        eprintln!("skip: Chrome refuses root");
    }
    root
}

fn open(e: &mut Engine, url: &str) {
    let r = e.execute(&json!({"id":"0","op":"navigate","url":url}));
    assert_eq!(r["ok"], true, "{r}");
}

fn plain(port: u16) -> Engine {
    let mut e = Engine::new();
    open(&mut e, &format!("http://127.0.0.1:{port}/"));
    e
}

fn signed(dir: &std::path::Path, port: u16, actions: Value, files: Value, sends: Value) -> Engine {
    let store = dir.join("bundles.jsonl");
    let now = crate::bundle::now_unix();
    let mut chunk = json!({"title":"Form","sites":[format!("http://127.0.0.1:{port}")],
        "actions":actions,"sends":sends});
    if !files.is_null() {
        chunk["files"] = files;
    }
    let manifest: Manifest = serde_json::from_value(
        json!({"task":"Fill the form","expiresUnix":now + 600,"chunks":[chunk]}),
    )
    .unwrap();
    let mut b = Bundle::declare(manifest, now).unwrap();
    b.approve_for(&store, now).unwrap();
    append_bundle(&store, &b).unwrap();
    let mut e = Engine::new();
    e.bundle_id = Some(b.id.clone());
    e.bundle_path = store;
    open(&mut e, &format!("http://127.0.0.1:{port}/"));
    e
}

fn ok(e: &mut Engine, op: Value) -> Value {
    let r = e.execute(&op);
    assert_eq!(r["ok"], true, "{op}: {r}");
    r["result"].clone()
}

fn no(e: &mut Engine, op: Value, code: &str) -> Value {
    let r = e.execute(&op);
    assert_eq!(r["ok"], false, "{op}: {r}");
    assert_eq!(r["error"]["code"], code, "{op}: {r}");
    assert!(
        r["error"]["details"]["nextStep"]["message"].is_string(),
        "{code} names no next step: {r}"
    );
    r["error"].clone()
}

/// What the page itself holds, read past every Nexus op.
fn js(e: &mut Engine, expr: &str) -> Value {
    let chrome = e.chrome.as_mut().unwrap();
    let r = chrome
        .call(
            "Runtime.evaluate",
            json!({"expression":expr,"returnByValue":true,"awaitPromise":true}),
            5000,
        )
        .unwrap();
    r["result"]["value"].clone()
}

#[test]
fn select_picks_exactly_what_was_asked_or_says_why_not() {
    if root() {
        return;
    }
    let (port, seen) = site();
    let mut e = plain(port);
    let r = ok(
        &mut e,
        json!({"id":"1","op":"select","selector":"#city","label":"Pune"}),
    );
    assert_eq!(r["selected"], true, "{r}");
    assert_eq!(r["confirmed"], true, "{r}");
    assert_eq!(js(&mut e, "city.value"), "pun");
    ok(
        &mut e,
        json!({"id":"2","op":"select","selector":"#city","value":"pat"}),
    );
    // Asking again changes nothing and tells the page nothing.
    let r = ok(
        &mut e,
        json!({"id":"3","op":"select","selector":"#city","value":"pat"}),
    );
    assert_eq!(r["changed"], false, "{r}");
    assert_eq!(js(&mut e, "log.textContent"), "c:pun;c:pat;");
    ok(
        &mut e,
        json!({"id":"4","op":"select","selector":"#many","label":["red","blue"]}),
    );
    assert_eq!(
        js(&mut e, "[...many.selectedOptions].map(o=>o.text).join()"),
        "red,blue"
    );

    let err = no(
        &mut e,
        json!({"id":"5","op":"select","selector":"#city","label":"Paris"}),
        "OPTION_NOT_AVAILABLE",
    );
    assert_eq!(err["details"]["reason"], "not_found", "{err}");
    assert_eq!(err["details"]["options"][1]["label"], "Patna", "{err}");
    let err = no(
        &mut e,
        json!({"id":"6","op":"select","selector":"#city","label":"Twin"}),
        "OPTION_NOT_AVAILABLE",
    );
    assert_eq!(err["details"]["reason"], "ambiguous", "{err}");
    let err = no(
        &mut e,
        json!({"id":"7","op":"select","selector":"#city","value":"old"}),
        "OPTION_NOT_AVAILABLE",
    );
    assert_eq!(err["details"]["reason"], "disabled", "{err}");
    let err = no(
        &mut e,
        json!({"id":"8","op":"select","selector":"#city","value":["pat","pun"]}),
        "OPTION_NOT_AVAILABLE",
    );
    assert_eq!(err["details"]["reason"], "single_choice", "{err}");
    assert_eq!(js(&mut e, "city.value"), "pat");
    no(
        &mut e,
        json!({"id":"9","op":"select","selector":"#send","value":"1"}),
        "WRONG_CONTROL",
    );
    for s in ["#off", "#gone"] {
        no(
            &mut e,
            json!({"id":"10","op":"select","selector":s,"value":"2"}),
            "TARGET_NOT_USABLE",
        );
    }
    // The page takes the choice back.
    no(
        &mut e,
        json!({"id":"11","op":"select","selector":"#stubborn","value":"b"}),
        "EFFECT_NOT_CONFIRMED",
    );
    for bad in [
        json!({"id":"12","op":"select","selector":"#city"}),
        json!({"id":"12","op":"select","selector":"#city","value":"pat","label":"Patna"}),
        json!({"id":"12","op":"select","value":"pat"}),
        json!({"id":"12","op":"select","selector":"#city","value":[1]}),
    ] {
        no(&mut e, bad, "MALFORMED_INPUT");
    }
    // A menu that moves to another page.
    let r = ok(
        &mut e,
        json!({"id":"13","op":"select","selector":"#jump","value":"two"}),
    );
    assert_eq!(r["navigated"], true, "{r}");
    assert_eq!(seen.lock().unwrap().last().unwrap().0, "GET /two");
}

#[test]
fn dates_and_times_fill_right_or_refuse_with_the_reason() {
    if root() {
        return;
    }
    let (port, _) = site();
    let mut e = plain(port);
    for (sel, value, holds) in [
        ("#d", "2026-12-24", "2026-12-24"),
        ("#t", "09:30", "09:30"),
        ("#dt", "2026-12-24T09:30", "2026-12-24T09:30"),
        ("#dt", "2026-12-25 10:45", "2026-12-25T10:45"),
        ("#m", "2026-12", "2026-12"),
        ("#w", "2026-W52", "2026-W52"),
        ("#r", "5", "5"),
        ("#col", "#ff8800", "#ff8800"),
        ("#tracked", "2026-02-03", "2026-02-03"),
        ("#d", "", ""),
    ] {
        let r = ok(
            &mut e,
            json!({"id":"1","op":"fill","selector":sel,"value":value}),
        );
        assert_eq!(r["filled"], true, "{sel} {r}");
        assert_eq!(r["confirmed"], true, "{sel} {r}");
        assert_eq!(js(&mut e, &format!("{}.value", &sel[1..])), holds, "{sel}");
    }
    assert_eq!(
        js(&mut e, "log.textContent"),
        "d:2026-12-24;t:2026-02-03;d:;"
    );
    // Not by a selector: the slower road gives the same answer.
    ok(
        &mut e,
        json!({"id":"2","op":"fill","target":{"selector":"#d"},"value":"2026-03-04"}),
    );
    for (sel, value, reason) in [
        ("#d", "24/12/2026", "format"),
        ("#d", "2026-02-30", "format"),
        ("#d", "2027-01-01", "above_max"),
        ("#d", "2025-12-31", "below_min"),
        ("#t", "9.30 am", "format"),
        ("#r", "7", "step"),
        ("#r", "50", "above_max"),
        ("#col", "red", "format"),
    ] {
        let err = no(
            &mut e,
            json!({"id":"3","op":"fill","selector":sel,"value":value}),
            "INVALID_FIELD_VALUE",
        );
        assert_eq!(err["details"]["reason"], reason, "{sel} {value}: {err}");
        assert!(!err.to_string().contains(value) || value.len() < 4, "{err}");
    }
    assert_eq!(js(&mut e, "d.value"), "2026-03-04");
    no(
        &mut e,
        json!({"id":"4","op":"fill","selector":"#bad","value":"2026-01-02"}),
        "EFFECT_NOT_CONFIRMED",
    );
    no(
        &mut e,
        json!({"id":"5","op":"fill","selector":"#ro","value":"2026-01-02"}),
        "UNSUPPORTED_OP",
    );
    for (sel, instead) in [("#city", "select"), ("#file", "upload"), ("#cb", "click")] {
        for value in ["pat", ""] {
            let err = no(
                &mut e,
                json!({"id":"6","op":"fill","selector":sel,"value":value}),
                "WRONG_CONTROL",
            );
            assert_eq!(err["details"]["useOp"], instead, "{sel}: {err}");
        }
    }
}

fn hash(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn upload_sends_only_the_file_that_the_person_named() {
    if root() {
        return;
    }
    let (port, seen) = site();
    let dir = tempfile::tempdir().unwrap();
    let cv = dir.path().join("my cv.txt");
    std::fs::write(&cv, "made-up cv").unwrap();
    let other = dir.path().join("other.txt");
    std::fs::write(&other, "not named").unwrap();

    // No permission, no file, not even on a page of this machine.
    let mut e = plain(port);
    for f in ["cv", cv.to_str().unwrap()] {
        no(
            &mut e,
            json!({"id":"1","op":"upload","selector":"#file","file":f}),
            "UPLOAD_NOT_APPROVED",
        );
    }
    drop(e);

    let files = json!([
        {"name":"cv","path":cv,"sha256":hash(b"made-up cv")},
        {"name":"note","path":other,"sha256":hash(b"not named")},
        {"name":"lost","path":dir.path().join("lost.txt"),"sha256":hash(b"x")}
    ]);
    let mut e = signed(
        dir.path(),
        port,
        json!(["navigate", "upload", "click"]),
        files,
        json!(["/up"]),
    );
    for f in [json!(cv), json!("CV"), json!("../cv"), json!("else")] {
        no(
            &mut e,
            json!({"id":"2","op":"upload","selector":"#file","file":f}),
            "UPLOAD_NOT_APPROVED",
        );
    }
    let r = ok(
        &mut e,
        json!({"id":"3","op":"upload","selector":"#file","file":"cv"}),
    );
    assert_eq!(r["uploaded"], true, "{r}");
    assert_eq!(r["confirmed"], true, "{r}");
    assert!(!r.to_string().contains(dir.path().to_str().unwrap()), "{r}");
    assert_eq!(js(&mut e, "file.files[0].name"), "my cv.txt");
    // What the page gets is what was checked, whatever happens to the file.
    std::fs::write(&cv, "swapped!!!").unwrap();
    ok(&mut e, json!({"id":"4","op":"click","selector":"#send"}));
    for _ in 0..50 {
        if js(&mut e, "document.title") == "sent" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(
        *seen.lock().unwrap(),
        [("POST /up".to_string(), "made-up cv".to_string())]
    );
    let err = no(
        &mut e,
        json!({"id":"5","op":"upload","selector":"#file","file":"cv"}),
        "UPLOAD_FILE_CHANGED",
    );
    assert_eq!(err["details"]["file"], "cv", "{err}");
    no(
        &mut e,
        json!({"id":"6","op":"upload","selector":"#file","file":"lost"}),
        "UPLOAD_FILE_CHANGED",
    );
    std::fs::write(&cv, "made-up cv").unwrap();
    // A page that sends the file by itself, to a path that nobody allowed.
    no(
        &mut e,
        json!({"id":"7","op":"upload","selector":"#eager","file":"cv"}),
        "SEND_NOT_APPROVED",
    );
    assert_eq!(seen.lock().unwrap().len(), 1);
    // A page that empties the field once it has the file.
    ok(
        &mut e,
        json!({"id":"8","op":"upload","selector":"#clears","file":"cv"}),
    );
    assert_eq!(js(&mut e, "log.textContent"), "f:my cv.txt;");
    ok(
        &mut e,
        json!({"id":"9","op":"upload","selector":"#files","file":["cv","note"]}),
    );
    assert_eq!(js(&mut e, "files.files.length"), 2);
    let err = no(
        &mut e,
        json!({"id":"10","op":"upload","selector":"#file","file":["cv","note"]}),
        "WRONG_CONTROL",
    );
    assert_eq!(err["details"]["reason"], "single_file", "{err}");
    no(
        &mut e,
        json!({"id":"11","op":"upload","selector":"#d","file":"cv"}),
        "WRONG_CONTROL",
    );
    // The copies are gone with the session.
    let stage = e.upload_stage_path().unwrap();
    assert!(stage.exists());
    e.execute(&json!({"id":"12","op":"exit"}));
    assert!(!stage.exists());
}

#[test]
fn drag_moves_things_and_never_works_as_a_click() {
    if root() {
        return;
    }
    let (port, _) = site();
    let mut e = plain(port);
    let r = ok(
        &mut e,
        json!({"id":"1","op":"drag","target":"#li1","to":"#bin"}),
    );
    assert_eq!(r["dragged"], true, "{r}");
    assert_eq!(r["how"], "dragdrop", "{r}");
    assert_eq!(js(&mut e, "bin.textContent"), "one");
    assert_eq!(js(&mut e, "log.textContent"), "drop:li1;");
    let r = ok(
        &mut e,
        json!({"id":"2","op":"drag","target":"#knob","by":{"x":150,"y":0}}),
    );
    assert_eq!(r["how"], "pointer", "{r}");
    assert_eq!(js(&mut e, "knob.style.left"), "150px");
    let slider = json!({"id":"3","op":"drag","target":"#r","by":{"x":60,"y":0}});
    if e.chrome.as_ref().unwrap().is_light() {
        // Its sliders do not follow the mouse, and it is not claimed.
        no(&mut e, slider, "EFFECT_NOT_CONFIRMED");
    } else {
        ok(&mut e, slider);
        assert_ne!(js(&mut e, "r.value"), "0");
    }

    // Nothing there takes a drop; nothing moved.
    let err = no(
        &mut e,
        json!({"id":"4","op":"drag","target":"#li2","to":"#closed"}),
        "EFFECT_NOT_CONFIRMED",
    );
    assert_eq!(err["details"]["reason"], "drop_not_taken", "{err}");
    assert_eq!(js(&mut e, "li2.parentNode.id"), "list");
    let err = no(
        &mut e,
        json!({"id":"5","op":"drag","target":"#buy","by":{"x":20,"y":0}}),
        "EFFECT_NOT_CONFIRMED",
    );
    assert_eq!(err["details"]["reason"], "nothing_changed", "{err}");
    assert_eq!(js(&mut e, "log.textContent"), "drop:li1;");
    // The page still hears an ordinary click afterwards.
    ok(&mut e, json!({"id":"6","op":"click","selector":"#buy"}));
    assert_eq!(js(&mut e, "log.textContent"), "drop:li1;BOUGHT;");
    for (from, to) in [("#hidden", "#bin"), ("#knob", "#hidden")] {
        no(
            &mut e,
            json!({"id":"7","op":"drag","target":from,"to":to}),
            "TARGET_NOT_USABLE",
        );
    }
    no(
        &mut e,
        json!({"id":"8","op":"drag","target":"#knob","by":{"x":90000,"y":0}}),
        "TARGET_NOT_USABLE",
    );
    for bad in [
        json!({"id":"9","op":"drag","target":"#knob"}),
        json!({"id":"9","op":"drag","target":"#knob","to":"#bin","by":{"x":1,"y":1}}),
        json!({"id":"9","op":"drag","target":"#knob","by":{"x":1,"y":1}}),
        json!({"id":"9","op":"drag","to":"#knob"}),
        json!({"id":"9","op":"drag","target":"#knob","by":{"x":"9"}}),
    ] {
        no(&mut e, bad, "MALFORMED_INPUT");
    }
}

#[test]
fn scroll_says_where_it_ended() {
    if root() {
        return;
    }
    let (port, _) = site();
    let mut e = plain(port);
    let r = ok(&mut e, json!({"id":"1","op":"scroll","by":{"y":400}}));
    assert_eq!(r["moved"], true, "{r}");
    assert_eq!(r["y"], 400, "{r}");
    let r = ok(&mut e, json!({"id":"2","op":"scroll","selector":"#city"}));
    assert_eq!(r["inView"], true, "{r}");
    // More is loaded at the end, so the end is not the end yet.
    let r = ok(&mut e, json!({"id":"3","op":"scroll","to":"bottom"}));
    assert_eq!(js(&mut e, "!!document.getElementById('lazy')"), true);
    assert_eq!(r["atEnd"], false, "{r}");
    let r = ok(&mut e, json!({"id":"4","op":"scroll","to":"bottom"}));
    assert_eq!(r["atEnd"], true, "{r}");
    let r = ok(&mut e, json!({"id":"5","op":"scroll","to":"bottom"}));
    assert_eq!(r["moved"], false, "{r}");
    let r = ok(&mut e, json!({"id":"6","op":"scroll","to":"top"}));
    assert_eq!(r["atStart"], true, "{r}");
    let r = ok(
        &mut e,
        json!({"id":"7","op":"scroll","target":"#box","to":"bottom"}),
    );
    assert_eq!(r["moved"], true, "{r}");
    assert_ne!(js(&mut e, "box.scrollTop"), 0);
    assert_eq!(js(&mut e, "scrollY"), 0);
    no(
        &mut e,
        json!({"id":"8","op":"scroll","target":"#list","to":"bottom"}),
        "TARGET_NOT_USABLE",
    );
    for bad in [
        json!({"id":"9","op":"scroll"}),
        json!({"id":"9","op":"scroll","to":"left-ish"}),
        json!({"id":"9","op":"scroll","to":"top","by":{"y":1}}),
        json!({"id":"9","op":"scroll","by":{"y":0}}),
        json!({"id":"9","op":"scroll","by":{"y":1e12}}),
        json!({"id":"9","op":"scroll","by":{"z":1}}),
    ] {
        no(&mut e, bad, "MALFORMED_INPUT");
    }
}

/// click and fill in a permission do not bring the new actions along, and a
/// choice cannot send what a click could not.
#[test]
fn each_action_needs_its_own_word_in_the_permission() {
    if root() {
        return;
    }
    let (port, seen) = site();
    let dir = tempfile::tempdir().unwrap();
    let old =
        json!(["navigate", "discover", "click", "fill", "press", "extract", "wait", "assert"]);
    let mut e = signed(dir.path(), port, old, Value::Null, json!([]));
    for op in [
        json!({"id":"1","op":"select","selector":"#city","value":"pat"}),
        json!({"id":"2","op":"upload","selector":"#file","file":"cv"}),
        json!({"id":"3","op":"drag","target":"#knob","by":{"x":50,"y":0}}),
        json!({"id":"4","op":"scroll","to":"bottom"}),
    ] {
        no(&mut e, op, "BUNDLE_NOT_ALLOWED");
    }
    assert_eq!(js(&mut e, "city.value"), "");
    drop(e);

    let dir = tempfile::tempdir().unwrap();
    let new = json!(["navigate", "select", "drag", "scroll"]);
    let mut e = signed(dir.path(), port, new, Value::Null, json!([]));
    ok(
        &mut e,
        json!({"id":"5","op":"select","selector":"#city","value":"pat"}),
    );
    no(
        &mut e,
        json!({"id":"6","op":"select","selector":"#autopost","value":"2"}),
        "SEND_NOT_APPROVED",
    );
    ok(&mut e, json!({"id":"7","op":"scroll","to":"bottom"}));
    ok(
        &mut e,
        json!({"id":"8","op":"drag","target":"#knob","by":{"x":50,"y":0}}),
    );
    assert_eq!(seen.lock().unwrap().len(), 0);
}

/// Every address of this run, with two sites in the same session.
#[test]
fn a_file_goes_only_to_the_site_it_was_named_for() {
    if root() {
        return;
    }
    let (a, _) = site();
    let (b, _) = site();
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("f.txt");
    std::fs::write(&f, "x").unwrap();
    let now = crate::bundle::now_unix();
    let store = dir.path().join("bundles.jsonl");
    let manifest: Manifest =
        serde_json::from_value(json!({"task":"t","expiresUnix":now+600,"chunks":[
        {"title":"a","sites":[format!("http://127.0.0.1:{a}")],"actions":["navigate","upload"],
         "files":[{"name":"f","path":f,"sha256":hash(b"x")}]},
        {"title":"b","sites":[format!("http://127.0.0.1:{b}")],"actions":["navigate","upload"],
         "files":[{"name":"g","path":f,"sha256":hash(b"x")}]}]}))
        .unwrap();
    let mut bundle = Bundle::declare(manifest, now).unwrap();
    bundle.approve_for(&store, now).unwrap();
    append_bundle(&store, &bundle).unwrap();
    let mut e = Engine::new();
    e.bundle_id = Some(bundle.id.clone());
    e.bundle_path = store;
    open(&mut e, &format!("http://127.0.0.1:{b}/"));
    no(
        &mut e,
        json!({"id":"1","op":"upload","selector":"#file","file":"f"}),
        "UPLOAD_NOT_APPROVED",
    );
    ok(
        &mut e,
        json!({"id":"2","op":"upload","selector":"#file","file":"g"}),
    );
}

#[test]
fn a_bad_step_stops_a_replay_before_it_starts() {
    for (step, good) in [
        (json!({"op":"select","target":"#a","value":"x"}), true),
        (json!({"op":"select","target":"#a","label":["x","y"]}), true),
        (json!({"op":"select","target":"#a"}), false),
        (json!({"op":"select","value":"x"}), false),
        (json!({"op":"upload","target":"#a","file":"cv"}), true),
        (json!({"op":"upload","target":"#a","file":[]}), false),
        (
            json!({"op":"upload","target":"#a","path":"/etc/passwd"}),
            false,
        ),
        (json!({"op":"drag","target":"#a","to":"#b"}), true),
        (json!({"op":"drag","target":"#a","by":{"x":9}}), true),
        (json!({"op":"drag","target":"#a","to":""}), false),
        (json!({"op":"drag","target":"#a"}), false),
        (json!({"op":"scroll","to":"bottom"}), true),
        (json!({"op":"scroll","target":"e4"}), true),
        (json!({"op":"scroll"}), false),
        (json!({"op":"scroll","to":"up"}), false),
    ] {
        let got = validate_replay_step(&step);
        assert_eq!(got.is_none(), good, "{step}: {got:?}");
    }
}

/// Hand-made menus and draggable things are listed, and work by their refs.
/// The quick check that runs before the selector must let through everything
/// that the selector names, or an action has no target to name.
#[test]
fn discover_quick_check_drops_nothing_the_selector_names() {
    if root() {
        return;
    }
    let (port, _) = site();
    let mut e = plain(port);
    js(
        &mut e,
        "{const u=document.createElement('section');u.innerHTML=`<details><summary id=q1>More</summary>x</details>\
         <p id=q2 draggable=true>drag me</p><p id=q3 role=tab>tab</p><p id=q4 role=switch>switch</p>\
         <p id=q5 role=menuitem>item</p><p id=q6 tabindex=0>stop</p>\
         <a id=q8 href='/x'>link</a><textarea id=q9></textarea>`;document.body.prepend(u)}",
    );
    let r = ok(&mut e, json!({"id":"1","op":"discover","limit":100}));
    let all = r["elements"].as_array().unwrap();
    for id in ["q1", "q2", "q3", "q4", "q5", "q6", "q8", "q9"] {
        assert!(all.iter().any(|x| x["id"] == id), "{id} not in {r}");
    }
}

/// A control behind an open modal dialog is out of a person's reach, so it is
/// out of an agent's reach too, by whatever name it is called.
#[test]
fn a_control_behind_a_modal_dialog_takes_no_action() {
    if root() {
        return;
    }
    let (port, _) = site();
    let mut e = plain(port);
    js(
        &mut e,
        "{const d=document.createElement('dialog');d.innerHTML='<select id=inside><option>1</option><option>2</option></select>';\
         document.body.append(d);d.showModal()}",
    );
    for cmd in [
        json!({"id":"1","op":"select","target":"#city","label":"Pune"}),
        json!({"id":"2","op":"drag","target":"#li1","to":"#bin"}),
        json!({"id":"3","op":"fill","target":"#d","value":"2026-05-06"}),
    ] {
        let r = e.execute(&cmd);
        assert_eq!(r["ok"], false, "{r}");
    }
    assert_eq!(js(&mut e, "city.value+d.value+log.textContent"), "");
    ok(
        &mut e,
        json!({"id":"4","op":"select","target":"#inside","label":"2"}),
    );
}

#[test]
fn discover_lists_menu_entries_and_draggable_things() {
    if root() {
        return;
    }
    let (port, _) = site();
    let mut e = plain(port);
    js(
        &mut e,
        "{const u=document.createElement('ul');u.innerHTML='<li role=option>Alpha</li>';\
         u.firstChild.onclick=()=>log.textContent='alpha';document.body.prepend(u)}",
    );
    let r = ok(&mut e, json!({"id":"1","op":"discover","limit":100}));
    let find = |name: &str| {
        let all = r["elements"].as_array().unwrap();
        let hit = all.iter().find(|x| x["label"] == name || x["id"] == name);
        hit.unwrap_or_else(|| panic!("{name} not in {r}"))["ref"].clone()
    };
    let (entry, li, city, day) = (find("Alpha"), find("li1"), find("city"), find("d"));
    ok(&mut e, json!({"id":"2","op":"click","target":entry}));
    assert_eq!(js(&mut e, "log.textContent"), "alpha");
    ok(
        &mut e,
        json!({"id":"3","op":"drag","target":li,"to":"#bin"}),
    );
    assert_eq!(js(&mut e, "bin.textContent"), "one");
    ok(
        &mut e,
        json!({"id":"4","op":"select","target":city,"label":"Pune"}),
    );
    ok(
        &mut e,
        json!({"id":"5","op":"fill","target":day,"value":"2026-05-06"}),
    );
    assert_eq!(js(&mut e, "city.value+d.value"), "pun2026-05-06");
}
