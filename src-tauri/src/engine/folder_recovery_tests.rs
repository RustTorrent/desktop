use super::{tests::offline_options, *};
use sha1w::{ISha1, Sha1};

const PIECE: usize = 16 * 1024;

struct Transfer {
    engine: Engine,
    id: usize,
    hash: String,
    destination: PathBuf,
    backup: PathBuf,
    a: Vec<u8>,
    b: Vec<u8>,
}

impl Transfer {
    async fn new(root: &Path, paused: bool) -> Result<Self> {
        // The second piece crosses a.wav and b.wav. The last piece consists
        // of five bytes from b.wav followed by four virtual padding bytes.
        let a: Vec<u8> = (0..PIECE + 3).map(|i| (i % 251) as u8).collect();
        let b: Vec<u8> = (0..2 * PIECE + 2).map(|i| (i % 173) as u8).collect();
        let mut torrent = format!(
            "d4:infod5:filesld6:lengthi{}e4:pathl5:a.wavee\
             d6:lengthi{}e4:pathl5:b.waveed4:attr1:p6:lengthi4e4:pathl4:.pad1:4eee\
             4:name5:Atlas12:piece lengthi{PIECE}e6:pieces80:",
            a.len(),
            b.len(),
        )
        .into_bytes();
        for piece in [a.as_slice(), b.as_slice(), &[0; 4]].concat().chunks(PIECE) {
            let mut hash = Sha1::new();
            hash.update(piece);
            torrent.extend_from_slice(&hash.finish());
        }
        torrent.extend_from_slice(b"ee");
        let hash = librqbit::torrent_from_bytes(&torrent)?
            .info_hash
            .as_string();
        let engine = Engine::with_options(
            root.join("downloads"),
            root.join("state"),
            offline_options(),
            &Default::default(),
        )
        .await?;
        let destination = engine.default_folder().join(&hash);
        let backup = root.join("backup");
        for folder in [&destination, &backup] {
            fs::create_dir_all(folder)?;
            fs::write(folder.join("a.wav"), &a)?;
            fs::write(folder.join("b.wav"), &b)?;
        }
        let id = engine
            .add_prepared(torrent, None, vec![], paused, None)
            .await?;
        engine.handle(id)?.wait_until_initialized().await?;
        Ok(Self {
            engine,
            id,
            hash,
            destination,
            backup,
            a,
            b,
        })
    }

    async fn recover(&self) -> Result<RecheckResult> {
        self.engine
            .recover_from_folder(self.id, &self.hash, self.backup.clone())
            .await
    }

