//! Núcleo de `sello`: repositorio, objetos, commits y restauración.
//!
//! Formato en disco:
//!
//! ```text
//! .sello/
//!   HEAD                    id del commit actual
//!   objects/ab/cdef...      contenido direccionado por SHA-256
//! ```
//!
//! Un commit es un objeto de texto con esta forma:
//!
//! ```text
//! sello commit v1
//! parent <id|none>
//! date <segundos unix>
//! author <autor>
//! message <mensaje escapado>
//! --
//! <modo octal> <blob> <tamaño> <ruta escapada>
//! ...
//! ```

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::ignore::Ignore;
use crate::sha256;

pub const SELLO_DIR: &str = ".sello";
const OBJECTS: &str = "objects";
const HEAD: &str = "HEAD";

const MODE_LINK: u32 = 0o120000;
const MODE_FILE: u32 = 0o100000;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub mode: u32,
    pub blob: String,
    pub size: u64,
}

#[derive(Clone, Debug)]
pub struct Commit {
    pub id: String,
    pub parent: Option<String>,
    pub date: u64,
    pub author: String,
    pub message: String,
    pub entries: Vec<Entry>,
}

#[derive(Debug, Default)]
pub struct Status {
    pub has_commits: bool,
    pub added: Vec<String>,
    pub modified: Vec<String>,
    pub deleted: Vec<String>,
    pub unchanged: usize,
}

#[derive(Debug)]
pub struct CommitSummary {
    pub id: String,
    pub added: usize,
    pub modified: usize,
    pub deleted: usize,
    pub total: usize,
}

#[derive(Debug, Default)]
pub struct Restored {
    pub written: Vec<String>,
    pub removed: Vec<String>,
}

#[derive(Debug, Default)]
pub struct CheckReport {
    pub ok: usize,
    pub bad: Vec<String>,
}

#[derive(Clone)]
pub struct Repo {
    pub root: PathBuf,
}

impl Repo {
    /// Crea un repositorio nuevo en `dir`.
    pub fn init(dir: &Path) -> Result<Repo> {
        let root = dir
            .canonicalize()
            .map_err(|err| format!("no se pudo abrir {}: {}", dir.display(), err))?;
        if !root.is_dir() {
            return Err(format!("{} no es un directorio", root.display()));
        }
        let sello = root.join(SELLO_DIR);
        if sello.exists() {
            return Err(format!(
                "{} ya tiene un repositorio sello ({})",
                root.display(),
                sello.display()
            ));
        }
        fs::create_dir_all(sello.join(OBJECTS))
            .map_err(|err| format!("no se pudo crear {}: {}", sello.display(), err))?;
        fs::write(sello.join(HEAD), b"")
            .map_err(|err| format!("no se pudo crear {}: {}", HEAD, err))?;
        Ok(Repo { root })
    }

    /// Busca el repositorio subiendo por los directorios padre, como git.
    pub fn open(start: &Path) -> Result<Repo> {
        let mut dir = start
            .canonicalize()
            .map_err(|err| format!("no se pudo abrir {}: {}", start.display(), err))?;
        loop {
            if dir.join(SELLO_DIR).is_dir() {
                return Ok(Repo { root: dir });
            }
            if !dir.pop() {
                return Err(
                    "no se encontró un repositorio sello (ejecuta `sello init` primero)"
                        .to_string(),
                );
            }
        }
    }

    fn sello_dir(&self) -> PathBuf {
        self.root.join(SELLO_DIR)
    }

    /// Commit actual (HEAD), si existe.
    pub fn head(&self) -> Result<Option<String>> {
        let path = self.sello_dir().join(HEAD);
        match fs::read_to_string(&path) {
            Ok(text) => {
                let id = text.trim();
                if id.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(id.to_string()))
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(format!("no se pudo leer HEAD: {}", err)),
        }
    }

    fn set_head(&self, id: &str) -> Result<()> {
        let path = self.sello_dir().join(HEAD);
        let tmp = self.sello_dir().join(format!(
            ".HEAD-{}-{}",
            process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::write(&tmp, format!("{}\n", id))
            .map_err(|err| format!("no se pudo escribir HEAD: {}", err))?;
        fs::rename(&tmp, &path).map_err(|err| format!("no se pudo actualizar HEAD: {}", err))?;
        Ok(())
    }

    fn object_path(&self, id: &str) -> Result<PathBuf> {
        if id.len() != 64 || !id.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!("id de objeto inválido: {}", id));
        }
        Ok(self.sello_dir().join(OBJECTS).join(&id[..2]).join(&id[2..]))
    }

