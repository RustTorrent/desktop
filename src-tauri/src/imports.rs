use std::{path::Path, sync::Arc};

mod magnet;
mod storage;
pub(crate) use magnet::{MagnetIssue, magnet_identity, parse_magnet};
pub(crate) use storage::{CoveredFile, DownloadLayout, StorageDemand};

/// Upper bound on a pasted list in both local lookup and the magnet review.
pub(crate) const MAX_LINK_PASTE_BYTES: usize = 256 * 1024;

use tokio::io::AsyncReadExt;

use crate::{engine::MAX_TORRENT_BYTES, message};

/// Move embedded tracker URLs into the explicit editor, keeping other magnet
/// parameters in their original encoding. If a tracker cannot round-trip
/// through that editor, leave the original draft available for direct editing.
pub(crate) fn editable_magnet_trackers(input: &str, extra: &str) -> Option<(String, String)> {
    let input = input.trim();
    let magnet = url::Url::parse(input).ok()?;
    if magnet.scheme() != "magnet" {
        return None;
    }
    let (main, fragment) = input
        .split_once('#')
        .map_or((input, None), |(main, rest)| (main, Some(rest)));
    let (scheme, query) = main.split_once('?')?;
    let mut retained = Vec::new();
    let mut trackers = Vec::new();
    for pair in query.split('&') {
        let Some((key, value)) = url::form_urlencoded::parse(pair.as_bytes()).next() else {
            retained.push(pair);
            continue;
        };
        if key == "tr" {
            if value.is_empty() || value.chars().any(|c| c.is_control() || c.is_whitespace()) {
                return None;
            }
            trackers.push(value.into_owned());
        } else {
            retained.push(pair);
        }
    }
    if trackers.is_empty() {
        return Some((input.to_owned(), extra.to_owned()));
    }
    trackers.extend(extra.lines().map(str::to_owned));
    let urls = crate::trackers::parse_selection(trackers, &[]).ok()?;
    let mut link = format!("{scheme}?{}", retained.join("&"));
    if let Some(suffix) = fragment {
        link.push('#');
        link.push_str(suffix);
    }
    let lines = urls.iter().map(|u| u.as_str()).collect::<Vec<_>>().join("\n");
    Some((link, lines))
}

pub(crate) fn attach_trackers(magnet: String, extra: Vec<String>) -> Result<String, String> {
    if extra.is_empty() {
        return Ok(magnet);
    }
    let mut magnet =
        url::Url::parse(magnet.trim()).map_err(|_| "El enlace magnet no es válido.")?;
    if magnet.scheme() != "magnet" {
        return Err("Introduce un enlace magnet.".into());
    }
    let mut existing = magnet
        .query_pairs()
        .filter(|(k, _)| k == "tr")
        .filter_map(|(_, v)| url::Url::parse(&v).ok())
        .collect::<std::collections::HashSet<_>>();
    for tracker in crate::trackers::parse_selection(extra, &[]).map_err(message)? {
        if existing.insert(tracker.clone()) {
            magnet.query_pairs_mut().append_pair("tr", tracker.as_str());
        }
    }
    Ok(magnet.into())
}

#[derive(Clone, Debug)]
pub(crate) struct PreviewFile {
    pub index: usize,
    pub path: String,
    pub bytes: u64,
}

pub(crate) struct ImportPreview {
    pub title: String,
    pub hash: String,
    pub files: Vec<PreviewFile>,
    pub layout: DownloadLayout,
}

pub(crate) fn parse_torrent(bytes: &[u8]) -> Result<librqbit::TorrentMetaV1<librqbit::ByteBuf<'_>>, String> {
    if bytes.len() > MAX_TORRENT_BYTES {
        return Err("El archivo .torrent supera el límite de 16 MiB.".into());
    }
    librqbit::torrent_from_bytes(bytes).map_err(|_| "El archivo .torrent no es válido.".into())
}

#[cfg(test)]
pub(crate) fn preview(bytes: &[u8]) -> Result<ImportPreview, String> {
    preview_metadata(parse_torrent(bytes)?)
}

