//! JSX and TypeScript to plain JavaScript, in one pass over the parsed file.
//!
//! The text is cut and patched where it stands, never printed anew, so every
//! line keeps its number and nothing else in the file can change. Types are
//! blanked out. Whatever is more than a type (enum, namespace, constructor
//! properties) is refused by name: a guess here would run wrong code.

use super::Fail;
use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{walk, Visit};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType, Span};
use oxc_syntax::xml_entities::XML_ENTITIES;
use std::collections::HashSet;
use std::fmt::Write;

/// Where an import leads, as an address the browser can load.
#[derive(Debug, Clone)]
pub enum Target {
    Esm(String),
    Cjs(String),
    Css(String),
    Asset(String),
}

impl Target {
    fn url(&self) -> &str {
        match self {
            Target::Esm(u) | Target::Cjs(u) | Target::Css(u) | Target::Asset(u) => u,
        }
    }
}

pub type Resolve<'r> = dyn FnMut(&str) -> Result<Target, Fail> + 'r;

pub struct View<'v> {
    /// Path inside the project, with `/`.
    pub file: &'v str,
    /// Write each element's place in the source next to it.
    pub mark: bool,
    /// From node_modules: no JSX or types expected, imports may be missing.
    pub package: bool,
}

pub fn source_type(file: &str) -> SourceType {
    let ts = file.ends_with(".ts") || file.ends_with(".mts");
    let tsx = file.ends_with(".tsx");
    SourceType::mjs().with_typescript(ts || tsx).with_jsx(!ts)
}

pub fn quote(s: &str) -> String {
    // Two line ends that JSON allows bare; fine in JS strings since ES2019.
    serde_json::to_string(s).unwrap_or_default()
}

/// First parse problem, in words with its line.
pub fn syntax_error(src: &str, d: &oxc_diagnostics_message::Message) -> Fail {
    let line = src[..d.offset.min(src.len())].matches('\n').count() + 1;
    Fail::new("SYNTAX_ERROR", format!("Line {line}: {}", d.text))
}

/// The parser's own error type is not re-exported by it; this is the little
/// of it that is needed here.
pub mod oxc_diagnostics_message {
    pub struct Message {
        pub text: String,
        pub offset: usize,
    }
}

pub fn first_problem(ret: &oxc_parser::ParserReturn) -> Option<oxc_diagnostics_message::Message> {
    let d = ret.diagnostics.iter().next()?;
    Some(oxc_diagnostics_message::Message {
        text: d.message.to_string(),
        offset: d.labels.first().map_or(0, |l| l.offset() as usize),
    })
}

#[cfg(test)]
pub fn check_plain_js(src: &str) -> Result<(), String> {
    let a = Allocator::default();
    let ret = Parser::new(&a, src, SourceType::mjs()).parse();
    first_problem(&ret).map_or(Ok(()), |m| {
        let line = src[..m.offset].matches('\n').count() + 1;
        Err(format!("line {line}: {}", m.text))
    })
}

/// Does this package file use import or export?
pub fn is_module(src: &str) -> bool {
    if !src.contains("import") && !src.contains("export") {
        return false;
    }
    let a = Allocator::default();
    let ret = Parser::new(&a, src, SourceType::unambiguous()).parse();
    ret.program.source_type.is_module()
}

pub fn module(src: &str, view: &View, resolve: &mut Resolve) -> Result<String, Fail> {
    let a = Allocator::default();
    let ret = Parser::new(&a, src, source_type(view.file)).parse();
    if let Some(p) = first_problem(&ret) {
        return Err(syntax_error(src, &p));
    }
    let mut w = Work::new(src, view);
    w.visit_program(&ret.program);
    if let Some(f) = w.refused.take() {
        return Err(f);
    }
    for s in &ret.program.body {
        w.imports(s, resolve)?;
    }
    for (span, spec) in std::mem::take(&mut w.lazy) {
        let t = resolve(&spec)?;
        match t {
            Target::Cjs(u) => w.put(
                span,
                format!(
                    "{}).then((m)=>({{...m.default,default:m.default}})",
                    quote(&u)
                ),
            ),
            t => w.put(span, quote(t.url())),
        }
    }
    let mut head = String::new();
    if w.jsx {
        let react = resolve("react")?;
        let from = if matches!(react, Target::Cjs(_)) {
            "__nxR"
        } else {
            "* as __nxR"
        };
        let _ = write!(
            head,
            "import {from} from {};const {{createElement:__nxE,Fragment:__nxF}}=__nxR;",
            quote(react.url())
        );
    }
    if w.interop {
        head.push_str("const __nxD=(m)=>m&&m.__esModule&&\"default\" in m?m.default:m;");
    }
    if src.contains("import.meta.env") {
        head.push_str(
            "import.meta.env={MODE:\"development\",DEV:true,PROD:false,SSR:false,BASE_URL:\"/\"};",
        );
    }
    Ok(head + &w.finish())
}

