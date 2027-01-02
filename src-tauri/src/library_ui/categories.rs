use super::{Filter, TorrentRow};
use super::transfer_search::{Index, Query};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Catalog {
    names: BTreeSet<String>,
    assignments: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    folders: BTreeMap<String, PathBuf>,
    // Keep local presentation alongside category assignments. Engine rows,
    // exported metainfo and magnets always keep the name from the torrent.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    aliases: BTreeMap<String, String>,
}

pub(super) const ALIAS_LIMIT: usize = 120;

pub(super) fn valid_alias(value: &str) -> bool {
    !value.trim().is_empty() && value.chars().count() <= ALIAS_LIMIT
        && !value.chars().any(|c| c.is_control() || matches!(c,
            '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(id: usize, state: &'static str) -> TorrentRow {
        TorrentRow {
            id,
            info_hash: format!("{id:040x}"),
            name: format!("Pista {id}"),
            state,
            manual_transfer_state: None,
            needs_space_review: false,
            can_locate_folder: false,
            queue_position: None,
            progress_available: true,
            progress_bytes: 0,
            fetched_bytes: 0,
            verified_peer_bytes: 0, payload: Some((0, 0)), share_pause: Default::default(),
            total_bytes: 8,
            download_bps: 0,
            upload_bps: 0,
            peers: 0,
            seeders: 0,
            leechers: 0,
            unknown_peers: 0,
            error: None,
            discovery_hint: None,
        }
    }

    #[test]
    fn disk_space_groups_held_imports_full_disks_and_quotas_without_hiding_errors() {
        let mut rows = [row(1, "paused"), row(2, "paused"), row(3, "error"), row(4, "error"), row(5, "error")];
        rows[1].needs_space_review = true;
        rows[2].error = Some("torrent payload write failed\nNo space left on device".to_owned());
        rows[3].error = Some("Disk quota exceeded".to_owned());
        rows[4].error = Some("Permission denied".to_owned());
        let mut nav = Navigation { scope: Scope::State(Filter::Space), ..Default::default() };
        nav.recount(&rows);
        assert_eq!(nav.count(&nav.scope), 3);
        assert_eq!(nav.count(&Scope::State(Filter::Failed)), 3);
        assert_eq!(nav.count(&Scope::State(Filter::Paused)), 2);
        assert_eq!(rows.iter().filter(|r| nav.matches(r)).map(|r| r.id).collect::<Vec<_>>(), [2, 3, 4]);
        rows[1].needs_space_review = false;
        rows[2].can_locate_folder = true;
        rows[3].error = None;
        nav.recount(&rows);
        assert_eq!(nav.count(&nav.scope), 0);
        assert_eq!(nav.count(&Scope::State(Filter::All)), 5);
    }

    #[test]
    fn assignments_follow_hashes_across_restart_rename_unassign_and_reimport() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let rows = [row(3, "complete"), row(8, "paused")];
        let hash = rows[0].info_hash.clone();
        let mut nav = Navigation::default();
        nav.load(dir.path())?;
        nav.edit(
            dir.path(),
            &rows,
            Edit::Create {
                name: " Cine ".into(),
                assign: vec![hash.clone()],
                folder: None,
            },
        )?;
        assert!(
            nav.edit(
                dir.path(),
                &rows,
                Edit::Create {
                    name: "cINE".into(),
                    assign: vec![],
                    folder: None,
                }
            )
            .is_err()
        );
        nav.scope = Scope::Category("Cine".into());
        nav.edit(
            dir.path(),
            &rows,
            Edit::Update {
                previous: "Cine".into(),
                name: "Archivo".into(),
                folder: None,
            },
        )?;
        assert_eq!(nav.scope, Scope::Category("Archivo".into()));
        assert!(nav.matches(&rows[0]) && !nav.matches(&rows[1]));
        assert_eq!(nav.count(&nav.scope), 1);
        let mut restored = Navigation::default();
        assert!(restored.load(dir.path())?);
        restored.sync(dir.path(), &rows)?;
        assert_eq!(restored.category(&hash), Some("Archivo"));
        assert_eq!(restored.count(&Scope::State(Filter::Done)), 1);
        restored.sync(dir.path(), &rows[1..])?;
        assert!(!Catalog::read(dir.path())?.assignments.contains_key(&hash));
        restored.sync(dir.path(), &rows)?;
        assert_eq!(restored.count(&Scope::Unassigned), 2);
        restored.edit(
            dir.path(),
            &rows,
            Edit::Assign {
                hashes: vec![hash.clone()],
                name: Some("Archivo".into()),
            },
        )?;
        restored.edit(
            dir.path(),
            &rows,
            Edit::Assign {
                hashes: vec![hash.clone()],
                name: None,
            },
        )?;
        assert!(restored.category(&hash).is_none());
        restored.edit(dir.path(), &rows, Edit::Remove("Archivo".into()))?;
        assert_eq!(Catalog::read(dir.path())?, Catalog::default());
        Ok(())
    }

    #[test]
    fn category_edits_apply_to_the_captured_group_after_selection_changes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let rows = [row(4, "paused"), row(6, "complete"), row(8, "downloading")];
        let group = vec![rows[0].info_hash.clone(), rows[2].info_hash.clone()];
        let mut nav = Navigation::default();
        nav.edit(dir.path(), &rows, Edit::Create { name: "Fieldwork".into(), assign: group.clone(), folder: None })?;
        let mut reopened = Navigation::default();
        reopened.load(dir.path())?;
        reopened.sync(dir.path(), &rows)?;
        assert_eq!(reopened.count(&Scope::Category("Fieldwork".into())), 2);
        assert_eq!(reopened.category(&rows[1].info_hash), None);
        let before = Catalog::read(dir.path())?;
        // A detached editor may outlive one of its original target transfers.
        let stale = Edit::Create { name: "Archive".into(), assign: group.clone(), folder: None };
        assert!(reopened.edit(dir.path(), &rows[1..], stale).is_err());
        assert_eq!(reopened.catalog, before);
        assert_eq!(Catalog::read(dir.path())?, before);
        reopened.edit(dir.path(), &rows, Edit::Assign { hashes: group, name: None })?;
        assert_eq!(reopened.count(&Scope::Unassigned), rows.len());
        Ok(())
    }

    #[test]
    fn unsuccessful_catalog_edits_keep_disk_and_ui_state_and_can_be_retried() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("categories.json"), b"broken")?;
        let rows = [row(1, "paused")];
        let mut nav = Navigation::default();
        assert!(nav.load(dir.path()).is_err());
        let edit = || Edit::Create {
            name: "Audio".into(),
            assign: vec![],
            folder: None,
        };
        assert!(nav.edit(dir.path(), &rows, edit()).is_err());
        assert_eq!(fs::read(dir.path().join("categories.json"))?, b"broken");
        fs::remove_file(dir.path().join("categories.json"))?;
        nav.edit(dir.path(), &rows, edit())?;
        let before = Catalog::read(dir.path())?;
        let invalid = Edit::Assign {
            hashes: vec![rows[0].info_hash.clone(), "gone".into()],
            name: Some("Audio".into()),
        };
        assert!(nav.edit(dir.path(), &rows, invalid).is_err());
        assert_eq!(Catalog::read(dir.path())?, before);
        assert_eq!(nav.catalog, before);
        Ok(())
    }

    #[test]
    fn legacy_categories_keep_their_transfers_when_folder_rules_change() -> Result<()> {
        let state = tempfile::tempdir()?;
        let rows = [row(2, "paused")];
        let hash = &rows[0].info_hash;
        fs::write(
            state.path().join("categories.json"),
            format!(r#"{{"names":["Archive"],"assignments":{{"{hash}":"Archive"}}}}"#),
        )?;
        let mut nav = Navigation::default();
        nav.load(state.path())?;
        assert_eq!(nav.category(hash), Some("Archive"));
        assert_eq!(nav.folder("Archive"), None);

        let update = |from: &str, to: &str, folder| Edit::Update {
            previous: from.into(), name: to.into(), folder,
        };
        let destination = state.path().join("Archivo histórico");
        nav.edit(state.path(), &rows, update("Archive", "Archive", Some(destination.clone())))?;
        let mut restored = Navigation::default();
        restored.load(state.path())?;
        assert_eq!(restored.folder("Archive"), Some(destination.as_path()));

        assert!(restored.edit(state.path(), &rows, update("Archive", "New", Some("relative".into()))).is_err());
        assert_eq!(Catalog::read(state.path())?, nav.catalog);
        assert_eq!(restored.catalog, nav.catalog);
        restored.edit(state.path(), &rows, update("Archive", "Library", Some(destination.clone())))?;
        assert_eq!(restored.category(hash), Some("Library"));
        assert_eq!(restored.folder("Archive"), None);
        assert_eq!(restored.folder("Library"), Some(destination.as_path()));
        restored.edit(state.path(), &rows, update("Library", "Library", None))?;
        assert!(Catalog::read(state.path())?.folders.is_empty());
        assert_eq!(restored.category(hash), Some("Library"));

        restored.edit(state.path(), &rows, update("Library", "Library", Some(destination.clone())))?;
        restored.edit(state.path(), &rows, Edit::Remove("Library".into()))?;
        assert_eq!(Catalog::read(state.path())?, Catalog::default());
        assert!(!destination.exists());
        Ok(())
    }
}

