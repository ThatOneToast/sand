//! Loading a package, its modules, and its locked libraries.
//!
//! Module files follow Rust's layout. A root file or a `mod.sand` file owns
//! its directory, so `mod combat;` there loads `combat.sand` or
//! `combat/mod.sand` next to it. Any other file `combat.sand` owns the
//! directory `combat/`, so `mod hits;` inside it loads `combat/hits.sand`.

use crate::ast::{DataKind, DataValue, Expr, Item, ItemKind, SourceFile, Span};
use crate::diagnostic::Diagnostic;
use crate::parser;
use crate::source::{FileId, FileProvider, LineIndex};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

/// The conventional root file name a package directory is discovered by.
pub const ROOT_FILE: &str = "pack.sand";

const MAX_STRUCTURE_BYTES: usize = 8 * 1024 * 1024;
const DEPENDENCY_MANIFEST: &str = "sand.dependencies.json";
/// The offline lockfile written next to the host pack.
pub const DEPENDENCY_LOCK: &str = "sand.dependencies.lock";
/// Entry file for a reusable local library.
pub const LIBRARY_ROOT: &str = "lib.sand";
const MAX_DEPENDENCIES: usize = 128;
const GIT_CACHE: &str = ".sand-git";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DependencyManifest {
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Dependency {
    name: String,
    path: Option<PathBuf>,
    git: Option<String>,
    rev: Option<String>,
}

/// The immutable Git revision required for one cached library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitLibrary {
    /// Repository URL used by explicit dependency acquisition.
    pub git: String,
    /// Full commit object ID. Branch names and tags are never resolved.
    pub rev: String,
}

impl GitLibrary {
    fn valid(&self) -> bool {
        (self.git.starts_with("https://") || self.git.starts_with("file:///"))
            && !self
                .git
                .contains(|character: char| character.is_control() || character.is_whitespace())
            && matches!(self.rev.len(), 40 | 64)
            && self.rev.bytes().all(|byte| byte.is_ascii_hexdigit())
    }

    fn cache_entry(&self, directory: &Path) -> PathBuf {
        let mut hash = Sha256::new();
        hash.update(self.git.as_bytes());
        hash.update([0]);
        hash.update(self.rev.as_bytes());
        directory.join(format!("{:x}", hash.finalize()))
    }
}