/// A package file written for Node: its `require` calls become imports, and
/// what it leaves in `module.exports` is the default export.
pub fn commonjs(src: &str, view: &View, resolve: &mut Resolve) -> Result<String, Fail> {
    let a = Allocator::default();
    let ret = Parser::new(&a, src, SourceType::cjs()).parse();
    if let Some(p) = first_problem(&ret) {
        return Err(syntax_error(src, &p));
    }
    let mut w = Work::new(src, view);
    w.visit_program(&ret.program);
    let (mut head, mut map) = (String::new(), String::new());
    let mut seen = HashSet::new();
    for spec in std::mem::take(&mut w.requires) {
        if !seen.insert(spec.clone()) {
            continue;
        }
        // A package may ask for something optional and catch the failure.
        let Ok(t) = resolve(&spec) else { continue };
        let n = seen.len();
        let star = if matches!(t, Target::Cjs(_)) {
            ""
        } else {
            "* as "
        };
        let _ = write!(head, "import {star}__nx{n} from {};", quote(t.url()));
        let _ = write!(map, "{}:__nx{n},", quote(&spec));
    }
    Ok(format!(
        "{head}const __nxM={{{map}}};const module={{exports:{{}}}};(function(module,exports,require){{{}\n}}).call(\
         module.exports,module,module.exports,(n)=>{{if(Object.hasOwn(__nxM,n))return __nxM[n];\
         throw new Error(\"Package not found: \"+n)}});export default module.exports;",
        w.finish()
    ))
}

struct Work<'s> {
    src: &'s str,
    file: &'s str,
    mark: bool,
    typescript: bool,
    package: bool,
    /// (from, to, new text), applied in order of place, then of arrival.
    cuts: Vec<(u32, u32, String)>,
    jsx: bool,
    interop: bool,
    used: HashSet<String>,
    lazy: Vec<(Span, String)>,
    requires: Vec<String>,
    refused: Option<Fail>,
    count: usize,
    lines: Vec<u32>,
}

/// Text of a JSX child as React sees it: lines trimmed and joined.
pub fn jsx_text(raw: &str) -> String {
    let lines: Vec<&str> = raw.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let last = lines.len() - 1;
    let blank = |c| c == ' ' || c == '\t';
    let mut out = String::new();
    for (i, l) in lines.iter().enumerate() {
        let l = if i > 0 {
            l.trim_start_matches(blank)
        } else {
            l
        };
        let l = if i < last {
            l.trim_end_matches(blank)
        } else {
            l
        };
        if l.is_empty() {
            continue;
        }
        if !out.is_empty() && i > 0 {
            out.push(' ');
        }
        out.push_str(l);
    }
    entities(&out)
}

pub fn entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let made = rest[1..].find(';').filter(|n| *n < 12).and_then(|n| {
            let name = &rest[1..=n];
            let c = match name.strip_prefix('#') {
                Some(d) => match d.strip_prefix(['x', 'X']) {
                    Some(h) => u32::from_str_radix(h, 16).ok(),
                    None => d.parse().ok(),
                }
                .and_then(char::from_u32),
                None => XML_ENTITIES.get(name).copied(),
            }?;
            Some((c, n + 2))
        });
        let (c, n) = made.unwrap_or(('&', 1));
        out.push(c);
        rest = &rest[n..];
    }
    out + rest
}

fn is_type_only(d: &Declaration) -> bool {
    match d {
        Declaration::TSTypeAliasDeclaration(_) | Declaration::TSInterfaceDeclaration(_) => true,
        Declaration::FunctionDeclaration(f) => f.declare || f.body.is_none(),
        Declaration::ClassDeclaration(c) => c.declare,
        Declaration::VariableDeclaration(v) => v.declare,
        Declaration::TSEnumDeclaration(e) => e.declare,
        _ => false,
    }
}

