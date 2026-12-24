use super::compile::{self, Target, View};
use super::draft::{Draft, Op};
use super::edit;
use super::project::Project;
use std::path::{Path, PathBuf};

const APP: &str = include_str!("../../../examples/react-shop/src/App.tsx");
const CARD: &str = include_str!("../../../examples/react-shop/src/Card.jsx");

fn view<'a>(file: &'a str, mark: bool) -> View<'a> {
    View {
        file,
        mark,
        package: false,
    }
}

/// Everything is an ES module, except packages called like React's.
fn fake(spec: &str) -> Result<Target, super::Fail> {
    Ok(match spec {
        "react" | "react-dom" => Target::Cjs(format!("/node_modules/{spec}/index.js")),
        s if s.ends_with(".css") => Target::Css(s.into()),
        s if s.ends_with(".svg") => Target::Asset(s.into()),
        s => Target::Esm(format!("{s}.js")),
    })
}

fn js(file: &str, src: &str) -> String {
    compile::module(src, &view(file, false), &mut fake).expect("compiles")
}

fn at(src: &str, needle: &str) -> String {
    let i = src.find(needle).expect("needle");
    let line = src[..i].matches('\n').count() + 1;
    let col = i - src[..i].rfind('\n').map_or(0, |n| n + 1) + 1;
    format!("{line}:{col}")
}

/// A throwaway project: the sample without its packages.
fn sample() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("shop");
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples/react-shop");
    std::fs::create_dir_all(root.join("src")).unwrap();
    for f in ["index.html", "package.json"] {
        std::fs::copy(from.join(f), root.join(f)).unwrap();
    }
    for f in std::fs::read_dir(from.join("src")).unwrap().flatten() {
        std::fs::copy(f.path(), root.join("src").join(f.file_name())).unwrap();
    }
    (dir, root)
}

fn draft(root: &Path, state: &Path) -> Draft {
    Draft::open(Project::open(root).unwrap(), state).unwrap()
}

fn disk(root: &Path, f: &str) -> String {
    std::fs::read_to_string(root.join(f)).unwrap()
}

// ---- compile

#[test]
fn compiled_code_has_no_jsx_or_types_and_keeps_every_line() {
    for (file, src) in [("src/App.tsx", APP), ("src/Card.jsx", CARD)] {
        let out = js(file, src);
        compile::check_plain_js(&out).unwrap_or_else(|e| panic!("{file}: {e}\n{out}"));
        assert_eq!(out.lines().count(), src.lines().count(), "{file}");
        for (n, line) in src.lines().enumerate() {
            if let Some(word) = line.split('"').nth(1).filter(|w| w.len() > 3) {
                let made = out.lines().nth(n).unwrap();
                assert!(made.contains(word), "line {}: {made}", n + 1);
            }
        }
    }
}

#[test]
fn an_import_that_is_only_a_type_is_dropped() {
    let out = js("src/App.tsx", APP);
    assert!(!out.contains("./types"), "{out}");
    let kept = js("a.jsx", "import { Item } from './types';");
    assert!(kept.contains("./types.js"), "a .jsx file keeps its imports");
}

