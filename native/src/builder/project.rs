//! The person's project: which files may be read, which may be changed, and
//! where an import leads. Nothing is followed out of the project's folder,
//! and hidden files such as `.env` are never read.

use super::compile::Target;
use super::{io_fail, Fail};
use serde_json::Value;
use std::path::{Path, PathBuf};

const MAX_SOURCE: u64 = 20 * 1024 * 1024;
const TRY: [&str; 6] = ["tsx", "ts", "jsx", "js", "mjs", "json"];

pub struct Project {
    root: PathBuf,
}

fn missing(what: &str) -> Fail {
    Fail::new("FILE_NOT_FOUND", format!("{what} project mein nahi mila"))
}

fn ext(file: &str) -> &str {
    let name = file.rsplit('/').next().unwrap_or("");
    name.rsplit_once('.').map_or("", |x| x.1)
}

/// `a/./b/../c` to `a/c`; None when it climbs out.
fn tidy(path: &str) -> Option<String> {
    let mut out: Vec<&str> = Vec::new();
    for p in path.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                out.pop()?;
            }
            p => out.push(p),
        }
    }
    Some(out.join("/"))
}

impl Project {
    pub fn open(dir: &Path) -> Result<Self, Fail> {
        let root = dir
            .canonicalize()
            .map_err(|_| Fail::new("PROJECT_NOT_FOUND", "Yeh folder nahi mila"))?;
        let p = Self { root };
        if p.read("index.html").is_err() {
            return Err(Fail::new(
                "PROJECT_NOT_SUPPORTED",
                "Folder mein index.html nahi hai. Abhi sirf Vite jaisa React project chalta hai",
            ));
        }
        Ok(p)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The real path of a project file, or a refusal.
    pub fn path(&self, file: &str) -> Result<PathBuf, Fail> {
        let clean = tidy(file).filter(|c| c == file && !c.is_empty());
        let clean = clean.ok_or_else(|| missing(file))?;
        let hidden = clean.split('/').any(|p| p.starts_with('.') && p != ".pnpm");
        if hidden || clean.contains(['\\', '\0']) {
            return Err(missing(file));
        }
        let full = self.root.join(&clean);
        let real = full.canonicalize().map_err(|_| missing(file))?;
        let inside = real.strip_prefix(&self.root).map_err(|_| missing(file))?;
        let hidden = inside
            .components()
            .any(|c| c.as_os_str().to_string_lossy().starts_with('.') && c.as_os_str() != ".pnpm");
        let meta = real.metadata().map_err(|_| missing(file))?;
        if hidden || !meta.is_file() {
            return Err(missing(file));
        }
        if meta.len() > MAX_SOURCE {
            return Err(Fail::new("FILE_TOO_BIG", format!("{file} bahut badi hai")));
        }
        Ok(real)
    }

    pub fn bytes(&self, file: &str) -> Result<Vec<u8>, Fail> {
        std::fs::read(self.path(file)?).map_err(io_fail)
    }

    pub fn read(&self, file: &str) -> Result<String, Fail> {
        String::from_utf8(self.bytes(file)?)
            .map_err(|_| Fail::new("FILE_NOT_TEXT", format!("{file} text file nahi hai")))
    }

    /// Source the person or their agent may change: the project's own code.
    pub fn editable(&self, file: &str) -> Result<PathBuf, Fail> {
        let known = ["jsx", "tsx", "js", "ts", "css"].contains(&ext(file));
        if !file.starts_with("src/") || !known {
            return Err(Fail::new(
                "FILE_NOT_EDITABLE",
                "Sirf project ke src folder ki jsx, tsx, js, ts aur css files badal sakti hain",
            ));
        }
        let real = self.path(file)?;
        // A link inside the project would put the change somewhere else.
        if real != self.root.join(file) {
            return Err(Fail::new("FILE_NOT_EDITABLE", "Yeh file ek link hai"));
        }
        Ok(real)
    }

    /// The project's own source files, for the agent to choose from.
    pub fn sources(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut open = vec![self.root.join("src")];
        while let Some(dir) = open.pop() {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let Ok(kind) = e.file_type() else { continue };
                if kind.is_dir() && out.len() < 2_000 {
                    open.push(e.path());
                } else if let Ok(rel) = e.path().strip_prefix(&self.root) {
                    let rel = rel.to_string_lossy().into_owned();
                    if self.editable(&rel).is_ok() {
                        out.push(rel);
                    }
                }
            }
        }
        out.sort();
        out
    }

    fn is_file(&self, rel: &str) -> bool {
        self.root.join(rel).is_file()
    }
    fn inside(&self, real: &Path) -> Option<String> {
        let r = real.canonicalize().ok()?;
        Some(r.strip_prefix(&self.root).ok()?.to_str()?.to_string())
    }

    fn as_file(&self, rel: &str) -> Option<String> {
        if self.is_file(rel) {
            return Some(rel.into());
        }
        let with = |base: &str| {
            TRY.iter()
                .map(|e| format!("{base}.{e}"))
                .find(|f| self.is_file(f))
        };
        with(rel).or_else(|| with(&format!("{rel}/index")))
    }

    fn package_json(&self, dir: &str) -> Option<Value> {
        serde_json::from_slice(&std::fs::read(self.root.join(dir).join("package.json")).ok()?).ok()
    }