impl Catalog {
    fn read(dir: &Path) -> Result<Self> {
        let data = match fs::read(dir.join("categories.json")) {
            Ok(data) => data,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error.into()),
        };
        let mut catalog: Self = serde_json::from_slice(&data)?;
        catalog.aliases.retain(|_, name| valid_alias(name));
        ensure!(
            catalog.folders.values().all(|path| path.is_absolute()),
            "Elige una carpeta con una ruta absoluta."
        );
        Ok(catalog)
    }

    fn save(&self, dir: &Path) -> Result<()> {
        crate::folders::write_json(&dir.join("categories.json"), self)
            .context("No se pudieron guardar las categorías.")
    }

    fn set_folder(&mut self, name: &str, folder: Option<PathBuf>) -> Result<()> {
        if let Some(path) = folder {
            ensure!(path.is_absolute(), "Elige una carpeta con una ruta absoluta.");
            self.folders.insert(name.to_owned(), path);
        } else {
            self.folders.remove(name);
        }
        Ok(())
    }

    fn assign(&mut self, rows: &[TorrentRow], hashes: Vec<String>, category: Option<&str>) -> Result<()> {
        ensure!(category.is_none_or(|name| self.names.contains(name)), "La categoría ya no existe.");
        if hashes.is_empty() {
            return Ok(());
        }
        let live: HashSet<&str> = rows.iter().map(|row| row.info_hash.as_str()).collect();
        ensure!(
            hashes.iter().all(|hash| live.contains(hash.as_str())),
            "La transferencia ya no está en la biblioteca."
        );
        for hash in hashes {
            if let Some(name) = category {
                self.assignments.insert(hash, name.to_owned());
            } else {
                self.assignments.remove(&hash);
            }
        }
        Ok(())
    }

    fn valid_name(&self, name: &str, previous: Option<&str>) -> Result<()> {
        let name = name.trim();
        ensure!(
            !name.is_empty() && !name.chars().any(char::is_control),
            "Escribe un nombre de categoría."
        );
        let folded = name.to_lowercase();
        ensure!(
            !self
                .names
                .iter()
                .any(|other| Some(other.as_str()) != previous && other.to_lowercase() == folded),
            "Ya existe una categoría con ese nombre."
        );
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Scope {
    State(Filter),
    Unassigned,
    Category(String),
}
impl Default for Scope {
    fn default() -> Self {
        Self::State(Filter::All)
    }
}

pub(super) enum Edit {
    Alias { id: usize, hash: String, name: String },
    Create {
        name: String,
        assign: Vec<String>,
        folder: Option<PathBuf>,
    },
    Update {
        previous: String,
        name: String,
        folder: Option<PathBuf>,
    },
    Remove(String),
    AssignImported { hash: String, name: String },
    Assign {
        hashes: Vec<String>,
        name: Option<String>,
    },
}

#[derive(Default)]
pub(super) struct Navigation {
    pub(super) missing: Vec<crate::engine::MissingMetainfo>,
    catalog: Catalog,
    search_index: Index,
    attempted: bool,
    readable: bool,
    dirty: bool,
    retry: Option<Instant>,
    pub(super) scope: Scope,
    states: [usize; super::navigation::STATES.len()],
    counts: HashMap<String, usize>,
    unassigned: usize,
}

impl Navigation {
    pub(super) fn load(&mut self, dir: &Path) -> Result<bool> {
        if self.attempted {
            return Ok(false);
        }
        self.attempted = true;
        self.catalog = Catalog::read(dir).context("No se pudieron leer las categorías.")?;
        self.search_index.clear();
        self.readable = true;
        Ok(true)
    }

    pub(super) fn names(&self) -> impl Iterator<Item = &str> {
        self.catalog.names.iter().map(String::as_str)
    }
    pub(super) fn folder(&self, name: &str) -> Option<&Path> {
        self.catalog.folders.get(name).map(PathBuf::as_path)
    }
    pub(super) fn category(&self, hash: &str) -> Option<&str> {
        self.catalog.assignments.get(hash).map(String::as_str)
    }
    pub(super) fn display_name<'a>(&'a self, row: &'a TorrentRow) -> &'a str {
        self.display_for(&row.info_hash, &row.name)
    }

    pub(super) fn display_for<'a>(&'a self, hash: &str, original: &'a str) -> &'a str {
        self.catalog.aliases.get(hash).map_or(original, String::as_str)
    }

    // Destructive confirmations keep both identifiers in the same order as
    // the library. Never replace the torrent's actual name or output path.
    pub(super) fn review_name(&self, row: &TorrentRow) -> String {
        let name = self.display_name(row);
        if name == row.name {
            name.to_owned()
        } else {
            format!("{name} · {}", row.name)
        }
    }
    pub(super) fn matches_name(&self, row: &TorrentRow, query: &Query) -> bool {
        self.matches_text(&row.info_hash, &row.name, query, None)
    }

    pub(super) fn matches_missing(&self, item: &crate::engine::MissingMetainfo, query: &Query) -> bool {
        self.matches_text(&item.hash, item.name.as_deref().unwrap_or_default(), query, Some(item.id))
    }

    fn matches_text(&self, hash: &str, name: &str, query: &Query, recovery_id: Option<usize>) -> bool {
        self.search_index.matches(query, hash, name, recovery_id, || {
            (self.catalog.aliases.get(hash).map(String::as_str), self.category(hash))
        })
    }
    pub(super) fn matches(&self, row: &TorrentRow) -> bool {
        match &self.scope {
            Scope::State(filter) => filter.matches(row),
            Scope::Unassigned => self.category(&row.info_hash).is_none(),
            Scope::Category(name) => self.category(&row.info_hash) == Some(name.as_str()),
        }
    }
    pub(super) fn count(&self, scope: &Scope) -> usize {
        match scope {
            Scope::State(state) => self.states[*state as usize],
            Scope::Unassigned => self.unassigned,
            Scope::Category(name) => self.counts.get(name).copied().unwrap_or_default(),
        }
    }
    fn recount(&mut self, rows: &[TorrentRow]) {
        self.states.fill(0);
        self.counts.clear();
        self.unassigned = 0;
        for r in rows {
            for (f, _, _) in super::navigation::STATES {
                self.states[f as usize] += usize::from(f.matches(r));
            }
        }
        self.states[Filter::All as usize] += self.missing.len();
        self.states[Filter::Failed as usize] += self.missing.len();
        for hash in rows.iter().map(|r| &r.info_hash).chain(self.missing.iter().map(|r| &r.hash)) {
            if let Some(name) = self.catalog.assignments.get(hash) {
                *self.counts.entry(name.clone()).or_default() += 1;
            } else {
                self.unassigned += 1;
            }
        }
    }
    pub(super) fn edit(&mut self, dir: &Path, rows: &[TorrentRow], edit: Edit) -> Result<()> {
        if !self.readable {
            self.attempted = false;
            self.load(dir)?;
        }
        let mut next = self.catalog.clone();
        let mut scope = self.scope.clone();
        match edit {
            Edit::Alias { id, hash, name } => {
                let row = rows.iter().find(|r| r.id == id && r.info_hash == hash)
                    .context("La transferencia ya no está en la biblioteca.")?;
                if name == row.name || name.trim() == row.name {
                    next.aliases.remove(&hash);
                } else {
                    ensure!(valid_alias(&name), "Escribe un nombre válido para la biblioteca.");
                    next.aliases.insert(hash, name.trim().to_owned());
                }
            }
            Edit::Create { name, assign, folder } => {
                let name = name.trim();
                next.valid_name(name, None)?;
                next.names.insert(name.to_owned());
                next.assign(rows, assign, Some(name))?;
                next.set_folder(name, folder)?;
            }
            Edit::Update { previous, name, folder } => {
                let name = name.trim();
                ensure!(next.names.contains(&previous), "La categoría ya no existe.");
                next.valid_name(name, Some(&previous))?;
                next.names.remove(&previous);
                next.names.insert(name.to_owned());
                next.folders.remove(&previous);
                next.set_folder(name, folder)?;
                for category in next.assignments.values_mut().filter(|v| **v == previous) {
                    name.clone_into(category);
                }
                if scope == Scope::Category(previous) {
                    scope = Scope::Category(name.to_owned());
                }
            }
            Edit::Remove(name) => {
                next.names.remove(&name);
                next.folders.remove(&name);
                next.assignments.retain(|_, v| *v != name);
                if scope == Scope::Category(name) {
                    scope = Scope::default();
                }
            }
            Edit::AssignImported { hash, name } => {
                // Import completion already verified this hash in the engine. The
                // last displayed snapshot may not yet contain its row.
                ensure!(next.names.contains(&name), "La categoría ya no existe.");
                next.assignments.insert(hash, name);
            }
            Edit::Assign { hashes, name } => next.assign(rows, hashes, name.as_deref())?,
        }
        if next != self.catalog || self.dirty {
            next.save(dir)?;
        }
        self.search_index.clear();
        self.catalog = next;
        self.dirty = false;
        self.retry = None;
        self.scope = scope;
        self.recount(rows);
        Ok(())
    }

    // Reconcile on authoritative engine snapshots, including the first after a
    // crash. Only a removal from the engine clears membership, never a UI filter.
    pub(super) fn sync(&mut self, dir: &Path, rows: &[TorrentRow]) -> Result<()> {
        if !self.readable {
            self.search_index.clear();
            return Ok(());
        }
        if !self.catalog.assignments.is_empty() || !self.catalog.aliases.is_empty() || !self.search_index.is_empty() {
            let live: HashSet<_> = rows.iter().map(|r| r.info_hash.as_str())
                .chain(self.missing.iter().map(|r| r.hash.as_str())).collect();
            self.search_index.retain(&live);
            let before = self.catalog.assignments.len();
            self.catalog.assignments.retain(|hash, category| {
                live.contains(hash.as_str()) && self.catalog.names.contains(category)
            });
            self.dirty |= self.catalog.assignments.len() != before;
            let before = self.catalog.aliases.len();
            self.catalog.aliases.retain(|hash, _| live.contains(hash.as_str()));
            self.dirty |= self.catalog.aliases.len() != before;
        }
        self.recount(rows);
        if self.dirty
            && self
                .retry
                .is_none_or(|t| t.elapsed() > Duration::from_secs(5))
        {
            self.retry = Some(Instant::now());
            self.catalog.save(dir)?;
            self.dirty = false;
            self.retry = None;
        }
        Ok(())
    }
}