pub(crate) fn preview_metadata(
    torrent: librqbit::TorrentMetaV1<librqbit::ByteBuf<'_>>,
) -> Result<ImportPreview, String> {
    let hash = torrent.info_hash;
    let info = torrent.info.data;
    let sizes = info.length.into_iter().chain(info.files.iter().flatten().map(|file| file.length));
    if !matches_piece_table(sizes, info.piece_length, info.pieces.0.len()) {
        return Err("Los metadatos de este torrent no son válidos.".into());
    }
    let info = info
        .validate()
        .map_err(|_| "Los metadatos de este torrent no son válidos.")?;
    let title = info
        .name()
        .map(|n| n.into_owned())
        .unwrap_or_else(|| hash.as_string());
    let piece = u64::from(info.lengths().default_piece_length());
    let total = info.lengths().total_length();
    let mut layout = DownloadLayout::default();
    let mut files = Vec::new();
    let mut names = std::collections::HashSet::new();
    for (index, entry) in info.iter_file_details_ext().enumerate() {
        let file = entry.details;
        if file.attrs().padding {
            layout.push_padding();
            continue;
        }
        // The preflight may inspect these paths before the engine creates storage.
        // Use the engine's component rules and the same librqbit filename decoder.
        if file.attrs().symlink {
            return Err("El torrent contiene enlaces simbólicos".into());
        }
        for component in file.filename.iter_components() {
            crate::engine::check_component(&component).map_err(message)?;
        }
        let path: Arc<Path> = file.filename.to_pathbuf().into();
        if !names.insert(path.to_string_lossy().to_lowercase()) {
            return Err("El torrent contiene nombres de archivo duplicados".into());
        }
        files.push(PreviewFile { index, path: path.to_string_lossy().replace('\\', "/"), bytes: file.len });
        let first = u64::from(entry.pieces.start) * piece;
        let end = (u64::from(entry.pieces.end) * piece).min(total);
        layout.push(path, entry.offset..entry.offset + file.len, first..end);
    }
    if files.is_empty() {
        return Err("El torrent no contiene archivos descargables.".into());
    }
    Ok(ImportPreview { title, hash: hash.as_string(), files, layout })
}

pub(crate) fn matches_piece_table(mut sizes: impl Iterator<Item = u64>, piece_size: u32, table_bytes: usize) -> bool {
    let Some(total) = sizes.try_fold(0u64, u64::checked_add) else { return false };
    if total == 0 || piece_size == 0 || !table_bytes.is_multiple_of(20) { return false; }
    let pieces = total.div_ceil(u64::from(piece_size));
    pieces <= u64::from(u32::MAX) && usize::try_from(pieces).ok() == Some(table_bytes / 20)
}

