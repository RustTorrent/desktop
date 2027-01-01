use super::*;
use serde::{Deserialize, Serialize};
use std::io::{BufReader, ErrorKind};

#[cfg(test)]
mod tests;

pub(crate) const NAME_LIMIT: usize = 96;
const READ_ERROR: &str = "No se pudieron leer las escenas guardadas de esta transferencia.";
const SAVE_ERROR: &str = "No se pudieron guardar los cambios en las escenas.";
const REMOVE_ERROR: &str = "No se pudieron borrar las escenas de la transferencia retirada.";
const CHANGED: &str = "La escena ha cambiado. Vuelve a abrirla para editarla.";
const INVALID_NAME: &str = "El nombre de la escena debe ocupar una línea de hasta 96 caracteres.";
const INVALID_TIME: &str = "El tiempo de la escena no es válido.";
const FILE_CHANGED: &str = "El archivo seleccionado ya no está en la transferencia.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Scene {
    pub at_ms: i64,
    pub name: String,
}

#[derive(Clone)]
pub(crate) struct SceneFile {
    pub file: FileRow,
    pub scenes: Vec<Scene>,
}

#[derive(Debug)]
pub(crate) enum Edit {
    Add { at_ms: i64, name: String },
    Rename { expected: Scene, name: String },
    Remove(Scene),
}

type ByFile = BTreeMap<usize, Vec<Scene>>;

fn file_path(state: &Path, hash: &str) -> PathBuf {
    // Callers have resolved the library handle or parsed the metainfo already.
    state.join(format!("{hash}.scenes.json"))
}

fn read(path: &Path) -> Result<ByFile> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(ByFile::new()),
        Err(_) => bail!(READ_ERROR),
    };
    // Invalid data must not be replaced with an empty collection by the next edit.
    let scenes: ByFile =
        serde_json::from_reader(BufReader::new(file)).map_err(|_| anyhow::anyhow!(READ_ERROR))?;
    for list in scenes.values() {
        ensure!(
            list.iter().all(|s| s.at_ms >= 0 && valid_name(&s.name))
                && list.windows(2).all(|pair| pair[0].at_ms < pair[1].at_ms),
            READ_ERROR
        );
    }
    Ok(scenes)
}

fn valid_name(name: &str) -> bool {
    name.chars().count() <= NAME_LIMIT
        && !name.chars().any(char::is_control)
        && !name.contains(['\u{2028}', '\u{2029}'])
}

fn label(name: String) -> Result<String> {
    ensure!(valid_name(&name), INVALID_NAME);
    Ok(name.trim().to_owned())
}

fn apply(list: &mut Vec<Scene>, edit: Edit) -> Result<bool> {
    let at = match &edit {
        Edit::Add { at_ms, .. } => *at_ms,
        Edit::Rename { expected, .. } | Edit::Remove(expected) => expected.at_ms,
    };
    ensure!(at >= 0, INVALID_TIME);
    let position = list.binary_search_by_key(&at, |s| s.at_ms);
    match edit {
        Edit::Add { at_ms, name } => {
            let name = label(name)?;
            let position = match position {
                Ok(existing) => {
                    ensure!(
                        name.is_empty() || list[existing].name == name,
                        "Ya hay una escena en ese momento. Ábrela para cambiar el nombre."
                    );
                    return Ok(false);
                }
                Err(position) => position,
            };
            list.insert(position, Scene { at_ms, name });
        }
        Edit::Rename { expected, name } => {
            let position = position.ok().context(CHANGED)?;
            ensure!(list[position] == expected, CHANGED);
            let name = label(name)?;
            if name == expected.name {
                return Ok(false);
            }
            list[position].name = name;
        }
        Edit::Remove(expected) => {
            let position = position.ok().context(CHANGED)?;
            ensure!(list[position] == expected, CHANGED);
            list.remove(position);
        }
    }
    Ok(true)
}