    pub fn read_object(&self, id: &str) -> Result<Vec<u8>> {
        let path = self.object_path(id)?;
        fs::read(&path).map_err(|err| format!("no se pudo leer el objeto {}: {}", short(id), err))
    }

    fn object_exists(&self, id: &str) -> bool {
        self.object_path(id)
            .map(|path| path.is_file())
            .unwrap_or(false)
    }

    fn write_object(&self, data: &[u8]) -> Result<String> {
        let id = sha256::digest_hex(data);
        if self.object_exists(&id) {
            return Ok(id);
        }
        let path = self.object_path(&id)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("no se pudo crear {}: {}", parent.display(), err))?;
        }
        let tmp = path.with_file_name(format!(
            ".tmp-{}-{}",
            process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::write(&tmp, data)
            .map_err(|err| format!("no se pudo escribir {}: {}", tmp.display(), err))?;
        fs::rename(&tmp, &path)
            .map_err(|err| format!("no se pudo guardar {}: {}", path.display(), err))?;
        Ok(id)
    }

    /// Resuelve un id completo o un prefijo único (mínimo 4 caracteres).
    pub fn resolve(&self, prefix: &str) -> Result<String> {
        let prefix = prefix.trim().to_ascii_lowercase();
        if prefix.len() < 4 {
            return Err("el id debe tener al menos 4 caracteres hexadecimales".to_string());
        }
        if !prefix.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!("id inválido: {}", prefix));
        }

        let dir = self.sello_dir().join(OBJECTS).join(&prefix[..2]);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => return Err(format!("no existe ningún objeto con el prefijo {}", prefix)),
        };

        let mut found = Vec::new();
        for entry in entries.flatten() {
            if !entry.path().is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let full = format!("{}{}", &prefix[..2], name);
            if full.starts_with(&prefix) {
                found.push(full);
            }
        }
        found.sort();
        found.dedup();

        match found.len() {
            0 => Err(format!("no existe ningún objeto con el prefijo {}", prefix)),
            1 => Ok(found.remove(0)),
            n => Err(format!(
                "prefijo ambiguo {}: coincide con {} objetos",
                prefix, n
            )),
        }
    }

    pub fn read_commit(&self, id_or_prefix: &str) -> Result<Commit> {
        let id = self.resolve(id_or_prefix)?;
        let data = self.read_object(&id)?;
        let text = String::from_utf8(data)
            .map_err(|_| format!("el objeto {} no es un commit", short(&id)))?;
        parse_commit(&id, &text)
    }

    /// Historial desde HEAD siguiendo los padres.
    pub fn history(&self, max: usize) -> Result<Vec<Commit>> {
        let mut out = Vec::new();
        let mut next = self.head()?;
        while let Some(id) = next {
            if out.len() >= max {
                break;
            }
            let commit = self.read_commit(&id)?;
            next = commit.parent.clone();
            out.push(commit);
            if out.len() > 1_000_000 {
                return Err("historial demasiado largo o con un ciclo".to_string());
            }
        }
        Ok(out)
    }

    /// Recorre el directorio de trabajo y calcula el manifiesto actual.
    pub fn scan(&self) -> Result<Vec<Entry>> {
        let ignore = Ignore::load(&self.root)
            .map_err(|err| format!("no se pudo leer .selloignore: {}", err))?;
        let mut entries = Vec::new();
        self.walk(&self.root, "", &ignore, &mut entries)?;
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(entries)
    }

    fn walk(&self, dir: &Path, rel: &str, ignore: &Ignore, entries: &mut Vec<Entry>) -> Result<()> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .map_err(|err| format!("no se pudo leer {}: {}", dir.display(), err))?
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name())
            .collect();
        names.sort();

        for name in names {
            let name = match name.to_str() {
                Some(name) => name.to_string(),
                None => {
                    eprintln!(
                        "sello: se omite un nombre no UTF-8 dentro de {}",
                        dir.display()
                    );
                    continue;
                }
            };
            if rel.is_empty() && name == SELLO_DIR {
                continue;
            }

            let relpath = if rel.is_empty() {
                name.clone()
            } else {
                format!("{}/{}", rel, name)
            };
            let path = dir.join(&name);
            let metadata = fs::symlink_metadata(&path)
                .map_err(|err| format!("no se pudo leer {}: {}", path.display(), err))?;
            let kind = metadata.file_type();

            if kind.is_symlink() {
                if ignore.matched(&relpath, false) {
                    continue;
                }
                let target = fs::read_link(&path)
                    .map_err(|err| format!("no se pudo leer el enlace {}: {}", relpath, err))?;
                let data = target.to_string_lossy().into_owned().into_bytes();
                entries.push(Entry {
                    path: relpath,
                    mode: MODE_LINK,
                    blob: sha256::digest_hex(&data),
                    size: data.len() as u64,
                });
            } else if kind.is_dir() {
                if ignore.matched(&relpath, true) {
                    continue;
                }
                self.walk(&path, &relpath, ignore, entries)?;
            } else if kind.is_file() {
                if ignore.matched(&relpath, false) {
                    continue;
                }
                let (blob, size) = hash_file(&path)?;
                entries.push(Entry {
                    path: relpath,
                    mode: file_mode(&metadata),
                    blob,
                    size,
                });
            }
        }
        Ok(())
    }

    /// Compara el directorio de trabajo contra HEAD.
    pub fn status(&self) -> Result<Status> {
        let current = self.scan()?;
        self.status_from_entries(&current)
    }

    /// Igual que `status`, pero reutilizando un manifiesto ya escaneado.
    pub fn status_from_entries(&self, current: &[Entry]) -> Result<Status> {
        let current_by_path: BTreeMap<&str, &Entry> = current
            .iter()
            .map(|entry| (entry.path.as_str(), entry))
            .collect();

        let mut status = Status::default();
        match self.head()? {
            Some(id) => {
                let commit = self.read_commit(&id)?;
                status.has_commits = true;
                let old_by_path: BTreeMap<&str, &Entry> = commit
                    .entries
                    .iter()
                    .map(|entry| (entry.path.as_str(), entry))
                    .collect();

                for (path, entry) in &current_by_path {
                    match old_by_path.get(path) {
                        None => status.added.push(path.to_string()),
                        Some(old) if old.blob != entry.blob || old.mode != entry.mode => {
                            status.modified.push(path.to_string())
                        }
                        Some(_) => status.unchanged += 1,
                    }
                }
                for path in old_by_path.keys() {
                    if !current_by_path.contains_key(path) {
                        status.deleted.push(path.to_string());
                    }
                }
            }
            None => {
                status.added = current_by_path
                    .keys()
                    .map(|path| path.to_string())
                    .collect();
            }
        }
        Ok(status)
    }

    /// Guarda una instantánea de todo el directorio de trabajo.
    pub fn commit(&self, message: &str) -> Result<CommitSummary> {
        let message = message.trim();
        if message.is_empty() {
            return Err("el mensaje del commit no puede estar vacío".to_string());
        }

        let entries = self.scan()?;
        let parent_id = self.head()?;
        let parent = match &parent_id {
            Some(id) => Some(self.read_commit(id)?),
            None => None,
        };

        if let Some(parent) = &parent {
            if same_tree(&parent.entries, &entries) {
                return Err(
                    "no hay cambios para guardar (usa `sello status` para ver el estado)"
                        .to_string(),
                );
            }
        } else if entries.is_empty() {
            return Err("no hay archivos para guardar (revisa .selloignore)".to_string());
        }

        for entry in &entries {
            if self.object_exists(&entry.blob) {
                continue;
            }
            let data = self.read_entry_content(entry)?;
            let id = self.write_object(&data)?;
            if id != entry.blob {
                return Err(format!(
                    "{} cambió mientras se guardaba; vuelve a intentarlo",
                    entry.path
                ));
            }
        }

        let date = now_secs();
        let author = default_author();
        let text = serialize_commit(parent_id.as_deref(), date, &author, message, &entries);
        let id = self.write_object(text.as_bytes())?;
        self.set_head(&id)?;

        let mut summary = CommitSummary {
            id,
            added: 0,
            modified: 0,
            deleted: 0,
            total: entries.len(),
        };
        match parent {
            Some(parent) => {
                let old_by_path: BTreeMap<&str, &Entry> = parent
                    .entries
                    .iter()
                    .map(|entry| (entry.path.as_str(), entry))
                    .collect();
                let new_by_path: BTreeMap<&str, &Entry> = entries
                    .iter()
                    .map(|entry| (entry.path.as_str(), entry))
                    .collect();
                for (path, entry) in &new_by_path {
                    match old_by_path.get(path) {
                        None => summary.added += 1,
                        Some(old) if old.blob != entry.blob || old.mode != entry.mode => {
                            summary.modified += 1
                        }
                        Some(_) => {}
                    }
                }
                summary.deleted = old_by_path
                    .keys()
                    .filter(|path| !new_by_path.contains_key(*path))
                    .count();
            }
            None => summary.added = entries.len(),
        }
        Ok(summary)
    }

    /// Restaura todo el árbol o solo algunas rutas desde un commit.
    ///
    /// Si `paths` está vacío, además mueve HEAD al commit restaurado y
    /// elimina los archivos que estaban registrados y ya no existen allí.
    /// Las rutas concretas no tocan HEAD (como `git checkout <id> -- ruta`).
    pub fn restore(&self, commit_ref: &str, paths: &[String]) -> Result<Restored> {
        let commit = self.read_commit(commit_ref)?;
        let mut restored = Restored::default();

        if paths.is_empty() {
            if let Some(head_id) = self.head()? {
                if head_id != commit.id {
                    let head = self.read_commit(&head_id)?;
                    let target: HashSet<&str> = commit
                        .entries
                        .iter()
                        .map(|entry| entry.path.as_str())
                        .collect();
                    for old in &head.entries {
                        if target.contains(old.path.as_str()) {
                            continue;
                        }
                        let path = safe_join(&self.root, &old.path)?;
                        if fs::symlink_metadata(&path).is_ok() {
                            fs::remove_file(&path).map_err(|err| {
                                format!("no se pudo borrar {}: {}", old.path, err)
                            })?;
                            remove_empty_parents(&self.root, &path);
                            restored.removed.push(old.path.clone());
                        }
                    }
                }
            }

            for entry in &commit.entries {
                self.write_entry(entry)?;
                restored.written.push(entry.path.clone());
            }
            self.set_head(&commit.id)?;
            return Ok(restored);
        }

        for requested in paths {
            let wanted = normalize_rel(requested)?;
            let prefix = format!("{}/", wanted);
            let matches: Vec<&Entry> = commit
                .entries
                .iter()
                .filter(|entry| entry.path == wanted || entry.path.starts_with(&prefix))
                .collect();
            if matches.is_empty() {
                return Err(format!(
                    "`{}` no existe en el commit {}",
                    requested,
                    short(&commit.id)
                ));
            }
            for entry in matches {
                self.write_entry(entry)?;
                restored.written.push(entry.path.clone());
            }
        }
        Ok(restored)
    }

    fn read_entry_content(&self, entry: &Entry) -> Result<Vec<u8>> {
        let path = safe_join(&self.root, &entry.path)?;
        if entry.mode & 0o170000 == MODE_LINK {
            let target = fs::read_link(&path)
                .map_err(|err| format!("no se pudo leer el enlace {}: {}", entry.path, err))?;
            Ok(target.to_string_lossy().into_owned().into_bytes())
        } else {
            fs::read(&path).map_err(|err| format!("no se pudo leer {}: {}", entry.path, err))
        }
    }

    fn write_entry(&self, entry: &Entry) -> Result<()> {
        let dest = safe_join(&self.root, &entry.path)?;
        let data = self.read_object(&entry.blob)?;

        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("no se pudo crear {}: {}", parent.display(), err))?;
        }
        if let Ok(metadata) = fs::symlink_metadata(&dest) {
            if metadata.is_dir() {
                return Err(format!(
                    "no se puede restaurar {}: existe un directorio con ese nombre",
                    entry.path
                ));
            }
            fs::remove_file(&dest)
                .map_err(|err| format!("no se pudo reemplazar {}: {}", entry.path, err))?;
        }

        if entry.mode & 0o170000 == MODE_LINK {
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt;
                let target = std::ffi::OsStr::from_bytes(&data);
                std::os::unix::fs::symlink(target, &dest)
                    .map_err(|err| format!("no se pudo crear el enlace {}: {}", entry.path, err))?;
            }
            #[cfg(not(unix))]
            {
                return Err(format!(
                    "no se puede restaurar {}: los enlaces simbólicos solo están soportados en Unix",
                    entry.path
                ));
            }
        } else {
            fs::write(&dest, &data)
                .map_err(|err| format!("no se pudo escribir {}: {}", entry.path, err))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let permissions = fs::Permissions::from_mode(entry.mode & 0o777);
                fs::set_permissions(&dest, permissions).map_err(|err| {
                    format!(
                        "no se pudieron ajustar los permisos de {}: {}",
                        entry.path, err
                    )
                })?;
            }
        }
        Ok(())
    }

    /// Verifica que cada objeto coincida con su nombre (hash).
    pub fn check(&self) -> Result<CheckReport> {
        let objects = self.sello_dir().join(OBJECTS);
        let mut report = CheckReport::default();
        if !objects.is_dir() {
            return Ok(report);
        }

        for prefix_entry in fs::read_dir(&objects)
            .map_err(|err| format!("no se pudo leer {}: {}", objects.display(), err))?
            .flatten()
        {
            if !prefix_entry.path().is_dir() {
                continue;
            }
            let prefix = prefix_entry.file_name().to_string_lossy().into_owned();
            if prefix.len() != 2 || !prefix.chars().all(|c| c.is_ascii_hexdigit()) {
                report
                    .bad
                    .push(format!("entrada inesperada en objects/: {}", prefix));
                continue;
            }
            for object_entry in fs::read_dir(prefix_entry.path())
                .map_err(|err| format!("no se pudo leer {}: {}", prefix, err))?
                .flatten()
            {
                let name = object_entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                let id = format!("{}{}", prefix, name);
                let data = fs::read(object_entry.path())
                    .map_err(|err| format!("no se pudo leer el objeto {}: {}", short(&id), err))?;
                let actual = sha256::digest_hex(&data);
                if actual == id {
                    report.ok += 1;
                } else {
                    report.bad.push(format!("{} (hash real: {})", id, actual));
                }
            }
        }
        Ok(report)
    }
}