    /// Is this package file written for Node's `require`?
    pub fn commonjs(&self, file: &str) -> bool {
        if !file.contains("node_modules/") {
            return false;
        }
        match ext(file) {
            "cjs" => return true,
            "mjs" => return false,
            _ => {}
        }
        let mut dir = file;
        while let Some((up, _)) = dir.rsplit_once('/') {
            dir = up;
            if let Some(p) = self.package_json(dir) {
                if p["type"] == "module" {
                    return false;
                }
                break;
            }
            if dir.ends_with("node_modules") {
                break;
            }
        }
        // Many packages ship modules in plain `.js`; only the text tells.
        self.read(file)
            .is_ok_and(|s| !super::compile::is_module(&s))
    }

    /// Where `spec`, written in `from`, leads.
    pub fn resolve(&self, spec: &str, from: &str, require: bool) -> Result<Target, Fail> {
        let not = || missing(&format!("Import \"{spec}\""));
        let plain = spec.split('?').next().unwrap_or(spec);
        let dir = from.rsplit_once('/').map_or("", |d| d.0);
        let rel = if plain.starts_with("./") || plain.starts_with("../") || plain == "." {
            self.as_file(&tidy(&format!("{dir}/{plain}")).ok_or_else(not)?)
        } else if let Some(p) = plain.strip_prefix('/') {
            self.as_file(&tidy(p).ok_or_else(not)?)
                .or_else(|| self.is_file(&format!("public/{p}")).then(|| p.to_string()))
        } else if let Some(p) = plain.strip_prefix("@/") {
            self.as_file(&tidy(&format!("src/{p}")).ok_or_else(not)?)
        } else {
            self.package(plain, dir, require)
        }
        .ok_or_else(not)?;
        // Packages may be links (pnpm): the real place decides what they see.
        let rel = if rel.contains("node_modules/") {
            self.inside(&self.root.join(&rel)).ok_or_else(not)?
        } else {
            rel
        };
        let url = format!("/{}", encode(&rel));
        Ok(match ext(&rel) {
            "tsx" | "ts" | "jsx" | "mjs" | "js" | "cjs" => {
                if self.commonjs(&rel) {
                    Target::Cjs(url)
                } else {
                    Target::Esm(url)
                }
            }
            "json" => Target::Esm(format!("{url}?nx-json")),
            "css" if !rel.ends_with(".module.css") => Target::Css(format!("{url}?nx-css")),
            "css" | "scss" | "sass" | "less" | "vue" | "svelte" => {
                return Err(Fail::new(
                    "IMPORT_NOT_SUPPORTED",
                    format!("{spec}: is tarah ki file abhi nahi chalti"),
                ))
            }
            _ => Target::Asset(format!("{url}?nx-asset")),
        })
    }

    fn package(&self, spec: &str, from: &str, require: bool) -> Option<String> {
        let cut = if spec.starts_with('@') {
            spec.match_indices('/').nth(1).map(|x| x.0)
        } else {
            spec.find('/')
        };
        let (name, sub) = cut.map_or((spec, ""), |i| (&spec[..i], &spec[i + 1..]));
        if name.is_empty() || name.contains("..") || sub.split('/').any(|p| p == "..") {
            return None;
        }
        let mut dir = Some(from);
        while let Some(d) = dir {
            let base = tidy(&format!("{d}/node_modules/{name}"))?;
            if self.root.join(&base).is_dir() {
                return self.in_package(&base, sub, require);
            }
            dir = match d.rsplit_once('/') {
                Some((up, _)) => Some(up),
                None if d.is_empty() => None,
                None => Some(""),
            };
        }
        None
    }

    fn in_package(&self, base: &str, sub: &str, require: bool) -> Option<String> {
        let info = self.package_json(base).unwrap_or(Value::Null);
        let join = |p: &str| tidy(&format!("{base}/{p}"));
        if !info["exports"].is_null() {
            let key = if sub.is_empty() {
                ".".into()
            } else {
                format!("./{sub}")
            };
            let to = exported(&info["exports"], &key, require)?;
            return Some(join(&to)?).filter(|f| self.is_file(f));
        }
        if !sub.is_empty() {
            return self.as_file(&join(sub)?);
        }
        let fields: &[&str] = if require {
            &["main"]
        } else {
            &["module", "main"]
        };
        fields
            .iter()
            .filter_map(|f| self.as_file(&join(info[*f].as_str()?)?))
            .next()
            .or_else(|| self.as_file(&join("index")?))
    }
}

/// The `exports` field of a package. Conditions are tried in a fixed order,
/// since the order in which the package wrote them is not kept by the parser.
fn exported(v: &Value, key: &str, require: bool) -> Option<String> {
    let whole = match v {
        Value::Object(m) => !m.keys().any(|k| k.starts_with('.')),
        _ => true,
    };
    if whole {
        return (key == ".").then(|| pick(v, require)).flatten();
    }
    let m = v.as_object()?;
    if let Some(x) = m.get(key) {
        return pick(x, require);
    }
    // `./icons/*`: the longest start wins.
    m.iter()
        .filter_map(|(k, x)| {
            let (a, b) = k.split_once('*')?;
            let mid = key.strip_prefix(a)?.strip_suffix(b)?;
            Some((a.len(), pick(x, require)?.replace('*', mid)))
        })
        .max_by_key(|x| x.0)
        .map(|x| x.1)
}

fn pick(v: &Value, require: bool) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => a.iter().find_map(|x| pick(x, require)),
        Value::Object(m) => {
            let how = if require { "require" } else { "import" };
            ["browser", "development", "module", how, "default"]
                .iter()
                .filter(|c| !(require && **c == "module"))
                .find_map(|c| pick(m.get(*c)?, require))
        }
        _ => None,
    }
}

pub fn encode(path: &str) -> String {
    let mut out = String::new();
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~@+".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