pub(crate) async fn read_torrent_file(path: &Path) -> Result<(String, Vec<u8>), String> {
    let name = path
        .file_name()
        .ok_or("Elige un archivo .torrent.")?
        .to_string_lossy()
        .into_owned();
    let mut options = tokio::fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    let file = options
        .open(path)
        .await
        .map_err(|e| format!("No se pudo abrir «{name}». {e}"))?;
    let metadata = file.metadata().await.map_err(message)?;
    if !metadata.is_file() {
        return Err(format!("«{name}» debe ser un archivo .torrent."));
    }
    if metadata.len() > MAX_TORRENT_BYTES as u64 {
        return Err("El archivo .torrent supera el límite de 16 MiB.".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_TORRENT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(message)?;
    if bytes.len() > MAX_TORRENT_BYTES {
        return Err("El archivo .torrent supera el límite de 16 MiB.".into());
    }
    Ok((name, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn generated_piece_hashes_cover_the_payload_even_when_one_file_is_empty() -> anyhow::Result<()> {
        use sha1w::{ISha1, Sha1};
        let dir = tempfile::tempdir()?;
        let a = dir.path().join("a.bin");
        let b = dir.path().join("b.bin");
        let spawner = librqbit::spawn_utils::BlockingSpawner::new(1);
        let piece = 16 * 1024;
        // Exercise both possible positions of the empty file, regardless of directory order.
        for (data, empty) in [(&a, &b), (&b, &a)] {
            std::fs::write(empty, [])?;
            for length in [piece, piece + 3] {
                let payload = vec![29u8; length];
                std::fs::write(data, &payload)?;
                let options = librqbit::CreateTorrentOptions { piece_length: Some(piece as u32), ..Default::default() };
                let torrent = librqbit::create_torrent(dir.path(), options, &spawner).await?;
                let hashes: Vec<u8> = payload.chunks(piece).flat_map(|chunk| {
                    let mut hash = Sha1::new();
                    hash.update(chunk);
                    hash.finish()
                }).collect();
                assert_eq!(torrent.meta.info.data.pieces.0.as_ref(), hashes.as_slice());
                assert_eq!(preview(&torrent.as_bytes()?).unwrap().files.len(), 2);
            }
        }
        Ok(())
    }

    #[test]
    fn piece_table_matches_the_checked_total_including_empty_files() {
        assert!(matches_piece_table([8, 0, 8].into_iter(), 16, 20));
        assert!(matches_piece_table([8, 0, 9].into_iter(), 16, 40));
        assert!(!matches_piece_table([8, 9].into_iter(), 16, 20));
        assert!(!matches_piece_table([8, 8].into_iter(), 16, 21));
        assert!(!matches_piece_table([0, 0].into_iter(), 16, 0));
        assert!(!matches_piece_table([1].into_iter(), 0, 20));
        assert!(!matches_piece_table([u64::MAX, 1].into_iter(), 16, 20));
        assert!(!matches_piece_table([u64::from(u32::MAX) + 1].into_iter(), 1, 20));
    }

    #[test]
    fn editing_embedded_trackers_preserves_the_magnet_and_replaces_the_first_tracker() {
        let magnet = "magnet:?xt=urn:btih:deadbeef&%74r=https%3A%2F%2Fdenied.test%2Fa%3Fk%3D%252B&x.pe=127.0.0.1%3A123&dn=A+B&xt=urn%3Abtmh%3A1234&tr=udp%3A%2F%2Fsecond.test%3A6969&xs=keep%2fCase#keep";
        let (link, lines) = editable_magnet_trackers(magnet, "https://third.test/a").unwrap();
        assert_eq!(link, "magnet:?xt=urn:btih:deadbeef&x.pe=127.0.0.1%3A123&dn=A+B&xt=urn%3Abtmh%3A1234&xs=keep%2fCase#keep");
        assert_eq!(lines, "https://denied.test/a?k=%2B\nudp://second.test:6969\nhttps://third.test/a");
        let merged =
            attach_trackers(link.clone(), lines.lines().map(str::to_owned).collect()).unwrap();
        let parsed = url::Url::parse(&merged).unwrap();
        let after: Vec<_> = parsed.query_pairs()
            .filter(|(k, _)| k == "tr")
            .map(|(_, v)| v.into_owned())
            .collect();
        assert_eq!(after, lines.lines().collect::<Vec<_>>());
        let corrected = attach_trackers(link, vec!["https://correct.test/a".into()]).unwrap();
        assert!(!corrected.contains("denied.test"));
        assert!(corrected.contains("127.0.0.1%3A123"));
        assert!(corrected.ends_with("#keep"));
    }

    #[test]
    fn editing_does_not_split_a_single_tracker_into_additional_sources() {
        let link = "magnet:?xt=urn:btih:deadbeef";
        assert_eq!(editable_magnet_trackers(link, "").unwrap(), (link.into(), String::new()));
        for value in ["https://first.test/a%0Ahttps://unrelated.test/a", "udp://tracker.test", ""] {
            assert!(editable_magnet_trackers(&format!("{link}&tr={value}"), "").is_none());
        }
    }

    #[test]
    fn tracker_ownership_follows_the_v1_info_hash_instead_of_the_display_name() {
        let hash = "0123456789abcdef0123456789abcdef01234567";
        let original = format!("magnet:?xt=urn:btih:{hash}&dn=Album");
        let changed = format!(
            "magnet:?dn=Folder&tr=https://another.test/a&xt=urn:btih:{}",
            hash.to_uppercase()
        );
        assert!(magnet_identity(&original).is_some());
        assert_eq!(magnet_identity(&original), magnet_identity(&changed));
        let other_torrent = original.replace(hash, &"1".repeat(40));
        assert_ne!(magnet_identity(&original), magnet_identity(&other_torrent));
        assert_eq!(magnet_identity("https://example.test/download"), None);
    }

    #[test]
    fn magnet_trackers_preserve_existing_params_and_announce_tokens() {
        let magnet = "magnet:?xt=urn:btih:deadbeef&tr=https%3A%2F%2Fexample.test%2Fannounce&x.pe=127.0.0.1%3A6000";
        let extra = "https://second.test/announce?k=one&v=two";
        let merged = attach_trackers(
            magnet.into(),
            vec!["https://example.test/announce".into(), extra.into()],
        )
        .unwrap();
        let result = url::Url::parse(&merged).unwrap();
        assert_eq!(
            result
                .query_pairs()
                .filter(|(k, _)| k == "tr")
                .map(|(_, v)| v.into_owned())
                .collect::<Vec<_>>(),
            vec!["https://example.test/announce", extra]
        );
        assert!(
            result
                .query_pairs()
                .any(|(k, v)| k == "x.pe" && v == "127.0.0.1:6000")
        );
        assert!(attach_trackers(magnet.into(), vec!["udp://tracker.test".into()]).is_err());
    }
}