    async fn recover_file(&self, index: usize, path: &Path) -> Result<RecheckResult> {
        self.engine.recover_from_file_controlled(
            self.engine.handle(self.id)?, index, path.into(), LocalCheckControl::default(),
        ).await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn renamed_file_recovers_matching_ranges_without_importing_neighbours() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let t = Transfer::new(temp.path(), true).await?;
    let a = t.destination.join("a.wav");
    let b = t.destination.join("b.wav");
    let source = t.backup.join("unlabelled take.bin");
    let mut damaged_a = t.a.clone();
    damaged_a[0] ^= 255;
    damaged_a[PIECE] ^= 255;
    let mut damaged_b = t.b.clone();
    for i in [0, PIECE, 2 * PIECE + 1] {
        damaged_b[i] ^= 255;
    }
    fs::write(&a, &damaged_a)?;
    fs::write(&b, &damaged_b)?;
    t.engine.set_file_priorities(t.id, &t.hash, vec![1], FilePriority::High).await?;
    let revision = t.engine.selection_revision();
    let wanted = t.engine.handle(t.id)?.only_files();

    // Neither correctly named neighbour in the backup may supplement the
    // explicitly chosen file. The bad local a.wav blocks the shared piece,
    // and the short source lacks the last five bytes before virtual padding.
    let short = &t.b[..2 * PIECE - 3];
    fs::write(&source, short)?;
    let first = t.recover_file(1, &source).await?;
    assert_eq!(first.copied_bytes, PIECE as u64);
    assert_eq!(first.verified_bytes, PIECE as u64);
    damaged_b[PIECE] = t.b[PIECE];
    assert_eq!(fs::read(&b)?, damaged_b);
    assert_eq!(fs::read(&a)?, damaged_a);
    assert_eq!(fs::read(&source)?, short);

    // The chooser also accepts a renamed sibling of the target. Its bad
    // first byte prevents repairing the shared piece, but padding is valid.
    let sibling = t.destination.join("second take");
    let mut backup = t.b.clone();
    backup[0] ^= 128;
    fs::write(&sibling, &backup)?;
    damaged_a[PIECE] = t.a[PIECE];
    fs::write(&a, &damaged_a)?;
    let second = t.recover_file(1, &sibling).await?;
    assert_eq!(second.copied_bytes, 5);
    damaged_b[2 * PIECE + 1] = t.b[2 * PIECE + 1];
    assert_eq!(fs::read(&b)?, damaged_b);
    assert_eq!(fs::read(&sibling)?, backup);
    fs::write(&sibling, &t.b)?;
    let last = t.recover_file(1, &sibling).await?;
    assert_eq!(last.copied_bytes, (PIECE - 3) as u64);
    assert_eq!(fs::read(&b)?, t.b);
    assert_eq!(fs::read(&a)?, damaged_a);
    assert!(!t.destination.join(".pad").exists());
    assert_eq!(t.recover_file(1, &sibling).await?.copied_bytes, 0);
    let handle = t.engine.handle(t.id)?;
    assert_eq!(wanted, handle.only_files());
    assert_eq!(handle.file_priority(1), FilePriority::High);
    assert_eq!(t.engine.selection_revision(), revision);
    assert!(handle.is_paused());
    t.engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn file_recovery_rejects_aliases_and_ineligible_members_before_revoking_readers() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let t = Transfer::new(temp.path(), true).await?;
    let b = t.destination.join("b.wav");
    let source = t.backup.join("b.wav");
    let (_, reader) = t.engine.observed_media_url(t.id, 0, &t.hash).await?;
    let mut damaged = t.b.clone();
    damaged[0] ^= 255;
    fs::write(&b, &damaged)?;
    for (index, path) in [(1, &b), (1, &t.backup), (2, &source), (usize::MAX, &source)] {
        assert!(t.recover_file(index, path).await.is_err());
        assert!(!reader.revoked());
    }
    let alias = temp.path().join("alias.wav");
    fs::hard_link(&b, &alias)?;
    assert!(t.recover_file(1, &alias).await.is_err());
    fs::remove_file(&alias)?;
    #[cfg(target_os = "linux")]
    {
        std::os::unix::fs::symlink(&source, &alias)?;
        assert!(t.recover_file(1, &alias).await.is_err());
    }
    assert!(!reader.revoked());
    t.engine.set_files_wanted(t.id, &t.hash, vec![1], false).await?;
    let expected = t.engine.handle(t.id)?;
    assert!(t.recover_file(1, &source).await.is_err());
    assert!(expected.is_paused());
    assert_eq!(fs::read(&b)?, damaged);
    assert!(!reader.revoked());
    let torrent = expected.with_metadata(|meta| meta.torrent_bytes.to_vec())?;
    t.engine.remove(t.id).await?;
    let replacement = t.engine.session.add_torrent(AddTorrent::from_bytes(torrent), Some(AddTorrentOptions {
        preferred_id: Some(t.id),
        output_folder: Some(t.destination.to_str().unwrap().into()),
        paused: true,
        overwrite: true,
        ..Default::default()
    })).await?.into_handle().unwrap();
    replacement.wait_until_initialized().await?;
    assert_eq!(replacement.id(), expected.id());
    assert_eq!(replacement.info_hash(), expected.info_hash());
    assert!(!Arc::ptr_eq(&replacement, &expected));
    assert!(t.engine.recover_from_file_controlled(expected, 1, source, LocalCheckControl::default()).await.is_err());
    assert_eq!(fs::read(&b)?, damaged);
    t.engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn file_recovery_detects_replaced_source_while_parked_before_writing() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let t = Transfer::new(temp.path(), true).await?;
    let source = t.backup.join("b.wav");
    let b = t.destination.join("b.wav");
    let mut damaged = t.b.clone();
    damaged[0] ^= 255;
    fs::write(&b, &damaged)?;
    let control = LocalCheckControl::default();
    control.set_paused(true);
    let worker = t.engine.recover_from_file_controlled(t.engine.handle(t.id)?, 1, source.clone(), control.clone());
    let replace = async {
        let parked = tokio::time::timeout(Duration::from_secs(10), async {
            while control.state() != LocalCheckState::Paused {
                tokio::task::yield_now().await;
            }
        }).await;
        let result = (|| -> Result<()> {
            parked?;
            fs::rename(&source, t.backup.join("moved.wav"))?;
            fs::write(&source, &t.b)?;
            Ok(())
        })();
        control.set_paused(false);
        result
    };
    let (report, replaced) = tokio::join!(worker, replace);
    replaced?;
    assert!(report.is_err());
    assert_eq!(fs::read(&b)?, damaged);
    assert_eq!(fs::read(&source)?, t.b);
    assert!(t.engine.handle(t.id)?.is_paused());
    assert_eq!(t.engine.piece_map(t.id, &t.hash, None)?.unwrap().verified, 3);
    t.engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn overlapping_folders_and_stale_selections_leave_the_existing_reader_in_place() -> Result<()>
{
    let temp = tempfile::tempdir()?;
    let t = Transfer::new(temp.path(), true).await?;
    let handle = t.engine.handle(t.id)?;
    let (_, reader) = t.engine.observed_media_url(t.id, 0, &t.hash).await?;
    let nested = t.destination.join("nested");
    fs::create_dir(&nested)?;
    let parent = t.destination.parent().unwrap();
    let stale_hash = "0".repeat(40);
    let mut damaged = t.b.clone();
    damaged[0] ^= 255;
    fs::write(t.destination.join("b.wav"), &damaged)?;

    for (id, hash, folder) in [
        (t.id, &t.hash, t.destination.as_path()),
        (t.id, &t.hash, parent),
        (t.id, &t.hash, nested.as_path()),
        (t.id, &stale_hash, t.backup.as_path()),
        (usize::MAX, &t.hash, t.backup.as_path()),
    ] {
        let result = t
            .engine
            .recover_from_folder(id, hash, folder.to_owned())
            .await;
        assert!(result.is_err(), "accepted {folder:?} for {id}/{hash}");
        assert!(handle.is_paused());
        assert!(!reader.revoked());
        assert_eq!(
            t.engine.piece_map(t.id, &t.hash, None)?.unwrap().verified,
            4
        );
        assert_eq!(fs::read(t.destination.join("b.wav"))?, damaged);
    }
    t.engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn copies_only_verified_pieces_across_files_and_counts_physical_bytes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let t = Transfer::new(temp.path(), true).await?;
    let a = t.destination.join("a.wav");
    let b = t.destination.join("b.wav");
    let mut previous_a = t.a.clone();
    previous_a[3] ^= 255;
    fs::write(&a, &previous_a)?;
    t.engine.recheck(t.id, &t.hash).await?;
    let modified = [fs::metadata(&a)?.modified()?, fs::metadata(&b)?.modified()?];

    // Fix the first piece and damage three others externally, preserving the
    // file timestamps. The old have map now disagrees in both directions.
    let mut damaged_a = t.a.clone();
    damaged_a[PIECE + 1] ^= 255;
    let mut damaged_b = t.b.clone();
    for i in [13, PIECE, 2 * PIECE + 1] {
        damaged_b[i] ^= 255;
    }
    fs::write(&a, &damaged_a)?;
    fs::write(&b, &damaged_b)?;
    for (path, time) in [(&a, modified[0]), (&b, modified[1])] {
        fs::OpenOptions::new()
            .write(true)
            .open(path)?
            .set_modified(time)?;
    }
    let mut donor_b = t.b.clone();
    donor_b[PIECE + 10] ^= 255;
    fs::write(t.backup.join("b.wav"), &donor_b)?;
    fs::write(t.backup.join("unrelated.txt"), b"keep")?;

    let result = t.recover().await?;
    assert_eq!(result.copied_bytes, (PIECE + 5) as u64);
    assert_eq!(result.verified_bytes, (2 * PIECE + 9) as u64);
    assert_eq!(
        (result.recovered_bytes, result.lost_bytes),
        (PIECE as u64, PIECE as u64)
    );
    let mut expected_b = t.b.clone();
    expected_b[PIECE] ^= 255;
    assert_eq!(fs::read(&a)?, t.a);
    assert_eq!(fs::read(&b)?, expected_b);
    assert_eq!(fs::read(t.backup.join("a.wav"))?, t.a);
    assert_eq!(fs::read(t.backup.join("b.wav"))?, donor_b);
    assert_eq!(fs::read(t.backup.join("unrelated.txt"))?, b"keep");
    assert!(!t.destination.join("unrelated.txt").exists());
    assert!(!t.destination.join(".pad").exists());
    assert!(!t.backup.join(".pad").exists());
    let map = t.engine.piece_map(t.id, &t.hash, None)?.unwrap();
    assert_eq!(
        (map.count, map.verified, map.readable_prefix),
        (4, 3, (2 * PIECE) as u64)
    );
    let repeat = t.recover().await?;
    assert_eq!(
        (
            repeat.copied_bytes,
            repeat.recovered_bytes,
            repeat.lost_bytes
        ),
        (0, 0, 0)
    );
    assert_eq!(repeat.verified_bytes, result.verified_bytes);
    let unrelated = temp.path().join("unrelated folder");
    fs::create_dir(&unrelated)?;
    fs::write(unrelated.join("notes.txt"), b"keep")?;
    let no_match = t
        .engine
        .recover_from_folder(t.id, &t.hash, unrelated.clone())
        .await?;
    assert_eq!(no_match.copied_bytes, 0);
    assert_eq!(fs::read(unrelated.join("notes.txt"))?, b"keep");
    assert_eq!(fs::read(&b)?, expected_b);
    assert!(t.engine.handle(t.id)?.is_paused());
    t.engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_shared_piece_uses_skipped_bytes_in_place_and_never_creates_a_skipped_file() -> Result<()>
{
    let temp = tempfile::tempdir()?;
    let t = Transfer::new(temp.path(), true).await?;
    t.engine
        .set_files_wanted(t.id, &t.hash, vec![1], false)
        .await?;
    t.engine
        .set_file_priorities(t.id, &t.hash, vec![0], FilePriority::High)
        .await?;
    let revision = t.engine.selection_revision();
    let a = t.destination.join("a.wav");
    let b = t.destination.join("b.wav");
    fs::remove_file(&b)?;
    let mut damaged_a = t.a.clone();
    damaged_a[2] ^= 255;
    damaged_a[PIECE] ^= 255;
    fs::write(&a, &damaged_a)?;

    let partial = t.recover().await?;
    assert_eq!(partial.copied_bytes, PIECE as u64);
    assert_eq!(partial.verified_bytes, PIECE as u64);
    assert_eq!(partial.changed_files, [
        RecheckFileChange { file_index: 0, lost_bytes: 3, recovered_bytes: 0 },
        RecheckFileChange { file_index: 1, lost_bytes: t.b.len() as u64, recovered_bytes: 0 },
    ]);
    // The torrent total also includes four virtual padding bytes in its last piece.
    assert_eq!(partial.lost_bytes, (t.b.len() + 3 + 4) as u64);
    damaged_a[2] = t.a[2];
    assert_eq!(fs::read(&a)?, damaged_a);
    assert!(!b.exists());
    assert_eq!(fs::read(t.backup.join("b.wav"))?, t.b);

    // Only the selected file is present in the backup on the second pass.
    // Extra data in the skipped destination file must survive unchanged.
    fs::remove_file(t.backup.join("b.wav"))?;
    let mut skipped = t.b.clone();
    skipped.extend_from_slice(b"outside the manifest");
    fs::write(&b, &skipped)?;
    let modified = fs::metadata(&b)?.modified()?;
    let rest = t.recover().await?;
    assert_eq!(rest.copied_bytes, 3);
    assert_eq!(rest.changed_files, [
        RecheckFileChange { file_index: 0, lost_bytes: 0, recovered_bytes: 3 },
        RecheckFileChange { file_index: 1, lost_bytes: 0, recovered_bytes: t.b.len() as u64 },
    ]);
    assert_eq!(fs::read(&a)?, t.a);
    assert_eq!(fs::read(&b)?, skipped);
    assert_eq!(fs::metadata(&b)?.modified()?, modified);
    assert!(!t.backup.join("b.wav").exists());
    let map = t.engine.piece_map(t.id, &t.hash, Some(0))?.unwrap();
    assert_eq!(map.readable_prefix, t.a.len() as u64);
    let handle = t.engine.handle(t.id)?;
    assert!(handle.is_paused());
    assert_eq!(handle.only_files(), Some(vec![0]));
    assert_eq!(handle.file_priority(0), FilePriority::High);
    assert_eq!(t.engine.selection_revision(), revision);
    t.engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_short_or_missing_donor_file_can_be_supplied_by_the_matching_local_span() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let t = Transfer::new(temp.path(), true).await?;
    let a = t.destination.join("a.wav");
    let b = t.destination.join("b.wav");
    let mut damaged_a = t.a.clone();
    damaged_a[PIECE] ^= 255;
    fs::write(&a, &damaged_a)?;
    fs::write(t.backup.join("b.wav"), b"xx")?;
    let restored_a = t.recover().await?;
    assert_eq!(restored_a.copied_bytes, 3);
    assert_eq!(fs::read(&a)?, t.a);
    assert_eq!(fs::read(&b)?, t.b);
    assert_eq!(fs::read(t.backup.join("b.wav"))?, b"xx");

    fs::remove_file(t.backup.join("a.wav"))?;
    fs::write(t.backup.join("b.wav"), &t.b)?;
    let mut damaged_b = t.b.clone();
    damaged_b[0] ^= 255;
    fs::write(&b, &damaged_b)?;
    let restored_b = t.recover().await?;
    assert_eq!(restored_b.copied_bytes, (PIECE - 3) as u64);
    assert_eq!(fs::read(&b)?, t.b);
    assert_eq!(fs::read(&a)?, t.a);
    assert!(!t.backup.join("a.wav").exists());
    t.engine.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_unreadable_donor_aborts_the_shared_piece_and_allows_an_active_retry() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let t = Transfer::new(temp.path(), false).await?;
    let a = t.destination.join("a.wav");
    let b = t.destination.join("b.wav");
    let mut damaged_a = t.a.clone();
    let mut damaged_b = t.b.clone();
    damaged_a[PIECE] ^= 255;
    damaged_b[0] ^= 255;
    fs::write(&a, &damaged_a)?;
    fs::write(&b, &damaged_b)?;
    let donor = t.backup.join("b.wav");
    let outside = temp.path().join("outside.wav");
    fs::rename(&donor, &outside)?;
    fs::hard_link(&outside, &donor)?;
    assert!(t.recover().await.is_err());
    assert_eq!(fs::read(&a)?, damaged_a);
    assert_eq!(fs::read(&b)?, damaged_b);
    assert_eq!(fs::read(&outside)?, t.b);
    fs::remove_file(&donor)?;
    fs::copy(&outside, &donor)?;
    #[cfg(windows)]
    {
        let locked = fs::OpenOptions::new().read(true).write(true).open(&donor)?;
        fs2::FileExt::lock_exclusive(&locked)?;
        assert!(t.recover().await.is_err());
        assert_eq!(fs::read(&a)?, damaged_a);
        assert_eq!(fs::read(&b)?, damaged_b);
    }
    let result = t.recover().await?;
    assert_eq!(result.copied_bytes, PIECE as u64);
    assert_eq!(fs::read(&a)?, t.a);
    assert_eq!(fs::read(&b)?, t.b);
    assert!(!t.engine.handle(t.id)?.is_paused());
    t.engine.stop().await;
    Ok(())
}
