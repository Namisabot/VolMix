// Adapted from infrasonic (https://github.com/FionaPreroll/infrasonic, crates/visualizer/src/playlist.rs,
// GPL-3.0-only there) with its author's permission. New here: presets built into the program, folders that hold
// `.milk` files directly, and ZIP archives found in a folder.
//! The presets the visualizer reads, and their textures.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lactea::{Image, TextureProvider};

use crate::archive::Archive;

/// Presets built into the program: path below `presets/` and the file's bytes.
pub type Builtin = &'static [(&'static str, &'static [u8])];

/// Where presets come from. Later sources win when two hold a preset or a texture of the same name: the built-in
/// presets first, then the large collection, then the user's own folders in their order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sources {
    pub builtin: Builtin,
    /// The large collection: a ZIP archive, read where it lies.
    pub collection: Option<PathBuf>,
    /// Folders of the user: `.milk` files in them (or in their `presets/` folder), subfolders too, textures in
    /// their `textures/` folder, and ZIP archives laid out the same way.
    pub folders: Vec<PathBuf>,
}

/// The presets of all sources. A preset is known by its path below its source, such as `Fractal/Name.milk`.
#[derive(Debug, Clone, Default)]
pub struct Collections {
    roots: Vec<Root>,
    /// Preset ids and where they are, sorted by id.
    presets: Vec<(String, Location)>,
}

#[derive(Debug, Clone)]
enum Root {
    Builtin(Builtin),
    Dir(PathBuf),
    Archive(Arc<Archive>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Location {
    /// Entry `.1` of the built-in presets `roots[.0]`.
    Builtin(usize, usize),
    File(PathBuf),
    /// Entry `.1` of the archive `roots[.0]`.
    Entry(usize, usize),
}

/// Presets all sources together may hold: the large collection has about 9,000.
const MAX_PRESETS: usize = 50_000;
/// Directory levels searched below a folder (the collection uses two levels of categories).
const MAX_DEPTH: usize = 4;
/// Largest preset file read; the largest of the Cream of the Crop collection has 120 KB.
pub(crate) const MAX_PRESET_BYTES: u64 = 1 << 20;
/// ZIP archives read from one folder, and the largest of them.
const MAX_ARCHIVES: usize = 16;
const MAX_ARCHIVE_BYTES: u64 = 128 << 20;
/// Bytes one texture decode may allocate (textures up to 4096 x 4096).
pub(crate) const TEXTURE_BYTES: u64 = 64 << 20;

/// The folder of `dir` that holds its presets: `presets/` where there is one, else `dir` itself.
fn presets_of(dir: &Path) -> PathBuf {
    let inner = dir.join("presets");
    if inner.is_dir() { inner } else { dir.to_path_buf() }
}

/// The ZIP archives lying in `dir` itself, in the order of their names.
fn archives_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("zip")))
        .filter(|p| p.metadata().is_ok_and(|m| m.len() <= MAX_ARCHIVE_BYTES))
        .collect();
    found.sort();
    found.truncate(MAX_ARCHIVES);
    found
}

impl Collections {
    /// The presets of `sources`, found now; folders and archives that cannot be read are skipped.
    pub fn new(sources: &Sources) -> Self {
        let mut roots = Vec::new();
        if !sources.builtin.is_empty() {
            roots.push(Root::Builtin(sources.builtin));
        }
        let open = |path: &Path, roots: &mut Vec<Root>| match Archive::open_file(path) {
            Ok(a) => roots.push(Root::Archive(Arc::new(a))),
            Err(e) => log::warn!("visualizer: cannot read the preset archive {}: {e}", path.display()),
        };
        if let Some(path) = &sources.collection {
            open(path, &mut roots);
        }
        for dir in &sources.folders {
            roots.push(Root::Dir(dir.clone()));
            for path in archives_in(dir) {
                open(&path, &mut roots);
            }
        }
        Self::of_roots(roots)
    }