fn git_cache(root: &Path) -> PathBuf {
    root.ancestors()
        .find(|ancestor| ancestor.file_name().is_some_and(|name| name == GIT_CACHE))
        .map_or_else(|| root.with_file_name(GIT_CACHE), Path::to_path_buf)
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DependencyLock {
    version: u32,
    imports: BTreeMap<String, String>,
    libraries: BTreeMap<String, LockedLibrary>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LockedLibrary {
    imports: BTreeMap<String, String>,
    files: BTreeMap<String, String>,
    assets: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    git: Option<GitLibrary>,
}

/// One parsed source file.
#[derive(Debug, Clone)]
pub struct SourceData {
    /// Path the file was loaded from.
    pub path: PathBuf,
    /// Source text.
    pub text: String,
    /// Position index for the text.
    pub lines: LineIndex,
    /// Parsed syntax tree.
    pub ast: SourceFile,
}

/// Index of a module within a [`Package`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModuleId(pub usize);

/// One module: the root file, a module file, or an inline `mod name { }`.
#[derive(Debug, Clone)]
pub struct ModuleData {
    /// Module name; empty for the root module.
    pub name: String,
    /// Enclosing module.
    pub parent: Option<ModuleId>,
    /// Names from the root, excluding the root itself.
    pub path: Vec<String>,
    /// File holding the module's items.
    pub file: FileId,
    /// Region of `file` the module covers.
    pub span: Span,
    /// Location of the declaring `mod` item's name.
    pub decl: Option<(FileId, Span)>,
    /// Items declared directly in the module.
    pub items: Vec<Item>,
    /// Child modules by name.
    pub children: BTreeMap<String, ModuleId>,
    pub(crate) crate_root: ModuleId,
    pub(crate) dependencies: BTreeMap<String, ModuleId>,
}

impl ModuleData {
    /// `crate::a::b` style display path.
    pub fn display_path(&self) -> String {
        std::iter::once("crate")
            .chain(self.path.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join("::")
    }
}

/// A loaded, parsed package before semantic analysis.
#[derive(Debug, Clone)]
pub struct Package {
    /// Root file path.
    pub root: PathBuf,
    /// Every loaded file; `FileId(0)` is the root.
    pub files: Vec<SourceData>,
    /// Every module; `ModuleId(0)` is the root.
    pub modules: Vec<ModuleData>,
    /// Syntax and module-loading diagnostics.
    pub diagnostics: Vec<Diagnostic>,
    pub(crate) library_preview: bool,
    pub(crate) structure_assets: BTreeMap<String, Result<Vec<u8>, String>>,
    git_libraries: BTreeMap<ModuleId, GitLibrary>,
    missing_git: BTreeMap<PathBuf, GitLibrary>,
}

impl Package {
    /// Git revisions absent from the offline cache, keyed by their destination.
    ///
    /// Hosts may explicitly acquire these revisions and repeat package loading.
    /// Loading and language analysis never fetch from the network.
    pub fn missing_git_libraries(&self) -> &BTreeMap<PathBuf, GitLibrary> {
        &self.missing_git
    }

    /// Local Git checkouts used by the resolved package and their declared sources.
    ///
    /// The offline loader checks source and asset hashes from the lockfile.
    /// Hosts can also verify checkout revisions before creating a new lockfile.
    pub fn cached_git_libraries(&self) -> impl Iterator<Item = (&Path, &GitLibrary)> {
        self.git_libraries.iter().map(|(&module, library)| {
            let entry = &self.files[self.module(module).file.0].path;
            (entry.parent().expect("library directory"), library)
        })
    }

    /// Files owned by the pack itself. Dependencies are read-only to the formatter.
    pub fn owned_files(&self) -> impl Iterator<Item = &SourceData> {
        let files = self
            .modules
            .iter()
            .filter(|module| module.crate_root == ModuleId(0))
            .map(|module| module.file.0)
            .collect::<BTreeSet<_>>();
        files.into_iter().map(|index| &self.files[index])
    }

    /// Serialize the current dependency graph and its content hashes.
    /// Build this snapshot from a package loaded via [load_for_lock].
    pub fn dependency_lock(&self) -> String {
        serde_json::to_string_pretty(&self.lock_snapshot()).expect("lockfile serialization") + "\n"
    }

    fn lock_snapshot(&self) -> DependencyLock {
        let imports = |module: &ModuleData| {
            module
                .dependencies
                .iter()
                .map(|(alias, target)| (alias.clone(), self.module(*target).path.join("/")))
                .collect()
        };
        let hash = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
        let libraries = self
            .modules
            .iter()
            .enumerate()
            .filter_map(|(index, root)| {
                let id = ModuleId(index);
                if index == 0 || root.crate_root != id {
                    return None;
                }
                let key = root.path.join("/");
                let directory = self.files[root.file.0]
                    .path
                    .parent()
                    .expect("library directory");
                let files = self
                    .modules
                    .iter()
                    .filter(|module| module.crate_root == id)
                    .map(|module| &self.files[module.file.0])
                    .map(|file| {
                        let path = file
                            .path
                            .strip_prefix(directory)
                            .expect("source below library root");
                        (
                            path.components()
                                .map(|component| component.as_os_str().to_string_lossy())
                                .collect::<Vec<_>>()
                                .join("/"),
                            hash(file.text.as_bytes()),
                        )
                    })
                    .collect();
                let asset_prefix = self.asset_key(id, "");
                let assets = self
                    .structure_assets
                    .iter()
                    .filter_map(|(path, bytes)| {
                        let path = path.strip_prefix(&asset_prefix)?;
                        Some((path.to_owned(), hash(bytes.as_ref().ok()?)))
                    })
                    .collect();
                Some((
                    key,
                    LockedLibrary {
                        imports: imports(root),
                        files,
                        assets,
                        git: self.git_libraries.get(&id).cloned(),
                    },
                ))
            })
            .collect();
        DependencyLock {
            version: 1,
            imports: imports(&self.modules[0]),
            libraries,
        }
    }

    /// Find a loaded file by path.
    pub fn file_id(&self, path: &Path) -> Option<FileId> {
        self.files
            .iter()
            .position(|file| file.path == path)
            .map(FileId)
    }

    /// The innermost module covering `offset` in `file`.
    pub fn module_at(&self, file: FileId, offset: usize) -> Option<ModuleId> {
        self.modules
            .iter()
            .enumerate()
            .filter(|(_, module)| module.file == file && module.span.contains(offset))
            .min_by_key(|(_, module)| module.span.end - module.span.start)
            .map(|(index, _)| ModuleId(index))
    }

    /// Module data by id.
    pub fn module(&self, id: ModuleId) -> &ModuleData {
        &self.modules[id.0]
    }

    pub(crate) fn asset_key(&self, module: ModuleId, source: &str) -> String {
        let root = self.module(self.module(module).crate_root);
        if root.path.is_empty() {
            source.to_owned()
        } else {
            format!("__sand_dependencies/{}/{source}", root.path.join("."))
        }
    }
}

/// Find the package root for a source file: the nearest ancestor directory
/// containing [`ROOT_FILE`], or the file itself when there is none.
pub fn find_root(file: &Path, files: &dyn FileProvider) -> PathBuf {
    for dir in file.ancestors().skip(1) {
        let candidate = dir.join(ROOT_FILE);
        if candidate == file || files.read(&candidate).is_some() {
            return candidate;
        }
    }
    file.to_path_buf()
}

/// Load and parse the package rooted at `root`.
pub fn load(root: &Path, files: &dyn FileProvider) -> Package {
    let mut package = load_for_lock(root, files);
    let lock_path = root.with_file_name(DEPENDENCY_LOCK);
    if let Some(text) = files.read(&lock_path) {
        let message = match serde_json::from_str::<DependencyLock>(&text) {
            Ok(lock) if lock == package.lock_snapshot() => None,
            Ok(_) => Some(
                "dependency contents changed; run `sand lang lock` to pin the current libraries"
                    .to_owned(),
            ),
            Err(error) => Some(format!("invalid {}: {error}", lock_path.display())),
        };
        if let Some(message) = message {
            package.diagnostics.push(Diagnostic::error(
                "dependency",
                FileId(0),
                Span::default(),
                message,
            ));
        }
    } else if !package.git_libraries.is_empty() && !root.starts_with(git_cache(root)) {
        package.diagnostics.push(Diagnostic::error(
            "dependency",
            FileId(0),
            Span::default(),
            "Git libraries require sand.dependencies.lock; run `sand lang lock`",
        ));
    }
    package
}

/// Load the package and its local libraries while allowing the lockfile to change.
pub fn load_for_lock(root: &Path, files: &dyn FileProvider) -> Package {
    let mut loader = Loader {
        provider: files,
        remaining_asset_bytes: MAX_STRUCTURE_BYTES,
        active_roots: BTreeSet::new(),
        library_roots: BTreeMap::new(),
        package: Package {
            root: root.to_path_buf(),
            files: Vec::new(),
            modules: Vec::new(),
            diagnostics: Vec::new(),
            library_preview: false,
            structure_assets: BTreeMap::new(),
            git_libraries: BTreeMap::new(),
            missing_git: BTreeMap::new(),
        },
    };
    let text = files.read(root).unwrap_or_default();
    let file = loader.add_file(root.to_path_buf(), text);
    if loader.package.files[0].text.is_empty() && files.read(root).is_none() {
        loader.package.diagnostics.push(Diagnostic::error(
            "io",
            file,
            Span::default(),
            format!("cannot read package root {}", root.display()),
        ));
    }
    let source = &loader.package.files[file.0];
    let items = source.ast.items.clone();
    let span = Span::new(0, source.text.len());
    let dir = root.parent().map(Path::to_path_buf).unwrap_or_default();
    let main = loader.add_module(
        String::new(),
        None,
        Vec::new(),
        file,
        span,
        None,
        items,
        dir,
    );
    loader.load_dependencies(main);
    loader.package
}

struct Loader<'a> {
    provider: &'a dyn FileProvider,
    active_roots: BTreeSet<PathBuf>,
    library_roots: BTreeMap<PathBuf, ModuleId>,
    remaining_asset_bytes: usize,
    package: Package,
}

impl Loader<'_> {
    fn dependency_error(&mut self, file: FileId, message: String) {
        self.package.diagnostics.push(Diagnostic::error(
            "dependency",
            file,
            Span::default(),
            message,
        ));
    }

    fn load_dependencies(&mut self, root: ModuleId) {
        let module = self.package.module(root);
        let file = module.file;
        let dir = self.package.files[file.0]
            .path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let manifest_path = dir.join(DEPENDENCY_MANIFEST);
        let Some(text) = self.provider.read(&manifest_path) else {
            return;
        };
        let manifest: DependencyManifest = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(error) => {
                self.dependency_error(
                    file,
                    format!("invalid {}: {error}", manifest_path.display()),
                );
                return;
            }
        };
        let mut dependencies = manifest.dependencies;
        dependencies.sort_by(|left, right| left.name.cmp(&right.name));
        let mut seen = BTreeSet::new();
        for Dependency {
            name,
            path,
            git,
            rev,
        } in dependencies
        {
            if matches!(name.as_str(), "crate" | "super" | "self" | "Self")
                || !parser::is_identifier(&name)
                || !seen.insert(name.clone())
                || self
                    .package
                    .module(root)
                    .items
                    .iter()
                    .any(|item| item.name().is_some_and(|item| item.name == name))
            {
                self.dependency_error(
                    file,
                    format!("invalid or conflicting dependency name `{name}`"),
                );
                continue;
            }
            let cache = git_cache(&self.package.root);
            let (path, git) = match (path, git, rev) {
                (Some(path), None, None) if !path.is_absolute() && !path.as_os_str().is_empty() => {
                    let path = dir.join(path).join(LIBRARY_ROOT);
                    if let Ok(within_cache) = dir.strip_prefix(&cache)
                        && let Some(entry) = within_cache.components().next()
                    {
                        let boundary = cache.join(entry.as_os_str());
                        let target = path
                            .canonicalize()
                            .unwrap_or_else(|_| normalize_path(&path));
                        if !target.starts_with(&boundary) {
                            self.dependency_error(
                                file,
                                format!("path dependency `{name}` leaves its Git checkout"),
                            );
                            continue;
                        }
                    }
                    (path, None)
                }
                (None, Some(git), Some(rev)) => {
                    let source = GitLibrary {
                        git,
                        rev: rev.to_ascii_lowercase(),
                    };
                    if !source.valid() {
                        self.dependency_error(file, format!("Git dependency `{name}` needs an HTTPS or file URL and a full hexadecimal commit ID"));
                        continue;
                    }
                    let destination = source.cache_entry(&cache);
                    let path = destination.join(LIBRARY_ROOT);
                    if self.provider.read(&path).is_none() {
                        self.package.missing_git.insert(destination, source);
                        self.dependency_error(file, format!("Git dependency `{name}` is missing from the cache; run `sand lang fetch`"));
                        continue;
                    }
                    (path, Some(source))
                }
                _ => {
                    self.dependency_error(
                        file,
                        format!(
                            "dependency `{name}` needs a relative path or a Git URL and revision"
                        ),
                    );
                    continue;
                }
            };
            let path = path
                .canonicalize()
                .unwrap_or_else(|_| normalize_path(&path));
            if let Some(target) = self.load_library(root, &name, path) {
                if let Some(source) = git {
                    self.package.git_libraries.insert(target, source);
                }
                self.package.modules[root.0]
                    .dependencies
                    .insert(name, target);
            }
        }
    }

    fn load_library(&mut self, root: ModuleId, name: &str, path: PathBuf) -> Option<ModuleId> {
        let file = self.package.module(root).file;
        if self.active_roots.contains(&path) {
            self.dependency_error(file, format!("dependency cycle through `{name}`"));
            return None;
        }
        if let Some(target) = self.library_roots.get(&path) {
            return Some(*target);
        }
        if self.library_roots.len() >= MAX_DEPENDENCIES {
            self.dependency_error(
                file,
                format!("a package supports at most {MAX_DEPENDENCIES} libraries"),
            );
            return None;
        }
        let Some(text) = self.provider.read(&path) else {
            self.dependency_error(
                file,
                format!("cannot read dependency `{name}`: {}", path.display()),
            );
            return None;
        };
        if self.package.file_id(&path).is_some() {
            self.dependency_error(
                file,
                format!("dependency `{name}` is already loaded as a source module"),
            );
            return None;
        }
        let dir = path.parent().expect("library directory").to_path_buf();
        let child_file = self.add_file(path.clone(), text);
        let source = &self.package.files[child_file.0];
        let items = source.ast.items.clone();
        let span = Span::new(0, source.text.len());
        let mut child_path = self.package.module(root).path.clone();
        child_path.push(name.to_owned());
        let target = self.add_module(
            name.to_owned(),
            None,
            child_path,
            child_file,
            span,
            None,
            items,
            dir,
        );
        self.library_roots.insert(path.clone(), target);
        self.active_roots.insert(path.clone());
        self.load_dependencies(target);
        self.active_roots.remove(&path);
        Some(target)
    }

    fn load_structure_asset(&mut self, module: ModuleId, item: &Item) {
        let ItemKind::Data(data) = &item.kind else {
            return;
        };
        if data.kind != DataKind::StructureTemplate {
            return;
        }
        let Some(DataValue::Expr(Expr::Str { value: path, .. })) = data
            .fields
            .iter()
            .find(|field| field.key.name == "source")
            .map(|field| &field.value)
        else {
            return;
        };
        let key = self.package.asset_key(module, path);
        if !path.ends_with(".nbt")
            || Path::new(path).is_absolute()
            || self.package.structure_assets.contains_key(&key)
        {
            return;
        }
        let file = self
            .package
            .module(self.package.module(module).crate_root)
            .file;
        let root = self.package.files[file.0]
            .path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let result = self
            .provider
            .read_binary(root, Path::new(path), self.remaining_asset_bytes)
            .map_err(|error| error.to_string())
            .and_then(|bytes| {
                self.remaining_asset_bytes = self
                    .remaining_asset_bytes
                    .checked_sub(bytes.len())
                    .ok_or_else(|| "structure assets exceed the 8 MiB program limit".to_owned())?;
                Ok(bytes)
            });
        self.package.structure_assets.insert(key, result);
    }

    fn add_file(&mut self, path: PathBuf, text: String) -> FileId {
        let id = FileId(self.package.files.len());
        let (ast, errors) = parser::parse(&text);
        self.package.diagnostics.extend(
            errors
                .into_iter()
                .map(|error| Diagnostic::error("syntax", id, error.span, error.message)),
        );
        self.package.files.push(SourceData {
            lines: LineIndex::new(&text),
            path,
            text,
            ast,
        });
        id
    }

    #[allow(clippy::too_many_arguments)]
    fn add_module(
        &mut self,
        name: String,
        parent: Option<ModuleId>,
        path: Vec<String>,
        file: FileId,
        span: Span,
        decl: Option<(FileId, Span)>,
        items: Vec<Item>,
        child_dir: PathBuf,
    ) -> ModuleId {
        let id = ModuleId(self.package.modules.len());
        self.package.modules.push(ModuleData {
            name,
            parent,
            path: path.clone(),
            file,
            span,
            decl,
            items: items.clone(),
            children: BTreeMap::new(),
            crate_root: parent.map_or(id, |parent| self.package.module(parent).crate_root),
            dependencies: BTreeMap::new(),
        });
        for item in &items {
            self.load_structure_asset(id, item);
            let ItemKind::Mod(module) = &item.kind else {
                continue;
            };
            let child_name = module.name.name.clone();
            if self.package.modules[id.0]
                .children
                .contains_key(&child_name)
            {
                // Reported as a duplicate definition during analysis.
                continue;
            }
            let mut child_path = path.clone();
            child_path.push(child_name.clone());
            let decl = Some((file, module.name.span));
            let child = if let Some(inline) = &module.inline {
                self.add_module(
                    child_name.clone(),
                    Some(id),
                    child_path,
                    file,
                    item.span,
                    decl,
                    inline.clone(),
                    child_dir.join(&child_name),
                )
            } else {
                let flat = child_dir.join(format!("{child_name}.sand"));
                let nested = child_dir.join(&child_name).join("mod.sand");
                let found = [(flat, false), (nested, true)].into_iter().find_map(
                    |(candidate, owns_dir)| {
                        self.provider
                            .read(&candidate)
                            .map(|text| (candidate, text, owns_dir))
                    },
                );
                let Some((candidate, text, _)) = found else {
                    self.package.diagnostics.push(
                        Diagnostic::error(
                            "module",
                            file,
                            module.name.span,
                            format!("file not found for module `{child_name}`"),
                        )
                        .with_help(format!(
                            "create `{child_name}.sand` or `{child_name}/mod.sand` in {}",
                            child_dir.display()
                        )),
                    );
                    continue;
                };
                if let Some(existing) = self.package.file_id(&candidate) {
                    self.package.diagnostics.push(Diagnostic::error(
                        "module",
                        file,
                        module.name.span,
                        format!(
                            "{} is already loaded as another module",
                            self.package.files[existing.0].path.display()
                        ),
                    ));
                    continue;
                }
                let child_file = self.add_file(candidate, text);
                let source = &self.package.files[child_file.0];
                let items = source.ast.items.clone();
                let span = Span::new(0, source.text.len());
                // Both `combat.sand` and `combat/mod.sand` keep children in `combat/`.
                self.add_module(
                    child_name.clone(),
                    Some(id),
                    child_path,
                    child_file,
                    span,
                    decl,
                    items,
                    child_dir.join(&child_name),
                )
            };
            self.package.modules[id.0]
                .children
                .insert(child_name, child);
        }
        id
    }
}

// Remove relative segments for providers without a physical filesystem.
fn normalize_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir
                if matches!(
                    normalized.components().next_back(),
                    Some(Component::Normal(_))
                ) =>
            {
                normalized.pop();
            }
            component => normalized.push(component),
        }
    }
    normalized
}