fn parse_commit(id: &str, text: &str) -> Result<Commit> {
    let mut lines = text.lines();
    let hello = lines
        .next()
        .ok_or_else(|| format!("el commit {} está vacío", short(id)))?;
    if hello != "sello commit v1" {
        return Err(format!("el objeto {} no es un commit de sello", short(id)));
    }

    let mut parent = None;
    let mut date = 0u64;
    let mut author = String::new();
    let mut message = String::new();

    loop {
        let line = lines
            .next()
            .ok_or_else(|| format!("el commit {} está incompleto", short(id)))?;
        if line == "--" {
            break;
        }
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        match key {
            "parent" => {
                if !value.is_empty() && value != "none" {
                    parent = Some(value.to_string());
                }
            }
            "date" => {
                date = value
                    .parse()
                    .map_err(|_| format!("fecha inválida en el commit {}", short(id)))?
            }
            "author" => author = unescape(value)?,
            "message" => message = unescape(value)?,
            other => {
                return Err(format!(
                    "campo desconocido `{}` en el commit {}",
                    other,
                    short(id)
                ))
            }
        }
    }

    let mut entries = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let mut parts = line.splitn(4, ' ');
        let mode_text = parts
            .next()
            .ok_or_else(|| format!("entrada inválida en el commit {}", short(id)))?;
        let blob = parts
            .next()
            .ok_or_else(|| format!("entrada inválida en el commit {}", short(id)))?;
        let size_text = parts
            .next()
            .ok_or_else(|| format!("entrada inválida en el commit {}", short(id)))?;
        let path_text = parts
            .next()
            .ok_or_else(|| format!("entrada inválida en el commit {}", short(id)))?;

        let mode = u32::from_str_radix(mode_text, 8)
            .map_err(|_| format!("modo inválido `{}` en el commit {}", mode_text, short(id)))?;
        let size: u64 = size_text
            .parse()
            .map_err(|_| format!("tamaño inválido `{}` en el commit {}", size_text, short(id)))?;
        let path = unescape(path_text)?;
        if path.is_empty() {
            return Err(format!("ruta vacía en el commit {}", short(id)));
        }
        if blob.len() != 64 || !blob.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!(
                "blob inválido `{}` en el commit {}",
                blob,
                short(id)
            ));
        }
        entries.push(Entry {
            path,
            mode,
            blob: blob.to_string(),
            size,
        });
    }

    Ok(Commit {
        id: id.to_string(),
        parent,
        date,
        author,
        message,
        entries,
    })
}