    fn of_roots(roots: Vec<Root>) -> Self {
        let mut presets = Vec::new();
        for (i, root) in roots.iter().enumerate().rev() {
            match root {
                Root::Builtin(table) => {
                    presets.extend(table.iter().enumerate().map(|(entry, (id, _))| ((*id).to_owned(), Location::Builtin(i, entry))));
                }
                Root::Dir(dir) => find_presets(&presets_of(dir), "", 0, &mut presets),
                Root::Archive(a) => {
                    for (entry, name) in a.names().enumerate() {
                        if let Some(id) = archive_preset_id(name) {
                            presets.push((id.to_owned(), Location::Entry(i, entry)));
                        }
                    }
                }
            }
            if presets.len() >= MAX_PRESETS {
                break;
            }
        }
        // stable: of two with the same id, the one of the later source stays
        presets.sort_by(|a, b| a.0.cmp(&b.0));
        presets.dedup_by(|a, b| a.0 == b.0);
        presets.truncate(MAX_PRESETS);
        Self { roots, presets }
    }

    /// Ids of the presets, sorted.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.presets.iter().map(|(id, _)| id.as_str())
    }

    pub fn len(&self) -> usize {
        self.presets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.presets.is_empty()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.find(id).is_some()
    }

    fn find(&self, id: &str) -> Option<&Location> {
        let i = self.presets.binary_search_by(|(p, _)| p.as_str().cmp(id)).ok()?;
        Some(&self.presets[i].1)
    }

    /// The text of preset `id`.
    pub fn read(&self, id: &str) -> Result<Vec<u8>, String> {
        match self.find(id).ok_or("no such preset")? {
            Location::Builtin(root, entry) => match &self.roots[*root] {
                Root::Builtin(table) => Ok(table[*entry].1.to_vec()),
                _ => Err("no such preset".into()),
            },
            Location::File(path) => read_preset(path),
            Location::Entry(root, entry) => match &self.roots[*root] {
                Root::Archive(a) => a.read(*entry, MAX_PRESET_BYTES),
                _ => Err("no such preset".into()),
            },
        }
    }

    /// The textures of the sources, for the engine; none decodes to more than `limit` bytes.
    pub fn textures(&self, limit: u64) -> Box<dyn TextureProvider> {
        let dirs: Vec<PathBuf> = self
            .roots
            .iter()
            .rev()
            .filter_map(|r| match r {
                Root::Dir(d) => Some(d.join("textures")).filter(|d| d.is_dir()),
                _ => None,
            })
            .collect();
        let mut files = Vec::new();
        for root in self.roots.iter().rev() {
            if let Root::Archive(a) = root {
                for (entry, name) in a.names().enumerate() {
                    if let Some(key) = texture_key(name) {
                        files.push((key, Arc::clone(a), entry));
                    }
                }
            }
        }
        let mut pool: Vec<String> = files.iter().map(|f| f.0.clone()).collect();
        let dirs = lactea_host::DirTextures::new(&dirs).with_decode_limit(limit);
        pool.extend(dirs.random_pool());
        pool.sort();
        Box::new(Textures { files, dirs, pool, limit })
    }
}

/// How many presets `folder` adds by itself (with the ZIP archives in it), for the settings.
pub fn count_in(folder: &Path) -> usize {
    Collections::new(&Sources { builtin: &[], collection: None, folders: vec![folder.to_path_buf()] }).len()
}

/// How many presets the archive at `path` holds; an error if it cannot be read as a ZIP archive.
pub fn count_in_archive(path: &Path) -> Result<usize, String> {
    let archive = Archive::open_file(path)?;
    Ok(archive.names().filter(|n| archive_preset_id(n).is_some()).count())
}

/// Textures of archives by name, before those of directories.
struct Textures {
    /// (lowercase name without extension, archive, entry), the later source first.
    files: Vec<(String, Arc<Archive>, usize)>,
    dirs: lactea_host::DirTextures,
    pool: Vec<String>,
    limit: u64,
}

impl TextureProvider for Textures {
    fn load(&mut self, name: &str) -> Option<Image> {
        let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
        let key = texture_key(base).unwrap_or_else(|| base.to_ascii_lowercase());
        self.files
            .iter()
            .filter(|(n, _, _)| *n == key)
            .find_map(|(_, a, entry)| {
                let bytes = a.read(*entry, self.limit).ok()?;
                lactea_host::decode_image_with_limit(&bytes, self.limit).ok()
            })
            .or_else(|| self.dirs.load(name))
    }

