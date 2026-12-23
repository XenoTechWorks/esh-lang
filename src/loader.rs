//! Finds modules: Java-style packages map `a.b` to directory `a/b/`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::ast::{ImportKind, Module};
use crate::error::{CompileError, EshError};
use crate::lexer::{lex, Token};
use crate::parser::parse_module;

pub struct Loader {
    extra_roots: Vec<PathBuf>,
    roots: Vec<PathBuf>,
    library_root: PathBuf,
    pub modules: Vec<Rc<Module>>,
    files: HashMap<PathBuf, ()>,
    packages: HashSet<String>,
    active: Vec<PathBuf>,
}

fn resolve(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir().map(|d| d.join(path)).unwrap_or_else(|_| path.to_path_buf())
        }
    })
}

pub fn read_source(path: &Path) -> Result<String, EshError> {
    fs::read_to_string(path).map_err(|error| EshError::Other(format!("cannot read {}: {}", path.display(), error)))
}

impl Loader {
    pub fn new(roots: &[PathBuf], library_root: PathBuf) -> Loader {
        Loader {
            extra_roots: roots.to_vec(),
            roots: roots.to_vec(),
            library_root,
            modules: Vec::new(),
            files: HashMap::new(),
            packages: HashSet::new(),
            active: Vec::new(),
        }
    }

    fn parse(&self, source: &str, path: Option<&Path>) -> Result<Module, EshError> {
        let name: Option<Rc<str>> = path.map(|p| Rc::from(p.to_string_lossy().as_ref()));
        let mut module = parse_module(lex(source, name)?)?;
        module.path = path.map(|p| p.to_path_buf());
        Ok(module)
    }

    fn parse_file(&self, path: &Path) -> Result<Module, EshError> {
        let source = read_source(path)?;
        self.parse(&source, Some(path))
    }

    pub fn load_root(&mut self, path: &Path) -> Result<Rc<Module>, EshError> {
        let path = resolve(path);
        let module = self.parse_file(&path)?;
        let parts: Vec<String> =
            if module.package.is_empty() { Vec::new() } else { module.package.split('.').map(String::from).collect() };
        let mut source_root = path.parent().unwrap().to_path_buf();
        let parents: Vec<&Path> = path.ancestors().skip(1).collect();
        if !parts.is_empty()
            && parents.len() > parts.len()
            && (0..parts.len()).all(|i| parents[i].file_name().map(|n| n.to_string_lossy() == parts[parts.len() - 1 - i]).unwrap_or(false))
        {
            source_root = parents[parts.len()].to_path_buf();
        }
        self.roots = std::iter::once(source_root).chain(self.extra_roots.iter().cloned()).collect();
        let package = module.package.clone();
        let package_token = module.package_token.clone();
        let module = self.add(module, Some(path))?;
        if !parts.is_empty() {
            self.load_package(&package, &package_token.unwrap())?;
        }
        Ok(module)
    }

    /// Load another file of the same program (after `load_root`), with its
    /// package and imports. Files already loaded are skipped.
    pub fn load_also(&mut self, path: &Path) -> Result<(), EshError> {
        let path = resolve(path);
        if self.files.contains_key(&path) {
            return Ok(());
        }
        let module = self.parse_file(&path)?;
        let package = module.package.clone();
        let package_token = module.package_token.clone();
        self.add(module, Some(path))?;
        if let Some(token) = package_token {
            self.load_package(&package, &token)?;
        }
        Ok(())
    }

    pub fn load_source(&mut self, source: &str) -> Result<Rc<Module>, EshError> {
        let module = self.parse(source, None)?;
        self.add(module, None)
    }

    fn add(&mut self, module: Module, path: Option<PathBuf>) -> Result<Rc<Module>, EshError> {
        if let Some(path) = &path {
            self.files.insert(path.clone(), ());
            self.active.push(path.clone());
        }
        for (kind, token, target) in &module.imports {
            if *kind == ImportKind::File {
                let path = match &path {
                    Some(path) => path,
                    None => return Err(CompileError::new(token.clone(), "file imports require compiling from a file").into()),
                };
                let imported = resolve(&path.parent().unwrap().join(target));
                if imported.extension().map(|e| e != "esh").unwrap_or(true) {
                    return Err(EshError::Other(format!("import must name an .esh file: {}", target)));
                }
                if self.active.contains(&imported) {
                    let mut names: Vec<String> =
                        self.active.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
                    names.push(imported.file_name().unwrap().to_string_lossy().into_owned());
                    return Err(EshError::Other(format!("import cycle: {}", names.join(" -> "))));
                }
                if !self.files.contains_key(&imported) {
                    let parsed = self.parse_file(&imported)?;
                    self.add(parsed, Some(imported))?;
                }
                continue;
            }
            let package = if *kind == ImportKind::Wildcard {
                target.clone()
            } else {
                target.rsplit_once('.').map(|(p, _)| p.to_string()).unwrap_or_default()
            };
            if package.is_empty() {
                return Err(CompileError::new(
                    token.clone(),
                    format!("import {} must name a package member, like package.Name", target),
                )
                .into());
            }
            self.load_package(&package, token)?;
        }
        // Imported modules come first so their diagnostics are reported first.
        let module = Rc::new(module);
        self.modules.push(module.clone());
        if path.is_some() {
            self.active.pop();
        }
        Ok(module)
    }

    fn load_package(&mut self, package: &str, token: &Token) -> Result<(), EshError> {
        if self.packages.contains(package) {
            return Ok(());
        }
        self.packages.insert(package.to_string());
        let mut roots = self.roots.clone();
        // Only `std` packages come from the bundled library.
        if package.split('.').next() == Some("std") {
            roots.push(self.library_root.clone());
        }
        let mut files: Vec<PathBuf> = Vec::new();
        for root in &roots {
            let directory = package.split('.').fold(root.clone(), |dir, part| dir.join(part));
            if directory.is_dir() {
                let mut found: Vec<PathBuf> = fs::read_dir(&directory)
                    .map(|entries| {
                        entries
                            .filter_map(|e| e.ok().map(|e| e.path()))
                            .filter(|p| p.is_file() && p.extension().map(|e| e == "esh").unwrap_or(false))
                            .collect()
                    })
                    .unwrap_or_default();
                found.sort();
                if !found.is_empty() {
                    files = found;
                    break;
                }
            }
        }
        if files.is_empty() {
            return Err(CompileError::new(token.clone(), format!("unknown package {}", crate::compiler::repr(package))).into());
        }
        for file in files {
            let file = resolve(&file);
            if self.files.contains_key(&file) {
                continue;
            }
            let module = self.parse_file(&file)?;
            if module.package != package {
                let where_ = module
                    .package_token
                    .clone()
                    .unwrap_or_else(|| Token::new("eof", "", 1, 1, Some(Rc::from(file.to_string_lossy().as_ref()))));
                let declared = if module.package.is_empty() { "(none)".to_string() } else { module.package.clone() };
                return Err(CompileError::new(
                    where_,
                    format!(
                        "{} is in package directory {} but declares package {}",
                        file.file_name().unwrap().to_string_lossy(),
                        package,
                        crate::compiler::repr(&declared)
                    ),
                )
                .into());
            }
            self.add(module, Some(file))?;
        }
        Ok(())
    }
}