impl<'s> Work<'s> {
    fn new(src: &'s str, view: &View<'s>) -> Self {
        let mut lines = vec![0];
        lines.extend(src.match_indices('\n').map(|(i, _)| i as u32 + 1));
        Self {
            src,
            file: view.file,
            mark: view.mark,
            package: view.package,
            typescript: source_type(view.file).is_typescript(),
            cuts: Vec::new(),
            jsx: false,
            interop: false,
            used: HashSet::new(),
            lazy: Vec::new(),
            requires: Vec::new(),
            refused: None,
            count: 0,
            lines,
        }
    }

    fn text(&self, a: u32, b: u32) -> &'s str {
        &self.src[a as usize..b as usize]
    }
    fn put(&mut self, s: Span, new: String) {
        self.cuts.push((s.start, s.end, new));
    }
    /// Replace, and keep the line ends that stood there.
    fn swap(&mut self, a: u32, b: u32, new: &str) {
        let n = self.text(a, b).matches('\n').count();
        self.cuts.push((a, b, format!("{new}{}", "\n".repeat(n))));
    }
    fn insert(&mut self, at: u32, new: &str) {
        self.cuts.push((at, at, new.into()));
    }
    /// Types go; blanks stay, so columns hold too.
    fn blank(&mut self, a: u32, b: u32) {
        let t: String = self
            .text(a, b)
            .chars()
            .map(|c| if c == '\n' { '\n' } else { ' ' })
            .collect();
        self.cuts.push((a, b, t));
    }
    fn refuse(&mut self, at: Span, what: &str) {
        let line = self.lines.partition_point(|l| *l <= at.start);
        self.refused.get_or_insert_with(|| {
            Fail::new(
                "SYNTAX_NOT_SUPPORTED",
                format!("Line {line}: {what} abhi nahi chalta"),
            )
        });
    }
    /// Blank one of the words between two places, such as `private`.
    fn drop_words(&mut self, a: u32, b: u32, words: &[&str]) {
        let mut i = a;
        for part in self
            .text(a, b)
            .split_inclusive(|c: char| !c.is_alphanumeric())
        {
            let w = part.trim_end_matches(|c: char| !c.is_alphanumeric());
            if words.contains(&w) {
                self.blank(i, i + w.len() as u32);
            }
            i += part.len() as u32;
        }
    }
    fn drop_char(&mut self, a: u32, b: u32, c: char) {
        if let Some(i) = self.text(a, b).find(c) {
            let i = a + i as u32;
            self.blank(i, i + 1);
        }
    }

    fn finish(mut self) -> String {
        self.cuts.sort_by_key(|c| c.0);
        let mut out = String::with_capacity(self.src.len() + self.src.len() / 4);
        let mut done = 0;
        for (a, b, new) in &self.cuts {
            // A cut inside one already made, such as a type within a type.
            if *a < done {
                continue;
            }
            out.push_str(self.text(done, *a));
            out.push_str(new);
            done = *b;
        }
        out.push_str(&self.src[done as usize..]);
        out
    }

    fn place(&self, at: u32) -> String {
        let line = self.lines.partition_point(|l| *l <= at);
        format!("{}:{line}:{}", self.file, at - self.lines[line - 1] + 1)
    }

    fn children(&mut self, list: &[JSXChild<'_>]) {
        for c in list {
            match c {
                JSXChild::Text(t) => {
                    let made = jsx_text(self.text(t.span.start, t.span.end));
                    let new = if made.is_empty() {
                        String::new()
                    } else {
                        format!(",{}", quote(&made))
                    };
                    self.swap(t.span.start, t.span.end, &new);
                }
                JSXChild::Element(e) => {
                    self.insert(e.span.start, ",");
                    self.visit_jsx_element(e);
                }
                JSXChild::Fragment(f) => {
                    self.insert(f.span.start, ",");
                    self.visit_jsx_fragment(f);
                }
                JSXChild::ExpressionContainer(e) => match e.expression.as_expression() {
                    None => self.swap(e.span.start, e.span.end, ""),
                    Some(x) => {
                        self.swap(e.span.start, e.span.start + 1, ",(");
                        self.visit_expression(x);
                        self.swap(e.span.end - 1, e.span.end, ")");
                    }
                },
                JSXChild::Spread(s) => {
                    let x = s.expression.span();
                    self.swap(s.span.start, x.start, ",...(");
                    self.visit_expression(&s.expression);
                    self.swap(x.end, s.span.end, ")");
                }
            }
        }
    }

    fn imports(&mut self, s: &Statement<'_>, resolve: &mut Resolve) -> Result<(), Fail> {
        match s {
            Statement::ImportDeclaration(i) => {
                if i.import_kind.is_type() {
                    self.blank(i.span.start, i.span.end);
                    return Ok(());
                }
                self.import(i, resolve)
            }
            Statement::ExportFromDeclaration(e) => {
                if e.export_kind.is_type() {
                    self.blank(e.span.start, e.span.end);
                    return Ok(());
                }
                match resolve(&e.source.value.display().to_string())? {
                    Target::Cjs(u) => {
                        self.count += 1;
                        let n = self.count;
                        let (mut take, mut give) = (String::new(), String::new());
                        for (k, x) in e.specifiers.iter().enumerate() {
                            let from = self.text(x.local.span().start, x.local.span().end);
                            let to = self.text(x.exported.span().start, x.exported.span().end);
                            let _ = write!(take, "{from}:__nxe{n}_{k},");
                            let _ = write!(give, "__nxe{n}_{k} as {to},");
                        }
                        self.swap(
                            e.span.start,
                            e.span.end,
                            &format!(
                                "import __nxi{n} from {};const {{{take}}}=__nxi{n};export {{{give}}};",
                                quote(&u)
                            ),
                        );
                    }
                    t => {
                        self.put(e.source.span, quote(t.url()));
                        self.drop_type_exports(&e.specifiers);
                    }
                }
                Ok(())
            }
            Statement::ExportNamedDeclaration(e) => {
                if e.export_kind.is_type() {
                    self.blank(e.span.start, e.span.end);
                } else {
                    self.drop_type_exports(&e.specifiers);
                }
                Ok(())
            }
            Statement::ExportAllDeclaration(e) => {
                if e.export_kind.is_type() {
                    self.blank(e.span.start, e.span.end);
                    return Ok(());
                }
                match resolve(&e.source.value.display().to_string())? {
                    Target::Cjs(_) => Err(Fail::new(
                        "SYNTAX_NOT_SUPPORTED",
                        format!(
                            "export * from {}: iske naam pehle se pata nahi chalte",
                            e.source.value.display()
                        ),
                    )),
                    t => {
                        self.put(e.source.span, quote(t.url()));
                        Ok(())
                    }
                }
            }
            _ => Ok(()),
        }
    }

    fn drop_type_exports(&mut self, list: &[ExportSpecifier<'_>]) {
        for x in list.iter().filter(|x| x.export_kind.is_type()) {
            let after = &self.src[x.span.end as usize..];
            let comma = after.len() - after.trim_start().len();
            let more = u32::from(after.trim_start().starts_with(','));
            let end = x.span.end + if more == 1 { comma as u32 + 1 } else { 0 };
            self.blank(x.span.start, end);
        }
    }

    fn import(&mut self, i: &ImportDeclaration<'_>, resolve: &mut Resolve) -> Result<(), Fail> {
        let (mut default, mut star, mut named) = (None, None, Vec::new());
        let list: &[_] = i.specifiers.as_ref().map_or(&[], |l| l.as_slice());
        for s in list {
            let local = s.local().name.as_str();
            // TypeScript lets a type be imported like a value: what is never
            // used as a value is not there at run time.
            if self.typescript && !self.used.contains(local) {
                continue;
            }
            match s {
                ImportDeclarationSpecifier::ImportSpecifier(x) if x.import_kind.is_type() => {}
                ImportDeclarationSpecifier::ImportSpecifier(x) => {
                    let from = x.imported.span();
                    named.push((self.text(from.start, from.end), local));
                }
                ImportDeclarationSpecifier::ImportDefaultSpecifier(_) => default = Some(local),
                ImportDeclarationSpecifier::ImportNamespaceSpecifier(_) => star = Some(local),
            }
        }
        let empty = default.is_none() && star.is_none() && named.is_empty();
        if !list.is_empty() && empty && self.typescript {
            self.blank(i.span.start, i.span.end);
            return Ok(());
        }
        let target = resolve(&i.source.value.display().to_string())?;
        let url = quote(target.url());
        if let Target::Cjs(_) = target {
            self.count += 1;
            let m = format!("__nxi{}", self.count);
            let mut new = format!("import {m} from {url};");
            if let Some(d) = default {
                self.interop = true;
                let _ = write!(new, "const {d}=__nxD({m});");
            }
            if let Some(s) = star {
                let _ = write!(new, "const {s}={m};");
            }
            if !named.is_empty() {
                new.push_str("const {");
                for (from, local) in &named {
                    let _ = write!(new, "{from}:{local},");
                }
                let _ = write!(new, "}}={m};");
            }
            self.swap(i.span.start, i.span.end, &new);
        } else {
            let mut what = Vec::new();
            what.extend(default.map(str::to_string));
            what.extend(star.map(|s| format!("* as {s}")));
            if !named.is_empty() {
                let n: Vec<_> = named.iter().map(|(f, l)| format!("{f} as {l}")).collect();
                what.push(format!("{{{}}}", n.join(",")));
            }
            let what = what.join(",");
            let from = if what.is_empty() { "" } else { " from " };
            self.swap(
                i.span.start,
                i.span.end,
                &format!("import {what}{from}{url};"),
            );
        }
        Ok(())
    }
}

/// `process.env.NODE_ENV === "production"` and its opposites.
fn mode_test(e: &Expression<'_>) -> Option<bool> {
    let Expression::BinaryExpression(b) = e.without_parentheses() else {
        return None;
    };
    let word = |e: &Expression<'_>| match e {
        Expression::StringLiteral(s) => Some(s.value.display().to_string()),
        _ => None,
    };
    let mode =
        |e: &Expression<'_>| matches!(e, Expression::StaticMemberExpression(m) if is_mode(m));
    let other = if mode(&b.left) {
        word(&b.right)?
    } else if mode(&b.right) {
        word(&b.left)?
    } else {
        return None;
    };
    match b.operator.as_str() {
        "===" | "==" => Some(other == "development"),
        "!==" | "!=" => Some(other != "development"),
        _ => None,
    }
}

