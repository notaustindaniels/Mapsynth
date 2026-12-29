// SPDX-License-Identifier: MPL-2.0
//! Which maps make up a material, for one or for a whole folder of them.
use super::json::{self, Json};
use super::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Words in file names that say what a map holds, as scan libraries and labs write them.
const NORMAL: &str = "nor norm nrm nrml normal normals norgl normalgl normalogl normalopengl nordx \
                      normaldx normaldirectx";
const ROUGH: &str = "rgh rough roughness";
const HEIGHT: &str = "hgt height heights heightfield depth depths disp displ displace displacement";
/// Those of a DirectX normal map, whose y points down.
const DIRECTX: &str = "dx directx nordx normaldx normaldirectx";
/// Those of pictures that are no use here. After `rough` they tell that it is only part of the
/// material's name, as in `green_rough_planks_diff`.
const OTHER: &str = "diff diffuse col color basecolor albedo ao occlusion ambientocclusion arm \
                     bump metal metallic metalness spec specular gloss opacity mask";
/// Extensions looked for in a folder. OpenEXR cannot be read, but should not be missed either.
const KINDS: [&str; 16] = [
    "pgm", "ppm", "pnm", "pfm", "raw", "f32", "bin", "csv", "png", "jpg", "jpeg", "tif", "tiff",
    "bmp", "webp", "exr",
];

/// One material to measure.
#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    /// Its name.
    pub name: String,
    /// Width of the patch in metres.
    pub size_m: f64,
    /// Metres to one unit of the height map.
    pub height_scale_m: f64,
    /// Height map.
    pub height: Option<PathBuf>,
    /// OpenGL normal map, or a DirectX one if its name says so (`_nor_dx`, `_NormalDX`).
    pub normal: Option<PathBuf>,
    /// Whether the normal map is sRGB-encoded.
    pub linearize_normal: bool,
    /// Linear roughness map.
    pub rough: Option<PathBuf>,
    /// Size of the maps that are RAW files.
    pub raw_size: read::RawSize,
    /// Maps are halved until no side is longer than this (0: never).
    pub max_dim: usize,
    /// Where the maps came from.
    pub source: String,
    /// License tag, one of [`LICENSES`].
    pub license: String,
    /// What was wrong with its maps before they were read. It ends up in the profile.
    pub warnings: Vec<String>,
}

impl Default for Job {
    fn default() -> Self {
        Job {
            name: "sample".into(),
            size_m: 1.0,
            height_scale_m: 1.0,
            height: None,
            normal: None,
            linearize_normal: false,
            rough: None,
            raw_size: (None, None),
            max_dim: 256,
            source: String::new(),
            license: String::new(),
            warnings: Vec::new(),
        }
    }
}

impl Job {
    /// Read the maps and measure them.
    pub fn run(&self) -> Result<Profile, String> {
        let license = license(&self.license)?;
        let scalar = |path: &Option<PathBuf>, ready: &dyn Fn(Grid<f64>) -> Grid<f64>| match path {
            Some(p) => {
                read::scalar(p, self.raw_size).map(|g| Some(ready(g).fit(self.max_dim, mean4)))
            }
            None => Ok(None),
        };
        // Before the first halving, or a gap would spread.
        let height = scalar(&self.height, &|g| filled(g.map(|v| v * self.height_scale_m)))?;
        let (mut normal, mut notes, mut warnings) = (None, Vec::new(), self.warnings.clone());
        if let Some(p) = &self.normal {
            let n = read::normals(p, self.raw_size, self.linearize_normal)?;
            notes = n.notes;
            warnings.extend(n.warning);
            normal = Some(n.map.fit(self.max_dim, mean4_normal));
        }
        let rough = scalar(&self.rough, &|g| g)?;

        let measured =
            measure(&self.name, self.size_m, height.as_ref(), normal.as_ref(), rough.as_ref())
                .map_err(|e| format!("{}: {e}", self.name))?;
        Ok(Profile {
            source: self.source.clone(),
            license: license.into(),
            notes: notes.into_iter().chain(measured.notes).collect(),
            warnings,
            ..measured
        })
    }
}