    fn random_pool(&self) -> Vec<String> {
        self.pool.clone()
    }
}

/// The id of an archive entry that is a preset: its path less a leading `presets/`.
fn archive_preset_id(name: &str) -> Option<&str> {
    let id = name.strip_prefix("presets/").unwrap_or(name);
    let ok = id.rsplit_once('.').is_some_and(|(_, x)| x.eq_ignore_ascii_case("milk"))
        && id.split('/').count() <= MAX_DEPTH + 1
        && !id.split('/').any(|p| p.is_empty() || p == "." || p == "..");
    ok.then_some(id)
}

/// The name presets know an archive's texture by: the file name, lowercase, without its extension.
fn texture_key(name: &str) -> Option<String> {
    let base = name.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
    let (stem, ext) = base.rsplit_once('.')?;
    lactea_host::TEXTURE_EXTENSIONS.contains(&ext).then(|| stem.to_owned()).filter(|s| !s.is_empty())
}

/// Add the presets in `dir` to `out`, with ids that start with `prefix`.
fn find_presets(dir: &Path, prefix: &str, depth: usize, out: &mut Vec<(String, Location)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        if out.len() >= MAX_PRESETS {
            return;
        }
        // no symlinks: they could lead out of the folder, or around in circles
        let Ok(kind) = e.file_type() else { continue };
        let path = e.path();
        let id = format!("{prefix}{}", e.file_name().to_string_lossy());
        if kind.is_dir() && depth < MAX_DEPTH {
            find_presets(&path, &format!("{id}/"), depth + 1, out);
        } else if kind.is_file()
            && path.extension().is_some_and(|x| x.eq_ignore_ascii_case("milk"))
            && e.metadata().is_ok_and(|m| m.len() <= MAX_PRESET_BYTES)
        {
            out.push((id, Location::File(path)));
        }
    }
}

fn read_preset(path: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_PRESET_BYTES + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_PRESET_BYTES {
        return Err("preset file too large".into());
    }
    Ok(bytes)
}

