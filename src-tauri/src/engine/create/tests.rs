use super::*;

fn inspect(path: &Path) -> Plan {
    scan(path, &AtomicBool::new(false), |_| {}).unwrap()
}

fn encode(plan: &Plan) -> Result<Vec<u8>, Error> {
    build(plan, None, false, &[], &AtomicBool::new(false), |_| {})
}

fn hash(bytes: &[u8]) -> [u8; 20] {
    let mut digest = Sha1::new();
    digest.update(bytes);
    digest.finish()
}

#[test]
fn folder_manifest_is_relative_ordered_and_verified_across_empty_files() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("Álbum");
    let sub = source.join("Disc 2");
    fs::create_dir_all(&sub).unwrap();
    fs::create_dir(source.join(".drafts")).unwrap();
    fs::write(source.join(".drafts/unpublished"), b"secret").unwrap();
    fs::write(source.join(".env"), b"secret").unwrap();
    let a = vec![21; MIN_PIECE as usize - 7];
    fs::write(source.join("A.bin"), &a).unwrap();
    fs::write(source.join("B.bin"), []).unwrap();
    fs::write(source.join("Z.bin"), []).unwrap();
    let cancel = AtomicBool::new(false);
    for tail in [0, 13] {
        let b = vec![31; 7 + MIN_PIECE as usize + tail];
        fs::write(sub.join("Música.flac"), &b).unwrap();
        let plan = inspect(&source);
        assert!(plan.directory);
        assert_eq!(plan.skipped, 2);
        assert_eq!(plan.file(2), ("Disc 2/Música.flac", b.len() as u64));
        assert_eq!(plan.files().collect::<Vec<_>>(), [
            ("A.bin", a.len() as u64), ("B.bin", 0),
            ("Disc 2/Música.flac", b.len() as u64), ("Z.bin", 0),
        ]);
        let mut previous = Progress::default();
        let bytes = build(&plan, Some(MIN_PIECE), false, &[], &cancel, |sample| {
            assert!(sample.bytes >= previous.bytes && sample.files >= previous.files);
            previous = sample;
        }).unwrap();
        assert_eq!(previous, Progress { files: 4, bytes: plan.total });
        assert_eq!(bytes, encode(&inspect(&source)).unwrap());
        let parent = tmp.path().file_name().unwrap().to_str().unwrap().as_bytes();
        assert!(!bytes.windows(parent.len()).any(|w| w == parent));
        let parsed = librqbit::torrent_from_bytes(&bytes).unwrap();
        assert!(!parsed.info.data.private && parsed.info.data.length.is_none());
        assert_eq!(parsed.info.data.piece_length, MIN_PIECE);
        let stream = [a.as_slice(), b.as_slice()].concat();
        let expected = stream.chunks(MIN_PIECE as usize).flat_map(hash).collect::<Vec<_>>();
        assert_eq!(parsed.info.data.pieces.0, expected.as_slice());
        let preview = crate::imports::preview(&bytes).unwrap();
        assert_eq!(preview.title, "Álbum");
        assert_eq!(preview.files.iter().map(|f| (f.path.as_str(), f.bytes)).collect::<Vec<_>>(),
            plan.files().collect::<Vec<_>>());
    }
}

#[cfg(windows)]
#[test]
fn windows_hidden_items_are_excluded_even_if_the_name_looks_ordinary() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN;
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("Files");
    fs::create_dir(&source).unwrap();
    let hidden = source.join("quiet.txt");
    let file = fs::OpenOptions::new().write(true).create_new(true)
        .attributes(FILE_ATTRIBUTE_HIDDEN.0).open(&hidden).unwrap();
    file.set_len(99).unwrap();
    drop(file);
    fs::write(source.join("public"), b"a").unwrap();
    let plan = inspect(&source);
    assert_eq!(plan.skipped, 1);
    assert_eq!(plan.total, 1);
    assert_eq!(plan.files().collect::<Vec<_>>(), [("public", 1)]);
    let bytes = encode(&plan).unwrap();
    assert!(!bytes.windows(9).any(|w| w == b"quiet.txt"));
}

#[cfg(target_os = "linux")]
#[test]
fn names_must_remain_distinct_on_windows() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("Source");
    fs::create_dir_all(source.join("Audio")).unwrap();
    fs::write(source.join("Audio/track"), b"a").unwrap();
    fs::write(source.join("audio"), b"b").unwrap();
    assert_eq!(scan(&source, &AtomicBool::new(false), |_| {}).unwrap_err(), Error::UnsafePath);
}