fn remove_file(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

pub(super) fn discard(state: &Path, hash: &str) -> Result<()> {
    remove_file(&file_path(state, hash)).map_err(|_| anyhow::anyhow!(REMOVE_ERROR))
}

fn access(
    path: &Path,
    index: usize,
    edit: Option<Edit>,
    revision: &AtomicU64,
) -> Result<Vec<Scene>> {
    let mut scenes = read(path)?;
    if let Some(edit) = edit {
        let list = scenes.entry(index).or_default();
        if apply(list, edit)? {
            if list.is_empty() {
                scenes.remove(&index);
            }
            if scenes.is_empty() {
                remove_file(path).map_err(|_| anyhow::anyhow!(SAVE_ERROR))?;
            } else {
                crate::folders::write_json(path, &scenes)
                    .map_err(|_| anyhow::anyhow!(SAVE_ERROR))?;
            }
            revision.fetch_add(1, Ordering::Release);
        }
    }
    Ok(scenes.remove(&index).unwrap_or_default())
}

impl Engine {
    pub(crate) fn scenes_revision(&self) -> u64 {
        self.scene_revision.load(Ordering::Acquire)
    }

    /// None means the selected scene was removed or renamed. Leave the draft
    /// untouched so its owner can still save the file choices separately.
    pub(crate) async fn edit_scene_file_choices(
        &self, target: &TransferTarget, index: usize, scene: &Scene,
        include: Vec<usize>, skip: Vec<usize>, priorities: BTreeMap<usize, FilePriority>,
    ) -> Result<Option<Vec<FileRow>>> {
        let _guard = self.mutations.lock().await;
        let handle = target.resolve(self)?;
        let path = file_path(&self.state_dir, &target.hash);
        let expected = scene.clone();
        let current = tokio::task::spawn_blocking(move || {
            read(&path).map(|files| files.get(&index).is_some_and(|scenes| scenes.contains(&expected)))
        }).await.map_err(|_| anyhow::anyhow!(READ_ERROR))??;
        if !current {
            return Ok(None);
        }
        ensure!(!skip.contains(&index) && (include.contains(&index)
            || handle.only_files().is_none_or(|files| files.contains(&index))),
            "Incluye este archivo en la descarga para reproducirlo.");
        self.edit_file_choices_locked(target, include, skip, priorities).await.map(Some)
    }

    pub(crate) async fn transfer_scenes(
        &self,
        expected: Arc<ManagedTorrent>,
    ) -> Result<Vec<SceneFile>> {
        let guard = self.mutations.clone().lock_owned().await;
        ensure!(Arc::ptr_eq(&expected, &self.handle(expected.id())?), FILE_CHANGED);
        let path = file_path(&self.state_dir, &expected.info_hash().as_string());
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let saved = read(&path)?;
            if saved.is_empty() {
                return Ok(Vec::new());
            }
            let (wanted, priorities) = expected.file_choices();
            let wanted = wanted.map(|indices| indices.into_iter().collect::<HashSet<_>>());
            let meta = expected.with_metadata(Arc::clone)?;
            let mut groups = Vec::with_capacity(saved.len());
            for (index, scenes) in saved {
                let Some(entry) = meta.file_infos.get(index) else { continue };
                if scenes.is_empty() || entry.attrs.padding || entry.attrs.symlink || entry.len == 0 {
                    continue;
                }
                let progress = expected.with_file_verified_bytes(|v| v.get(index).copied()).flatten();
                let file = FileRow::new(
                    index, entry, progress, wanted.as_ref().is_none_or(|w| w.contains(&index)),
                    priorities.get(&index).copied().unwrap_or_default(),
                );
                if file.playable {
                    groups.push(SceneFile { file, scenes });
                }
            }
            groups.sort_by(|a, b| a.file.path.cmp(&b.file.path).then_with(|| a.file.index.cmp(&b.file.index)));
            Ok(groups)
        })
        .await
        .map_err(|_| anyhow::anyhow!(READ_ERROR))?
    }

    pub(crate) async fn scenes(&self, id: usize, hash: &str, index: usize) -> Result<Vec<Scene>> {
        self.access_scenes(id, hash, index, None).await
    }

    pub(crate) async fn edit_scene(
        &self,
        id: usize,
        hash: &str,
        index: usize,
        edit: Edit,
    ) -> Result<Vec<Scene>> {
        self.access_scenes(id, hash, index, Some(edit)).await
    }

    async fn access_scenes(
        &self,
        id: usize,
        hash: &str,
        index: usize,
        edit: Option<Edit>,
    ) -> Result<Vec<Scene>> {
        let original = self.checked_handle(id, hash)?;
        let guard = self.mutations.clone().lock_owned().await;
        let handle = self.checked_handle(id, hash)?;
        ensure!(Arc::ptr_eq(&original, &handle), FILE_CHANGED);
        let valid = handle
            .with_metadata(|meta| meta.file_infos.get(index).is_some_and(|f| !f.attrs.padding))?;
        ensure!(valid, FILE_CHANGED);
        let path = file_path(&self.state_dir, hash);
        let revision = self.scene_revision.clone();
        tokio::task::spawn_blocking(move || {
            // The blocking operation owns the lock even if the player closes mid-write.
            let _guard = guard;
            access(&path, index, edit, &revision)
        })
        .await
        .map_err(|_| anyhow::anyhow!(SAVE_ERROR))?
    }
}