/// The materials in a manifest, or in a folder: those its `manifest.json` lists, else all whose
/// maps can be told by their names. `base` fills in what they do not say.
pub fn jobs(path: &Path, base: &Job) -> Result<Vec<Job>, String> {
    let base = Job { height: None, normal: None, rough: None, ..base.clone() };
    let list = if path.is_dir() { path.join("manifest.json") } else { path.to_path_buf() };
    let jobs = if list.is_file() {
        manifest(&list, &base).map_err(|e| format!("{}: {e}", list.display()))?
    } else if path.is_dir() {
        // Folders further down are passed over if they cannot be read. Not this one.
        std::fs::read_dir(path).map_err(|e| format!("{}: {e}", path.display()))?;
        discover(path, &base)
    } else {
        return Err(format!("Batch path does not exist: {}", path.display()));
    };
    if jobs.is_empty() {
        return Err(format!(
            "No distillable material maps found in {}: names such as rock_height.png, \
             rock_normal.png and rock_rough.png say what a map holds",
            path.display()
        ));
    }
    let mut files = BTreeMap::new();
    for job in &jobs {
        let (name, file) = (&job.name, safe_name(&job.name));
        // Many disks do not tell capitals from small letters.
        if let Some(other) = files.insert(file.to_ascii_lowercase(), name) {
            return Err(format!("'{other}' and '{name}' would both be written to {file}.mstat"));
        }
        if job.license.is_empty() {
            return Err(format!("Missing --license for batch entry '{name}'"));
        }
        license(&job.license).map_err(|e| format!("{name}: {e}"))?;
    }
    Ok(jobs)
}

/// Read a manifest: a list of materials, or an object with that list as `entries`. Paths in it
/// start from its own folder.
fn manifest(path: &Path, base: &Job) -> Result<Vec<Job>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut list = json::parse(&text)?;
    if let Json::Object(o) = &mut list
        && let Some(entries) = o.remove("entries")
    {
        list = entries;
    }
    let Json::List(entries) = list else {
        return Err("a manifest is a list, or an object with a list called \"entries\"".into());
    };
    if entries.is_empty() {
        return Err("it lists no materials".into());
    }
    let folder = path.parent().unwrap_or(Path::new(""));
    let mut base = base.clone();
    if base.source.is_empty() {
        base.source = path.file_name().unwrap_or_default().to_string_lossy().into();
    }
    entries
        .iter()
        .enumerate()
        .map(|(i, e)| entry(e, folder, &base).map_err(|e| format!("entry {}: {e}", i + 1)))
        .collect()
}

/// One material of a manifest.
fn entry(entry: &Json, folder: &Path, base: &Job) -> Result<Job, String> {
    let Json::Object(entry) = entry else { return Err("not an object".into()) };
    let get = |key: &str| entry.get(key).filter(|v| **v != Json::Null);
    let text = |key: &str| match get(key) {
        None => Ok(None),
        Some(Json::Text(t)) => Ok(Some(t.clone())),
        Some(_) => Err(format!("\"{key}\" must be text")),
    };
    let number = |key: &str| {
        match get(key) {
            None => Ok(None),
            Some(Json::Number(v)) => Ok(Some(*v)),
            Some(Json::Text(t)) => t.trim().parse().map(Some).map_err(|_| ()),
            Some(_) => Err(()),
        }
        .map_err(|()| format!("\"{key}\" must be a number"))
    };
    let texels = |key: &str| match get(key) {
        None => Ok(None),
        Some(Json::Number(v)) if v.fract() == 0.0 => Ok(Some(*v as i64)),
        Some(_) => Err(format!("\"{key}\" must be a whole number")),
    };
    let map = |key: &str| -> Result<Option<PathBuf>, String> {
        Ok(text(key)?.filter(|p| !p.is_empty()).map(|p| folder.join(p)))
    };
    Ok(Job {
        name: text("name")?.ok_or("\"name\" is missing")?,
        size_m: number("size_m")?.unwrap_or(base.size_m),
        height_scale_m: number("height_scale_m")?.unwrap_or(base.height_scale_m),
        height: map("height")?,
        normal: map("normal")?,
        linearize_normal: match get("linearize_normal") {
            None => base.linearize_normal,
            Some(Json::Bool(b)) => *b,
            Some(_) => return Err("\"linearize_normal\" must be true or false".into()),
        },
        rough: map("rough")?,
        raw_size: (texels("width")?.or(base.raw_size.0), texels("height_px")?.or(base.raw_size.1)),
        max_dim: base.max_dim,
        source: text("source")?.unwrap_or_else(|| base.source.clone()),
        // An entry that names no license on purpose must not get one from the command line.
        license: match entry.contains_key("license") {
            true => text("license")?.filter(|l| !l.is_empty()).ok_or("\"license\" is empty")?,
            false => base.license.clone(),
        },
        warnings: Vec::new(),
    })
}