#[test]
fn single_file_matches_the_canonical_v1_dictionary_and_honors_privacy() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("Ocean.mp4");
    let data = b"abc";
    fs::write(&source, data).unwrap();
    let plan = inspect(&source);
    assert!(!plan.directory);
    let public = encode(&plan).unwrap();
    let parsed = librqbit::torrent_from_bytes(&public).unwrap();
    assert_eq!(parsed.info.data.length, Some(3));
    assert!(parsed.info.data.files.is_none());
    assert_eq!(parsed.info.data.pieces.0, &hash(data));
    assert_eq!(parsed.iter_announce().count(), 0);
    assert_eq!(parsed.info.raw_bytes.0, [
        &b"d6:lengthi3e4:name9:Ocean.mp412:piece lengthi16384e6:pieces20:"[..],
        &hash(data), b"e",
    ].concat().as_slice());
    let trackers = [
        Url::parse("https://primary.test/announce").unwrap(),
        Url::parse("udp://spare.test:6969/announce").unwrap(),
    ];
    let cancel = AtomicBool::new(false);
    let with = |private, sources: &[Url]| build(&plan, None, private, sources, &cancel, |_| {});
    assert_eq!(with(true, &[]), Err(Error::MissingTracker));
    for invalid in ["udp://spare.test", "https://bad.test:0", "file:///bad"] {
        assert_eq!(with(false, &[Url::parse(invalid).unwrap()]), Err(Error::InvalidTrackers));
    }
    let announced = with(false, &trackers).unwrap();
    let announced = librqbit::torrent_from_bytes(&announced).unwrap();
    assert_eq!(announced.info_hash, parsed.info_hash);
    let private = with(true, &trackers).unwrap();
    let private = librqbit::torrent_from_bytes(&private).unwrap();
    assert!(private.info.data.private);
    assert_ne!(private.info_hash, parsed.info_hash);
    assert_eq!(private.iter_announce().map(|s| s.0).collect::<Vec<_>>(),
        trackers.iter().map(|t| t.as_str().as_bytes()).collect::<Vec<_>>());
}

#[test]
fn cancellation_stops_enumeration_and_reads_within_a_large_piece() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("Data");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("Large"), vec![17; 1_048_576]).unwrap();
    fs::write(source.join("Small"), b"end").unwrap();
    let cancel = AtomicBool::new(false);
    let interrupted = scan(&source, &cancel, |_| cancel.store(true, Ordering::Relaxed));
    assert_eq!(interrupted.unwrap_err(), Error::Cancelled);
    let plan = inspect(&source);
    cancel.store(false, Ordering::Relaxed);
    let outcome = build(&plan, Some(MAX_PIECE), false, &[], &cancel, |state| {
        assert!(state.files == 0 && state.bytes > 0 && state.bytes < plan.total);
        cancel.store(true, Ordering::Relaxed);
    });
    assert_eq!(outcome, Err(Error::Cancelled));
    assert_eq!(fs::read(source.join("Large")).unwrap(), vec![17; 1_048_576]);
}

#[test]
fn changes_and_additions_during_or_after_review_require_a_new_plan() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("Data");
    fs::create_dir(&source).unwrap();
    let first = source.join("A");
    fs::write(&first, b"aaa").unwrap();
    let plan = inspect(&source);
    fs::rename(&first, tmp.path().join("previous")).unwrap();
    fs::write(&first, b"bbb").unwrap();
    assert_eq!(encode(&plan), Err(Error::Changed));
    let plan = inspect(&source);
    fs::write(source.join("B"), b"second").unwrap();
    assert_eq!(encode(&plan), Err(Error::Changed));
    let plan = inspect(&source);
    let outcome = build(&plan, None, false, &[], &AtomicBool::new(false), |state| {
        if state.files == 2 {
            fs::write(&first, b"now longer").unwrap();
        }
    });
    assert_eq!(outcome, Err(Error::Changed));
}

#[test]
fn empty_and_linked_sources_are_never_published() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("Directory");
    fs::create_dir(&source).unwrap();
    let file = source.join("Only");
    fs::write(&file, []).unwrap();
    let error = |path: &Path| scan(path, &AtomicBool::new(false), |_| {}).unwrap_err();
    assert_eq!(error(&source), Error::Empty);
    assert_eq!(error(&file), Error::Empty);
    let private = tmp.path().join(".hidden");
    fs::write(&private, b"do not publish").unwrap();
    assert_eq!(error(&private), Error::UnsafePath);
    fs::hard_link(&private, source.join("Other")).unwrap();
    assert!(matches!(error(&source), Error::UnsafePath | Error::Read));
    #[cfg(target_os = "linux")]
    {
        let link = tmp.path().join("alias");
        std::os::unix::fs::symlink(&source, &link).unwrap();
        assert_eq!(error(&link), Error::UnsafePath);
        assert_eq!(error(&link.join("Only")), Error::UnsafePath);
    }
}

#[test]
fn piece_size_and_table_limits_are_checked_before_hashing() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("Content");
    fs::write(&file, b"three").unwrap();
    let mut plan = inspect(&file);
    assert_eq!(plan.piece_length(), MIN_PIECE);
    let cancel = AtomicBool::new(false);
    for bad in [0, MIN_PIECE / 2, MIN_PIECE + 1, MAX_PIECE * 2] {
        assert_eq!(build(&plan, Some(bad), false, &[], &cancel, |_| panic!()),
            Err(Error::InvalidPieceLength));
    }
    plan.total = (MAX_TORRENT_BYTES as u64 / 20 + 1) * MIN_PIECE as u64;
    assert_eq!(build(&plan, Some(MIN_PIECE), false, &[], &cancel, |_| panic!()),
        Err(Error::TooLarge));
    plan.total = u64::MAX;
    assert_eq!(plan.piece_length(), MAX_PIECE);
    assert_eq!(encode(&plan), Err(Error::TooLarge));
}