#[test]
fn text_and_entities_follow_the_jsx_rules() {
    let out = js(
        "a.jsx",
        "const a = <p>\n  one &amp; two\n  three <b>x</b> {'y'} \n</p>;",
    );
    assert!(out.contains(r#""one & two three ""#), "{out}");
    assert!(out.contains(r#"" ""#), "{out}");
    let out = js(
        "a.jsx",
        "const a = <p title=\"a &quot;b&quot;\">&#8377;5 &foo;</p>;",
    );
    assert!(
        out.contains(r#""a \"b\"""#) && out.contains("₹5 &foo;"),
        "{out}"
    );
}

#[test]
fn only_the_marked_view_carries_places_and_only_on_real_elements() {
    let src = "const a = <Card><div id=\"x\" /></Card>;";
    assert!(!js("a.jsx", src).contains("data-nx"));
    let out = compile::module(src, &view("a.jsx", true), &mut fake).unwrap();
    assert_eq!(out.matches("data-nx").count(), 1, "{out}");
    assert!(out.contains("\"data-nx\":\"a.jsx:1:17\""), "{out}");
}

#[test]
fn typescript_that_is_more_than_types_is_refused_by_name() {
    for src in [
        "enum A { B }",
        "class A { constructor(private x: number) {} }",
        "namespace A { export const b = 1 }",
    ] {
        let e = compile::module(src, &view("a.ts", false), &mut fake).unwrap_err();
        assert_eq!(e.code, "SYNTAX_NOT_SUPPORTED", "{src}");
    }
    let e = compile::module("const a = <p>", &view("a.jsx", false), &mut fake).unwrap_err();
    assert_eq!(e.code, "SYNTAX_ERROR");
}

#[test]
fn common_types_vanish() {
    let src = "import type A from 'a';\nexport interface B { c: string }\ntype D = B | null;\n\
        declare const q: number;\nabstract class E<T> extends F<T> implements G, H {\n  private readonly x?: T;\n  \
        static async m<U>(this: E<U>, a?: U, ...r: U[]): Promise<void> {}\n  abstract z(): void;\n  declare y: T;\n}\n\
        const f = <T,>(a: T, { b }: { b: T } = {} as any): a is T => a!.b satisfies T;\n\
        function g(a: string): void;\nfunction g(a: any) { try {} catch (e: unknown) {} return h<string>(a) }\n\
        let v!: string; for (const k of w as string[]) {}\nexport type { B as C };\nexport { f, type D };";
    let out = compile::module(src, &view("a.ts", false), &mut fake).unwrap();
    compile::check_plain_js(&out).unwrap_or_else(|e| panic!("{e}\n{out}"));
    assert!(out.contains("export { f"), "{out}");
}

#[test]
fn a_commonjs_package_loads_only_the_development_half() {
    let src = "'use strict';\nif (process.env.NODE_ENV === 'production') {\n  module.exports = require('./prod.js');\n} else {\n  module.exports = require('./dev.js');\n}";
    let mut asked = Vec::new();
    let v = View {
        file: "node_modules/x/index.js",
        mark: false,
        package: true,
    };
    let out = compile::commonjs(src, &v, &mut |s| {
        asked.push(s.to_string());
        Ok(Target::Cjs(format!("/{s}")))
    })
    .unwrap();
    assert_eq!(asked, ["./dev.js"]);
    assert!(out.contains("export default module.exports"), "{out}");
}

// ---- edit

#[test]
fn text_is_changed_in_place_and_cannot_break_out() {
    let p = at(APP, "<h1>");
    let new = edit::apply(APP, "src/App.tsx", &Op::text(&p, "Nayi {Dukaan} <b>")).unwrap();
    assert!(
        new.contains("<h1>Nayi &#123;Dukaan&#125; &lt;b&gt;</h1>"),
        "{new}"
    );
    assert_eq!(new.lines().count(), APP.lines().count());
    // Layout around the text stays as the person wrote it.
    let new = edit::apply(
        APP,
        "src/App.tsx",
        &Op::text(&at(APP, "<button"), "Khareedein"),
    )
    .unwrap();
    assert!(
        new.contains("{count === 0}>\n        Khareedein\n      </button>"),
        "{new}"
    );
}

#[test]
fn text_that_comes_from_code_is_not_overwritten() {
    for needle in ["<h2>", "<p>Total", "<ul>"] {
        let e = edit::apply(APP, "src/App.tsx", &Op::text(&at(APP, needle), "x")).unwrap_err();
        assert_eq!(e.code, "TEXT_IS_DYNAMIC", "{needle}");
    }
}

#[test]
fn style_is_added_changed_and_removed() {
    let f = "src/App.tsx";
    let lead = at(APP, "<p className=\"lead\"");
    let one = edit::apply(APP, f, &Op::style(&lead, "color", "red")).unwrap();
    assert!(one.contains("style={{ color: \"red\" }}"), "{one}");
    let two = edit::apply(&one, f, &Op::style(&lead, "fontSize", "20px")).unwrap();
    assert!(
        two.contains("style={{ color: \"red\", fontSize: \"20px\" }}"),
        "{two}"
    );
    let three = edit::apply(&two, f, &Op::style(&lead, "color", "")).unwrap();
    assert!(three.contains("style={{ fontSize: \"20px\" }}"), "{three}");
    let h1 = edit::apply(APP, f, &Op::style(&at(APP, "<h1>"), "color", "blue")).unwrap();
    assert!(h1.contains("<h1 style={{ color: \"blue\" }}>"), "{h1}");
    let e = edit::apply(APP, f, &Op::style(&lead, "a:1}} onClick={x} y", "1")).unwrap_err();
    assert_eq!(e.code, "STYLE_INVALID");
}

#[test]
fn class_and_removal() {
    let f = "src/App.tsx";
    let new = edit::apply(APP, f, &Op::class(&at(APP, "<header"), "top wide")).unwrap();
    assert!(new.contains("<header className=\"top wide\">"), "{new}");
    let new = edit::apply(APP, f, &Op::remove(&at(APP, "<output"))).unwrap();
    assert!(!new.contains("<output"), "{new}");
    let e = edit::apply(CARD, "src/Card.jsx", &Op::remove(&at(CARD, "<li"))).unwrap_err();
    assert_eq!(e.code, "ELEMENT_IS_ROOT");
}

#[test]
fn a_replacement_must_be_unique_and_must_parse() {
    let f = "src/Card.jsx";
    let go = |a: &str, b: &str| edit::apply(CARD, f, &Op::replace(a, b));
    assert_eq!(
        go("Jodein", "Lein").unwrap(),
        CARD.replace("Jodein", "Lein")
    );
    assert_eq!(go("missing", "x").unwrap_err().code, "OLD_TEXT_NOT_FOUND");
    assert_eq!(go("price", "x").unwrap_err().code, "OLD_TEXT_NOT_UNIQUE");
    assert_eq!(go("</li>", "").unwrap_err().code, "EDIT_BREAKS_FILE");
}

#[test]
fn an_element_is_described_from_its_source() {
    let d = edit::describe(APP, "src/App.tsx", &at(APP, "<p className=\"lead\"")).unwrap();
    assert_eq!(d["tag"], "p");
    assert_eq!(d["text"], "Garam chai & taaza naashta");
    assert_eq!(d["class"], "lead");
    assert_eq!(d["style"]["color"], "#444");
    let d = edit::describe(APP, "src/App.tsx", &at(APP, "<h2>")).unwrap();
    assert!(d["text"].is_null());
    assert_eq!(
        edit::describe(APP, "src/App.tsx", "1:1").unwrap_err().code,
        "ELEMENT_GONE"
    );
}

// ---- project

#[test]
fn nothing_outside_the_project_or_hidden_is_read() {
    let (dir, root) = sample();
    std::fs::write(root.join(".env"), "KEY=canary").unwrap();
    std::fs::write(dir.path().join("secret.js"), "canary").unwrap();
    std::os::unix::fs::symlink(dir.path().join("secret.js"), root.join("src/link.js")).unwrap();
    let p = Project::open(&root).unwrap();
    for f in [
        ".env",
        "../secret.js",
        "src/../../secret.js",
        "src/link.js",
        ".git/config",
        "/etc/passwd",
    ] {
        assert!(p.read(f).is_err(), "{f}");
    }
    assert!(p.read("src/App.tsx").is_ok());
    // Only the project's own source can be changed.
    assert!(p.editable("node_modules/react/index.js").is_err());
    assert!(p.editable("package.json").is_err());
    assert!(p.editable("src/app.css").is_ok());
}

// ---- draft

#[test]
fn the_project_is_untouched_until_the_person_accepts() {
    let (dir, root) = sample();
    let mut d = draft(&root, &dir.path().join("state"));
    d.change("src/App.tsx", &Op::text(&at(APP, "<h1>"), "Naya"), None)
        .unwrap();
    assert_eq!(disk(&root, "src/App.tsx"), APP);
    assert!(d.read("src/App.tsx").unwrap().contains("<h1>Naya</h1>"));
    let v = d.version();
    d.accept(v).unwrap();
    assert!(disk(&root, "src/App.tsx").contains("<h1>Naya</h1>"));
    assert!(d.changes().is_empty());
    d.take_back().unwrap();
    assert_eq!(disk(&root, "src/App.tsx"), APP);
}

#[test]
fn undo_goes_back_one_change_at_a_time() {
    let (dir, root) = sample();
    let mut d = draft(&root, &dir.path().join("state"));
    let h1 = at(APP, "<h1>");
    d.change("src/App.tsx", &Op::text(&h1, "Ek"), None).unwrap();
    d.change("src/App.tsx", &Op::text(&h1, "Do"), None).unwrap();
    d.undo().unwrap();
    assert!(d.read("src/App.tsx").unwrap().contains("<h1>Ek</h1>"));
    d.undo().unwrap();
    assert_eq!(d.read("src/App.tsx").unwrap(), APP);
    assert_eq!(d.undo().unwrap_err().code, "NOTHING_TO_UNDO");
}

#[test]
fn accept_covers_exactly_what_was_shown() {
    let (dir, root) = sample();
    let mut d = draft(&root, &dir.path().join("state"));
    let h1 = at(APP, "<h1>");
    d.change("src/App.tsx", &Op::text(&h1, "Dekha"), None)
        .unwrap();
    let seen = d.version();
    d.change("src/App.tsx", &Op::text(&h1, "Baad mein"), Some(1))
        .unwrap();
    assert_eq!(d.accept(seen).unwrap_err().code, "DRAFT_CHANGED");
    assert_eq!(disk(&root, "src/App.tsx"), APP);
}

#[test]
fn a_file_changed_elsewhere_is_never_overwritten() {
    let (dir, root) = sample();
    let mut d = draft(&root, &dir.path().join("state"));
    d.change("src/Card.jsx", &Op::replace("Jodein", "Lein"), None)
        .unwrap();
    d.change("src/App.tsx", &Op::text(&at(APP, "<h1>"), "Naya"), None)
        .unwrap();
    std::fs::write(root.join("src/Card.jsx"), "// mine\n").unwrap();
    assert_eq!(d.accept(d.version()).unwrap_err().code, "STALE_FILE");
    assert_eq!(disk(&root, "src/Card.jsx"), "// mine\n");
    assert_eq!(disk(&root, "src/App.tsx"), APP, "all or nothing");
}

#[test]
fn a_draft_survives_a_restart() {
    let (dir, root) = sample();
    let state = dir.path().join("state");
    let mut d = draft(&root, &state);
    d.change("src/Card.jsx", &Op::replace("Jodein", "Lein"), None)
        .unwrap();
    drop(d);
    let d = draft(&root, &state);
    assert!(d.read("src/Card.jsx").unwrap().contains("Lein"));
    assert_eq!(d.changes().len(), 1);
}