fn serialize_commit(
    parent: Option<&str>,
    date: u64,
    author: &str,
    message: &str,
    entries: &[Entry],
) -> String {
    let mut text = String::new();
    text.push_str("sello commit v1\n");
    text.push_str(&format!("parent {}\n", parent.unwrap_or("none")));
    text.push_str(&format!("date {}\n", date));
    text.push_str(&format!("author {}\n", escape(author)));
    text.push_str(&format!("message {}\n", escape(message)));
    text.push_str("--\n");
    for entry in entries {
        text.push_str(&format!(
            "{:06o} {} {} {}\n",
            entry.mode,
            entry.blob,
            entry.size,
            escape(&entry.path)
        ));
    }
    text
}

fn same_tree(a: &[Entry], b: &[Entry]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.path == y.path && x.blob == y.blob && x.mode == y.mode)
}

fn hash_file(path: &Path) -> Result<(String, u64)> {
    let mut file = fs::File::open(path)
        .map_err(|err| format!("no se pudo abrir {}: {}", path.display(), err))?;
    let mut hasher = sha256::Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|err| format!("no se pudo leer {}: {}", path.display(), err))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        size += read as u64;
    }
    Ok((sha256::hex(&hasher.finalize()), size))
}

#[cfg(unix)]
fn file_mode(metadata: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    MODE_FILE | (metadata.permissions().mode() & 0o777)
}