/// Group the maps under a folder into materials. The maps in a subfolder make one material with
/// its name; the names of loose files say it up to where they say what the map holds.
fn discover(folder: &Path, base: &Job) -> Vec<Job> {
    let mut files = Vec::new();
    walk(folder, &mut files);
    files.sort();
    // Last, so that they only count where there is nothing else.
    files.sort_by_key(|f| exr(f));
    let mut base = base.clone();
    if base.source.is_empty() {
        base.source = format!("local:{}", folder.file_name().unwrap_or_default().to_string_lossy());
    }

    let mut found = BTreeMap::new();
    for file in files {
        let kind = file.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
        let stem = file.file_stem().unwrap_or_default().to_string_lossy();
        // On disks that are not its own macOS keeps a `._rock_height.png` beside `rock_height.png`.
        if !KINDS.contains(&kind.as_str()) || stem.starts_with("._") {
            continue;
        }
        let low = stem.to_ascii_lowercase();
        let [normal, rough, height] = [NORMAL, ROUGH, HEIGHT].map(|kind| last(&low, kind));
        // Beside another word for height, `z` says how high: `S12_height_z10um`.
        let height = height.or_else(|| last(&low, "z"));
        // A normal map may hold more in its alpha, and say so. Of the others the last word counts:
        // the material itself may be called rough.
        let (at, slot): (usize, fn(&mut Job) -> &mut Option<PathBuf>) = match (normal, rough) {
            (Some(at), _) => (at, |job| &mut job.normal),
            (None, Some(at)) if rough > height => {
                let mut rest = words(&low[at + 1..]);
                let part = matches!(rest.next(), Some("rough" | "roughtexture"));
                if part && rest.any(|w| is(w, OTHER)) {
                    continue;
                }
                (at, |job| &mut job.rough)
            }
            _ => match height {
                Some(at) => (at, |job| &mut job.height),
                None => continue,
            },
        };
        let mut parts = file.strip_prefix(folder).unwrap_or(&file).components();
        let name = match (parts.next(), parts.next()) {
            (Some(sub), Some(_)) => sub.as_os_str().to_string_lossy().into_owned(),
            _ => stem[..if at > 0 { at } else { stem.len() }].to_string(),
        };
        let job = found.entry(name).or_insert_with_key(|n| Job { name: n.clone(), ..base.clone() });
        slot(job).get_or_insert(file);
    }

    let mut jobs: Vec<Job> = found.into_values().collect();
    for job in &mut jobs {
        // One that is nothing without them is left to fail, which says why.
        if [&job.height, &job.normal].into_iter().flatten().all(|p| exr(p)) {
            continue;
        }
        for map in [&mut job.height, &mut job.normal, &mut job.rough] {
            if let Some(file) = map.take_if(|p| exr(p)) {
                let file = file.file_name().unwrap_or_default().to_string_lossy();
                job.warnings.push(format!("{file} passed over: OpenEXR pictures cannot be read"));
            }
        }
    }
    jobs
}

fn exr(file: &Path) -> bool {
    file.extension().is_some_and(|e| e.eq_ignore_ascii_case("exr"))
}

/// Whether a file name says that it is a DirectX normal map.
pub(super) fn directx(file: &Path) -> bool {
    let name = file.file_stem().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    let from = last(&name, NORMAL).unwrap_or(0);
    words(&name[from..]).any(|w| is(w, DIRECTX))
}

/// Runs of Latin letters in a file name, accented ones too. An accent may be a character of its own
/// (U+0300 to U+036F), as macOS likes to store it. The `µ` of a unit is no letter.
fn words(name: &str) -> impl Iterator<Item = &str> {
    name.split(|c: char| !c.is_alphabetic() && c < '\u{300}' || c == 'µ' || c > '\u{36f}')
}

/// Whether a word is on a list, alone or as in `heightmap` and `normaltexture`.
fn is(word: &str, list: &str) -> bool {
    let word = word.strip_suffix("map").or(word.strip_suffix("texture")).unwrap_or(word);
    list.split_whitespace().any(|w| w == word)
}

/// Where the last word that is on a list stands in a file name, from the `_` before it.
fn last(name: &str, list: &str) -> Option<usize> {
    let mut ends = name.rmatch_indices('_').map(|(at, _)| at);
    ends.find(|at| words(&name[at + 1..]).next().is_some_and(|w| is(w, list)))
}

/// Every file under a folder. Links to folders are not followed, and folders that cannot be read
/// are passed over.
fn walk(folder: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            walk(&path, files);
        } else if path.is_file() {
            files.push(path);
        }
    }
}