/// The name of preset `id`: its file name without `.milk`.
pub fn preset_name(id: &str) -> &str {
    let base = id.rsplit('/').next().unwrap_or(id);
    match base.len().checked_sub(5) {
        Some(n) if base.is_char_boundary(n) && base[n..].eq_ignore_ascii_case(".milk") => &base[..n],
        _ => base,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::write as zip;
    use crate::testing::TempDir;

    fn touch(p: &Path, bytes: usize) {
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        std::fs::write(p, vec![b'x'; bytes]).expect("write");
    }

    fn folders(dirs: &[&Path]) -> Sources {
        Sources { builtin: &[], collection: None, folders: dirs.iter().map(|d| d.to_path_buf()).collect() }
    }

    #[test]
    fn finds_presets_in_category_folders_of_every_folder() {
        let a = TempDir::new("col-a");
        let b = TempDir::new("col-b");
        touch(&a.path().join("presets/one.milk"), 10);
        touch(&a.path().join("presets/Fractal/two.MILK"), 10);
        touch(&a.path().join("presets/Dancer/three.milk"), 10);
        touch(&a.path().join("presets/notes.txt"), 10);
        touch(&a.path().join("outside.milk"), 10);
        // without a presets folder, the folder itself holds them
        touch(&b.path().join("Dancer/three.milk"), 20);
        touch(&b.path().join("huge.milk"), MAX_PRESET_BYTES as usize + 1);
        touch(&b.path().join("1/2/3/4/deep.milk"), 5);
        touch(&b.path().join("1/2/3/4/5/deeper.milk"), 5);
        let c = Collections::new(&folders(&[a.path(), b.path(), Path::new("/nonexistent")]));
        let ids: Vec<&str> = c.ids().collect();
        assert_eq!(ids, ["1/2/3/4/deep.milk", "Dancer/three.milk", "Fractal/two.MILK", "one.milk"]);
        assert_eq!(c.len(), 4);
        // the later folder wins
        assert_eq!(c.read("Dancer/three.milk").expect("read").len(), 20);
        assert!(!c.contains("Dancer/four.milk"));
        assert!(c.read("Dancer/four.milk").is_err());
        assert_eq!(count_in(a.path()), 3);
        assert_eq!(count_in(Path::new("/nonexistent")), 0);
        assert!(Collections::default().is_empty());
    }

    #[test]
    fn names_of_presets() {
        assert_eq!(preset_name("Dancer/three.milk"), "three");
        assert_eq!(preset_name("loose.MILK"), "loose");
        assert_eq!(preset_name("no extension"), "no extension");
        assert_eq!(preset_name("ä.milk"), "ä");
        assert_eq!(preset_name("milk"), "milk");
    }

    #[test]
    fn built_in_presets_come_first_and_are_overridden_by_later_sources() {
        static TABLE: Builtin = &[("Dancer/one.milk", b"built in"), ("Sparkle/two.milk", b"[preset00]\n")];
        let dir = TempDir::new("col-own");
        touch(&dir.path().join("Dancer/one.milk"), 3);
        let only = Collections::new(&Sources { builtin: TABLE, ..Sources::default() });
        assert_eq!(only.ids().collect::<Vec<_>>(), ["Dancer/one.milk", "Sparkle/two.milk"]);
        assert_eq!(only.read("Dancer/one.milk").expect("read"), b"built in");
        let both = Collections::new(&Sources { builtin: TABLE, collection: None, folders: vec![dir.path().into()] });
        assert_eq!(both.len(), 2);
        assert_eq!(both.read("Dancer/one.milk").expect("read"), b"xxx");
        assert_eq!(both.read("Sparkle/two.milk").expect("read"), b"[preset00]\n");
    }

    #[test]
    fn archives_hold_presets_with_or_without_the_presets_folder() {
        let dir = TempDir::new("col-zip");
        let bundle = dir.path().join("lactea-presets-1.zip");
        std::fs::write(
            &bundle,
            zip(&[
                ("NOTICE.md", b"notes"),
                ("presets/", b""),
                ("presets/Dancer/one.milk", b"[preset00]\n"),
                ("presets/Dancer/two.milk", b"[preset00]\nzoom=1\n"),
                ("textures/Clouds.JPG", b"not decoded here"),
            ]),
        )
        .expect("bundle");
        let own = TempDir::new("col-zip-own");
        std::fs::write(own.path().join("b.zip"), zip(&[("Dancer/two.milk", b"mine"), ("loose.milk", b"loose"), ("../evil.milk", b"no")])).expect("own");
        std::fs::write(own.path().join("a.ZIP"), zip(&[("loose.milk", b"earlier")])).expect("own");
        std::fs::write(own.path().join("broken.zip"), b"this is no archive").expect("broken");
        touch(&own.path().join("textures/Stars.png"), 4);
        let c = Collections::new(&Sources { builtin: &[], collection: Some(bundle.clone()), folders: vec![own.path().into()] });
        let ids: Vec<&str> = c.ids().collect();
        assert_eq!(ids, ["Dancer/one.milk", "Dancer/two.milk", "loose.milk"]);
        assert_eq!(c.read("Dancer/two.milk").expect("read"), b"mine");
        assert_eq!(c.read("loose.milk").expect("read"), b"loose", "archives in the order of their names");
        assert_eq!(c.read("Dancer/one.milk").expect("read"), b"[preset00]\n");
        assert_eq!(c.textures(1 << 20).random_pool(), ["clouds", "stars"]);
        assert!(c.textures(1 << 20).load("clouds").is_none(), "not an image");
        assert_eq!(count_in_archive(&bundle), Ok(2));
        assert_eq!(count_in(own.path()), 2);
        assert!(count_in_archive(&own.path().join("broken.zip")).is_err());
        // a collection that is gone is skipped
        let c = Collections::new(&Sources { builtin: &[], collection: Some(dir.path().join("none.zip")), folders: vec![] });
        assert!(c.is_empty());
    }
}
