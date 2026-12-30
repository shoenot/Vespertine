use std::collections::{
    BTreeMap,
    BTreeSet,
};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{
    Path,
    PathBuf,
};

use serde::Deserialize;
use vconfig::manifest::parse_manifest;
use vconfig::programs::{
    bundle_path,
    parse_program,
    driver_path,
};
use vconfig::drivers::parse_driver;
use vconfig::services::parse_definition;

use super::{
    flatten_links,
    host_err,
    walk,
};
use crate::manifest::{
    PackageInfo,
    validate,
};
use crate::{
    Error,
    Result,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    pub package: PackageInfo,

    #[serde(default)]
    pub build: Build,

    bundle: Option<Bundle>,

    #[serde(default, rename = "file")]
    files: Vec<Mapping>,

    #[serde(default, rename = "tree")]
    trees: Vec<Mapping>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Build {
    #[serde(default)]
    pub depends: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bundle {
    #[serde(default)]
    kind: BundleKind,
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum BundleKind {
    #[default]
    App,
    System,
    Driver,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mapping {
    from: String,
    to: String,
}

pub fn read_recipe(path: &Path) -> Result<Recipe> {
    let text = fs::read_to_string(path).map_err(|e| host_err(path, e))?;
    let recipe: Recipe = toml::from_str(&text).map_err(|e| Error::Invalid(format!("{}: {e}", path.display())))?;

    validate(&recipe.package)?;
    Ok(recipe)
}

fn relative(value: &str) -> Result<&Path> {
    if value.split('/').any(|s| matches!(s, "" | "." | "..") || s.contains('\0')) {
        return Err(Error::Invalid(format!("invalid relative path {value:?}")));
    }

    Ok(Path::new(value))
}

impl Mapping {
    fn paths(&self, artifacts: &Path) -> Result<(PathBuf, &Path)> {
        let dest = self.to.strip_prefix('/').ok_or_else(|| Error::Invalid(format!("expected a guest-absolute path: {}", self.to)))?;

        Ok((artifacts.join(relative(&self.from)?), relative(dest)?))
    }
}

struct Placement {
    source: Option<PathBuf>, // None for a directory
    origin: String,
}

#[derive(Default)]
struct Layout(BTreeMap<PathBuf, Placement>);

impl Layout {
    fn add(&mut self, dest: &Path, source: Option<&Path>, origin: &str) -> Result<()> {
        if dest.as_os_str().is_empty() {
            return Ok(());
        }

        if let Some(old) = self.0.get(dest) {
            if old.source.is_none() && source.is_none() {
                return Ok(());
            }

            return Err(Error::Conflict(format!("/{} claimed by {} and {origin}", dest.display(), old.origin,)));
        }

        if let Some(parent) = dest.parent() {
            self.add(parent, None, origin)?;
        }

        self.0.insert(dest.into(), Placement { source: source.map(Path::to_path_buf), origin: origin.into() });
        Ok(())
    }

    fn write(self, root: &Path) -> Result<()> {
        let mut copied = BTreeMap::<(u64, u64), PathBuf>::new();

        for (relative, placement) in self.0 {
            let dest = root.join(relative);
            let Some(source) = placement.source else {
                fs::create_dir(&dest).map_err(|e| host_err(&dest, e))?;
                continue;
            };

            let meta = fs::symlink_metadata(&source).map_err(|e| host_err(&source, e))?;
            if !meta.is_file() {
                return Err(Error::Invalid(format!("{}: expected a regular file", source.display(),)));
            }

            let key = (meta.dev(), meta.ino());
            if let Some(first) = copied.get(&key) {
                fs::hard_link(first, &dest).map_err(|e| host_err(&dest, e))?;
            } else {
                fs::copy(&source, &dest).map_err(|e| host_err(&source, e))?;
                copied.insert(key, dest);
            }
        }

        Ok(())
    }

    fn add_tree(&mut self, dest: &Path, source: &Path, origin: &str) -> Result<()> {
        self.add(dest, None, origin)?;
        for path in walk(source)? {
            let relative = path.strip_prefix(source).expect("walk stays below source");
            let meta = fs::symlink_metadata(&path).map_err(|e| host_err(&path, e))?;
            self.add(&dest.join(relative), (!meta.is_dir()).then_some(&path), origin)?;
        }
        Ok(())
    }
}

impl Recipe {
    pub fn assemble(&self, source_dir: &Path, artifacts: &Path, root: &Path) -> Result<()> {
        flatten_links(artifacts).map_err(Error::Invalid)?;
        let mut layout = Layout::default();

        if let Some(Bundle { kind }) = self.bundle {
            let manifest = source_dir.join("manifest.toml");
            let text = fs::read_to_string(&manifest).map_err(|e| host_err(&manifest, e))?;
            let description = manifest.display().to_string();
            let app = parse_manifest(&text, &description)?;

            let bundle = match kind {
                BundleKind::App => PathBuf::from("Programs").join(format!("{}.app", self.package.name)),
                BundleKind::System => {
                    parse_program(&text, &description)?;
                    PathBuf::from(&bundle_path(&self.package.name)[1..])
                },
                BundleKind::Driver => {
                    parse_program(&text, &description)?;
                    PathBuf::from(&driver_path(&self.package.name)[1..])
                },
            };
            layout.add(&bundle.join("manifest.toml"), Some(&manifest), "[bundle]")?;

            let binaries: BTreeSet<_> = app.entrypoints.values().map(|entry| &entry.binary).collect();

            for binary in binaries {
                let path = Path::new("bin").join(binary);
                layout.add(&bundle.join(&path), Some(&artifacts.join(path)), "[bundle]")?;
            }

            let service = source_dir.join("service.toml");
            if kind == BundleKind::System && service.is_file() {
                let text = fs::read_to_string(&service).map_err(|e| host_err(&service, e))?;
                parse_definition(&text, &service.display().to_string())?;
                layout.add(&bundle.join("service.toml"), Some(&service), "[bundle]")?;
            }
            if kind == BundleKind::Driver {
                let driver = source_dir.join("driver.toml");
                let text = fs::read_to_string(&driver).map_err(|e| host_err(&driver, e))?;
                parse_driver(&text, &driver.display().to_string())?;
                layout.add(&bundle.join("driver.toml"), Some(&driver), "[bundle]")?;
            }

            let data = source_dir.join("data");
            if data.is_dir() {
                layout.add_tree(&bundle.join("data"), &data, "[bundle]")?;
            }
        }

        for (i, mapping) in self.files.iter().enumerate() {
            let (source, dest) = mapping.paths(artifacts)?;
            let origin = format!("file[{}] ({})", i + 1, mapping.from);
            layout.add(dest, Some(&source), &origin)?;
        }

        for (i, mapping) in self.trees.iter().enumerate() {
            let (source, dest) = mapping.paths(artifacts)?;
            let origin = format!("tree[{}] ({})", i + 1, mapping.from);
            layout.add_tree(dest, &source, &origin)?;
        }

        layout.write(root)
    }
}