#[cfg(not(unix))]
fn file_mode(_metadata: &fs::Metadata) -> u32 {
    0o100644
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn default_author() -> String {
    if let Ok(author) = std::env::var("SELLO_AUTHOR") {
        if !author.trim().is_empty() {
            return author.trim().to_string();
        }
    }
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "desconocido".to_string())
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            _ => out.push(c),
        }
    }
    out
}

fn unescape(text: &str) -> Result<String> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => return Err("secuencia de escape incompleta".to_string()),
        }
    }
    Ok(out)
}

/// Normaliza una ruta relativa al repositorio y rechaza rutas peligrosas.
pub fn normalize_rel(path: &str) -> Result<String> {
    if path.starts_with('/') || path.starts_with('\\') {
        return Err(format!("se esperaba una ruta relativa: {}", path));
    }
    let mut parts = Vec::new();
    for part in path.split(['/', '\\']) {
        match part {
            "" | "." => continue,
            ".." => return Err(format!("ruta no permitida (contiene ..): {}", path)),
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return Err("ruta vacía".to_string());
    }
    Ok(parts.join("/"))
}

fn safe_join(root: &Path, rel: &str) -> Result<PathBuf> {
    Ok(root.join(normalize_rel(rel)?))
}

fn remove_empty_parents(root: &Path, path: &Path) {
    let mut current = path.parent();
    while let Some(dir) = current {
        if dir == root || !dir.starts_with(root) {
            break;
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        current = dir.parent();
    }
}

/// Id corto para mostrar en pantalla.
pub fn short(id: &str) -> &str {
    &id[..id.len().min(8)]
}

/// Fecha UTC legible: `2026-12-13 18:31:00 UTC`.
pub fn format_time(seconds: u64) -> String {
    let days = seconds / 86_400;
    let rem = seconds % 86_400;
    let (year, month, day) = civil_from_days(days as i64);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
        year,
        month,
        day,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Algoritmo de Howard Hinnant: días desde 1970-01-01 a fecha civil.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_ida_y_vuelta() {
        let original = "línea 1\nlínea 2\\fin";
        assert_eq!(unescape(&escape(original)).unwrap(), original);
    }

    #[test]
    fn normaliza_rutas() {
        assert_eq!(normalize_rel("./a/b").unwrap(), "a/b");
        assert_eq!(normalize_rel("a//b").unwrap(), "a/b");
        assert!(normalize_rel("../secreto").is_err());
        assert!(normalize_rel("/etc/passwd").is_err());
        assert!(normalize_rel("").is_err());
    }

    #[test]
    fn fecha_civil() {
        assert_eq!(format_time(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(format_time(1_700_000_000), "2023-11-14 22:13:20 UTC");
    }
}
