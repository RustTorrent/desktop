//! Read-only searches across the manifests already in memory.

use super::TransferTarget;
use crate::path_search::{PathQuery, search_key};

pub(crate) const PAGE_SIZE: usize = 100;

#[derive(Clone, Debug)]
pub(crate) struct Hit {
    pub(crate) target: TransferTarget,
    pub(crate) index: usize,
    pub(crate) path: String,
    pub(crate) size: u64,
}

#[derive(Default, Debug)]
pub(crate) struct Matches {
    pub(crate) hits: Vec<Hit>,
    pub(crate) total: usize,
    pub(crate) unavailable: usize,
}

/// Scan in the caller's transfer order, then the torrent's original file order.
/// A blank query browses all files, skipping padding. Each result
/// keeps a weak target so the caller can revalidate the import before navigating.
pub(crate) fn find(
    targets: &[TransferTarget],
    query: &str,
    page: usize,
    cancelled: impl Fn() -> bool,
) -> Option<Matches> {
    if cancelled() {
        return None;
    }
    let query = PathQuery::new(query);
    let mut result = Matches::default();
    let browse = query.is_empty();
    let start = page.saturating_mul(PAGE_SIZE);
    for target in targets {
        if cancelled() {
            return None;
        }
        // Release the live handle before scanning. A long search must not
        // keep storage open during a removal or a change of destination.
        let metadata = target.source.upgrade()
            .filter(|h| h.id() == target.id && h.info_hash().as_string() == target.hash)
            .and_then(|h| h.with_metadata(Clone::clone).ok());
        let Some(metadata) = metadata else {
            result.unavailable += 1;
            continue;
        };
        for (index, file) in metadata.file_infos.iter().enumerate() {
            if cancelled() {
                return None;
            }
            if file.attrs.padding {
                continue;
            }
            // When browsing, even the path conversion is limited to the
            // requested page. Only count other entries for pagination.
            if !browse && !query.matches_key(&search_key(&file.relative_filename.to_string_lossy())) {
                continue;
            }
            if result.total >= start && result.hits.len() < PAGE_SIZE {
                result.hits.push(Hit {
                    target: target.clone(),
                    index,
                    path: file.relative_filename.to_string_lossy().replace('\\', "/"),
                    size: file.len,
                });
            }
            result.total += 1;
        }
    }
    (!cancelled()).then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Engine, tests::offline_options};
    use anyhow::Result;
    use std::{cell::Cell, sync::Weak};

    async fn import(engine: &Engine, name: &str, clips: usize) -> Result<TransferTarget> {
        // Select just the first file. A padding file shares the extension
        // of the unselected clips and must keep its original index.
        let mut manifest = String::from("d4:infod5:filesl");
        let folder = "Vídeos";
        for (n, file) in ["Clip.mkv.txt".to_owned(), "Clip.pad.mkv".to_owned()].into_iter()
            .chain((0..clips).map(|i| format!("Clip {i}.{}", if i % 2 == 0 { "MKV" } else { "mp4" })))
            .enumerate()
        {
            let attr = if n == 1 { "4:attr1:p" } else { "" };
            manifest.push_str(&format!(
                "d{attr}6:lengthi7e4:pathl{}:{folder}{}:{file}ee", folder.len(), file.len()
            ));
        }
        manifest.push_str(&format!(
            "e4:name{}:{name}12:piece lengthi16384e6:pieces20:abcdefghijklmnopqrstee", name.len()
        ));
        let id = engine.add_prepared(manifest.into_bytes(), None, vec![], true, Some(vec![0])).await?;
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        Ok(TransferTarget::from_handle(&handle))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pages_preserve_import_identity_and_original_indices_without_changing_file_choices() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let engine = Engine::with_options(
            temp.path().join("downloads"), temp.path().join("state"), offline_options(), &Default::default(),
        ).await?;
        let large = import(&engine, "Large", PAGE_SIZE).await?;
        let small = import(&engine, "Small", 2).await?;
        let targets = [small.clone(), large.clone()];
        let lookup = |page| find(&targets, r"videos\clip *.mkv *.MP4", page, || false).unwrap();
        let first = lookup(0);
        let second = lookup(1);
        assert_eq!((first.total, first.hits.len(), first.unavailable), (PAGE_SIZE + 2, PAGE_SIZE, 0));
        assert_eq!((second.total, second.hits.len()), (first.total, 2));
        assert!(lookup(usize::MAX).hits.is_empty());
        for (i, hit) in first.hits.iter().chain(&second.hits).enumerate() {
            let expected = if i < 2 { &small } else { &large };
            assert!(hit.target.same_instance(expected));
            let n = if i < 2 { i } else { i - 2 };
            assert_eq!((hit.index, hit.size), (n + 2, 7));
            let extension = if n % 2 == 0 { "MKV" } else { "mp4" };
            assert_eq!(hit.path, format!("Vídeos/Clip {n}.{extension}"));
        }
        for target in &targets {
            let handle = target.resolve(&engine)?;
            assert!(handle.is_paused());
            assert_eq!(handle.only_files(), Some(vec![0]));
        }
        let all = find(&targets, "", 0, || false).unwrap();
        let rest = find(&targets, " \t ", 1, || false).unwrap();
        assert_eq!((all.total, all.hits.len()), (PAGE_SIZE + 4, PAGE_SIZE));
        assert_eq!((rest.total, rest.hits.len()), (all.total, 4));
        let paths = all.hits.iter().chain(&rest.hits).map(|hit| (hit.target.id, hit.index, hit.path.clone()));
        let mut visible = Vec::new();
        for target in &targets {
            visible.extend(engine.files(target.id)?.into_iter().map(|row| (target.id, row.index, row.path)));
        }
        assert_eq!(paths.collect::<Vec<_>>(), visible);
        let unavailable = [
            TransferTarget { source: Weak::new(), ..small.clone() },
            TransferTarget { id: large.id, ..small.clone() },
            TransferTarget { hash: large.hash.clone(), ..small.clone() },
            small,
        ];
        let partial = find(&unavailable, "*.mp4", 0, || false).unwrap();
        assert_eq!((partial.total, partial.unavailable), (1, 3));
        // Cancel inside one manifest, even when browsing or nothing matches.
        for query in ["", "*.mkv", "no matches"] {
            let calls = Cell::new(0);
            assert!(find(std::slice::from_ref(&large), query, 0, || {
                calls.set(calls.get() + 1);
                calls.get() == 20
            }).is_none());
            assert_eq!(calls.get(), 20);
        }
        engine.stop().await;
        Ok(())
    }
}