fn is_mode(m: &StaticMemberExpression<'_>) -> bool {
    m.property.name == "NODE_ENV"
        && matches!(&m.object, Expression::StaticMemberExpression(e)
            if e.property.name == "env" && e.object.is_specific_id("process"))
}

impl<'a> Visit<'a> for Work<'_> {
    fn visit_if_statement(&mut self, it: &IfStatement<'a>) {
        match mode_test(&it.test) {
            Some(yes) => {
                self.visit_expression(&it.test);
                if yes {
                    self.visit_statement(&it.consequent);
                } else if let Some(s) = &it.alternate {
                    self.visit_statement(s);
                }
            }
            None => walk::walk_if_statement(self, it),
        }
    }
    fn visit_static_member_expression(&mut self, it: &StaticMemberExpression<'a>) {
        if is_mode(it) {
            self.swap(it.span.start, it.span.end, "\"development\"");
        } else {
            walk::walk_static_member_expression(self, it);
        }
    }
    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if self.package && it.callee.is_specific_id("require") {
            if let Some(Argument::StringLiteral(s)) = it.arguments.first() {
                self.requires.push(s.value.display().to_string());
            }
        }
        walk::walk_call_expression(self, it);
    }
    fn visit_import_expression(&mut self, it: &ImportExpression<'a>) {
        match &it.source {
            Expression::StringLiteral(s) => self.lazy.push((
                Span::new(s.span.start, it.span.end - 1),
                s.value.display().to_string(),
            )),
            _ => walk::walk_import_expression(self, it),
        }
    }
    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        if self.typescript {
            self.used.insert(it.name.to_string());
        }
    }

    fn visit_jsx_element(&mut self, it: &JSXElement<'a>) {
        self.jsx = true;
        let o = &it.opening_element;
        let name = o.name.span();
        let word = self.text(name.start, name.end);
        let host = matches!(
            o.name,
            JSXElementName::Identifier(_) | JSXElementName::NamespacedName(_)
        );
        let mut open = String::from("__nxE(");
        open.push_str(&if host { quote(word) } else { word.to_string() });
        open.push_str(",{");
        if host && self.mark {
            let _ = write!(open, "\"data-nx\":{},", quote(&self.place(it.span.start)));
        }
        self.visit_jsx_element_name(&o.name);
        self.swap(o.span.start, name.end, &open);
        let mut end = name.end;
        if let Some(t) = &o.type_arguments {
            self.blank(t.span.start, t.span.end);
            end = t.span.end;
        }
        for a in &o.attributes {
            match a {
                JSXAttributeItem::SpreadAttribute(s) => {
                    let x = s.argument.span();
                    self.swap(s.span.start, x.start, "...(");
                    self.visit_expression(&s.argument);
                    self.swap(x.end, s.span.end, "),");
                }
                JSXAttributeItem::Attribute(at) => {
                    let n = at.name.span();
                    let key = quote(self.text(n.start, n.end));
                    let Some(v) = &at.value else {
                        self.swap(n.start, n.end, &format!("{key}:true,"));
                        end = at.span.end;
                        continue;
                    };
                    let vs = v.span();
                    self.swap(n.start, vs.start, &format!("{key}:"));
                    match v {
                        JSXAttributeValue::StringLiteral(_) => {
                            let raw = entities(self.text(vs.start + 1, vs.end - 1));
                            self.swap(vs.start, vs.end, &quote(&raw));
                        }
                        JSXAttributeValue::ExpressionContainer(c) => {
                            self.swap(vs.start, vs.start + 1, "(");
                            self.visit_jsx_expression(&c.expression);
                            self.swap(vs.end - 1, vs.end, ")");
                        }
                        JSXAttributeValue::Element(e) => self.visit_jsx_element(e),
                        JSXAttributeValue::Fragment(f) => self.visit_jsx_fragment(f),
                    }
                    self.insert(vs.end, ",");
                }
            }
            end = a.span().end;
        }
        // A comment may stand before the `>`: it goes with it.
        self.swap(end, o.span.end, "}");
        self.children(&it.children);
        match &it.closing_element {
            Some(c) => self.swap(c.span.start, c.span.end, ")"),
            None => self.insert(it.span.end, ")"),
        }
    }
    fn visit_jsx_fragment(&mut self, it: &JSXFragment<'a>) {
        self.jsx = true;
        let (o, c) = (it.opening_fragment.span, it.closing_fragment.span);
        self.swap(o.start, o.end, "__nxE(__nxF,null");
        self.children(&it.children);
        self.swap(c.start, c.end, ")");
    }

    // ---- types

    fn visit_ts_type_annotation(&mut self, it: &TSTypeAnnotation<'a>) {
        self.blank(it.span.start, it.span.end);
    }
    fn visit_ts_type_parameter_instantiation(&mut self, it: &TSTypeParameterInstantiation<'a>) {
        self.blank(it.span.start, it.span.end);
    }
    fn visit_ts_type_parameter_declaration(&mut self, it: &TSTypeParameterDeclaration<'a>) {
        self.blank(it.span.start, it.span.end);
    }
    fn visit_ts_this_parameter(&mut self, it: &TSThisParameter<'a>) {
        let after = &self.src[it.span.end as usize..];
        let comma = after.trim_start().starts_with(',');
        let skip = (after.len() - after.trim_start().len()) as u32 + 1;
        self.blank(it.span.start, it.span.end + if comma { skip } else { 0 });
    }
    fn visit_ts_as_expression(&mut self, it: &TSAsExpression<'a>) {
        self.visit_expression(&it.expression);
        self.blank(it.expression.span().end, it.span.end);
    }
    fn visit_ts_satisfies_expression(&mut self, it: &TSSatisfiesExpression<'a>) {
        self.visit_expression(&it.expression);
        self.blank(it.expression.span().end, it.span.end);
    }
    fn visit_ts_non_null_expression(&mut self, it: &TSNonNullExpression<'a>) {
        self.visit_expression(&it.expression);
        self.blank(it.expression.span().end, it.span.end);
    }
    fn visit_ts_type_assertion(&mut self, it: &TSTypeAssertion<'a>) {
        self.blank(it.span.start, it.expression.span().start);
        self.visit_expression(&it.expression);
    }
    fn visit_declaration(&mut self, it: &Declaration<'a>) {
        if is_type_only(it) {
            return self.blank(it.span().start, it.span().end);
        }
        match it {
            Declaration::TSEnumDeclaration(e) => self.refuse(e.span, "enum"),
            Declaration::TSImportEqualsDeclaration(e) => self.refuse(e.span, "import = "),
            Declaration::FunctionDeclaration(_)
            | Declaration::ClassDeclaration(_)
            | Declaration::VariableDeclaration(_) => walk::walk_declaration(self, it),
            d if self
                .text(d.span().start, d.span().end)
                .starts_with("declare") =>
            {
                self.blank(d.span().start, d.span().end);
            }
            d => self.refuse(d.span(), "namespace"),
        }
    }
    fn visit_statement(&mut self, it: &Statement<'a>) {
        match it.as_declaration() {
            Some(d) => self.visit_declaration(d),
            None => walk::walk_statement(self, it),
        }
    }
    fn visit_export_declaration(&mut self, it: &ExportDeclaration<'a>) {
        if is_type_only(&it.declaration) {
            self.blank(it.span.start, it.span.end);
        } else {
            self.visit_declaration(&it.declaration);
        }
    }
    fn visit_export_default_declaration(&mut self, it: &ExportDefaultDeclaration<'a>) {
        match &it.declaration {
            ExportDefaultDeclarationKind::TSInterfaceDeclaration(_) => {
                self.blank(it.span.start, it.span.end);
            }
            ExportDefaultDeclarationKind::FunctionDeclaration(f) if f.body.is_none() => {
                self.blank(it.span.start, it.span.end);
            }
            _ => walk::walk_export_default_declaration(self, it),
        }
    }
    fn visit_import_declaration(&mut self, _: &ImportDeclaration<'a>) {}
    fn visit_export_from_declaration(&mut self, _: &ExportFromDeclaration<'a>) {}
    fn visit_export_named_declaration(&mut self, it: &ExportNamedDeclaration<'a>) {
        if self.typescript && !it.export_kind.is_type() {
            for x in it.specifiers.iter().filter(|x| !x.export_kind.is_type()) {
                let s = x.local.span();
                self.used.insert(self.text(s.start, s.end).to_string());
            }
        }
    }
    fn visit_formal_parameter(&mut self, it: &FormalParameter<'a>) {
        if it.accessibility.is_some() || it.readonly {
            return self.refuse(it.span, "constructor mein private ya public property");
        }
        if it.optional {
            let from = it.pattern.span().end;
            let to = it
                .type_annotation
                .as_ref()
                .map_or(it.span.end, |t| t.span.start);
            self.drop_char(from, to.max(from), '?');
        }
        walk::walk_formal_parameter(self, it);
    }
    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if it.definite {
            self.drop_char(it.id.span().end, it.span.end, '!');
        }
        walk::walk_variable_declarator(self, it);
    }
    fn visit_class(&mut self, it: &Class<'a>) {
        if !it.decorators.is_empty() {
            return self.refuse(it.span, "decorator");
        }
        if it.r#abstract {
            self.drop_words(it.span.start, it.body.span.start, &["abstract"]);
        }
        if let (Some(first), Some(last)) = (it.implements.first(), it.implements.last()) {
            let word = self
                .text(it.span.start, first.span.start)
                .rfind("implements");
            if let Some(i) = word {
                self.blank(it.span.start + i as u32, last.span.end);
            }
        }
        walk::walk_class(self, it);
    }
    fn visit_ts_class_implements(&mut self, _: &TSClassImplements<'a>) {}
    fn visit_property_definition(&mut self, it: &PropertyDefinition<'a>) {
        if it.declare || it.r#type == PropertyDefinitionType::TSAbstractPropertyDefinition {
            return self.blank(it.span.start, it.span.end);
        }
        let key = it.key.span();
        self.drop_words(
            it.span.start,
            key.start,
            &["private", "protected", "public", "readonly", "override"],
        );
        if it.optional || it.definite {
            let c = if it.optional { '?' } else { '!' };
            self.drop_char(key.end, it.span.end, c);
        }
        walk::walk_property_definition(self, it);
    }
    fn visit_method_definition(&mut self, it: &MethodDefinition<'a>) {
        if it.value.body.is_none() {
            return self.blank(it.span.start, it.span.end);
        }
        let key = it.key.span();
        self.drop_words(
            it.span.start,
            key.start,
            &["private", "protected", "public", "override"],
        );
        if it.optional {
            self.drop_char(key.end, it.value.span.end, '?');
        }
        walk::walk_method_definition(self, it);
    }
    fn visit_ts_index_signature(&mut self, it: &TSIndexSignature<'a>) {
        self.blank(it.span.start, it.span.end);
    }
}
