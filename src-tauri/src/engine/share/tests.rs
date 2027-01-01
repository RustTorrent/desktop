use super::*;
use bencode::BencodeValue;

const TITLE: &str = "Atlas + río & costa.mkv";
const OLD: &str = "http://127.0.0.1:9/publisher-key";
const CURRENT: [&str; 2] = [
    "http://127.0.0.1:9/a?key=a%2Bb&mode=1",
    "udp://127.0.0.1:9/announce",
];

fn string(bytes: &mut Vec<u8>, value: &[u8]) {
    bytes.extend_from_slice(format!("{}:", value.len()).as_bytes());
    bytes.extend_from_slice(value);
}

fn info(private: bool) -> Vec<u8> {
    // Intentionally unsorted. Re-encoding would change the torrent's identity.
    let mut info = b"d4:name".to_vec();
    string(&mut info, TITLE.as_bytes());
    info.extend_from_slice(b"6:lengthi1e12:piece lengthi16384e6:pieces20:abcdefghijklmnopqrst");
    if private {
        info.extend_from_slice(b"7:privatei1e");
    }
    info.push(b'e');
    info
}

fn metainfo(info: &[u8], extra: &[u8]) -> Vec<u8> {
    let mut meta = b"d8:announce".to_vec();
    string(&mut meta, OLD.as_bytes());
    meta.extend_from_slice(b"7:comment14:publisher-note8:url-listl");
    string(&mut meta, b"http://127.0.0.1:9/seed?key=discard");
    meta.extend_from_slice(b"e5:nodesll9:127.0.0.1i60000eee4:info");
    meta.extend_from_slice(info);
    meta.extend_from_slice(extra);
    meta.push(b'e');
    meta
}

#[tokio::test]
async fn magnets_and_exports_use_exact_identity_and_only_consented_current_trackers() -> Result<()>
{
    let temp = tempfile::tempdir()?;
    let engine = Engine::new(
        temp.path().join("downloads"),
        temp.path().join("state"),
        false,
    )
    .await?;
    for private in [false, true] {
        let info = info(private);
        let original = metainfo(&info, b"12:piece layers13:ignored on v1");
        let hash = librqbit::torrent_from_bytes(&original)?
            .info_hash
            .as_string();
        let id = engine
            .import_prepared(original, None, vec![], true, None)
            .await?
            .id;
        engine.handle(id)?.wait_until_initialized().await?;
        let old = engine.share_transfer(id, &hash)?;
        let current: Vec<String> = CURRENT.iter().map(|s| s.to_string()).collect();
        engine
            .set_tracker_list(id, vec![OLD.into()], current.clone())
            .await?;
        let share = engine.share_transfer(id, &hash)?;
        assert_eq!(share.title, TITLE);
        assert_eq!(share.private, private);
        assert!(!old.same_sources(&share));
        assert!(engine.share_transfer(id, &"0".repeat(40)).is_err());
        for included in [false, true] {
            if private && !included {
                assert!(share.magnet(false).is_err());
                assert!(share.torrent_bytes(false).is_err());
                continue;
            }
            let expected: &[String] = if included { &current } else { &[] };
            let magnet = share.magnet(included)?;
            assert!(magnet.starts_with(&format!("magnet:?xt=urn:btih:{hash}&dn=")));
            let pairs = Url::parse(&magnet)?
                .query_pairs()
                .into_owned()
                .collect::<Vec<_>>();
            assert_eq!(pairs[0], ("xt".into(), format!("urn:btih:{hash}")));
            assert_eq!(pairs[1], ("dn".into(), TITLE.into()));
            assert_eq!(
                pairs[2..],
                expected
                    .iter()
                    .map(|s| ("tr".into(), s.clone()))
                    .collect::<Vec<_>>()
            );
            let bytes = share.torrent_bytes(included)?;
            let parsed = librqbit::torrent_from_bytes(&bytes)?;
            assert_eq!(parsed.info.raw_bytes.0, &info[..]);
            assert_eq!(parsed.info_hash.as_string(), hash);
            assert_eq!(
                parsed
                    .iter_announce()
                    .map(|url| std::str::from_utf8(url.0).unwrap())
                    .collect::<Vec<_>>(),
                expected
            );
            let BencodeValue::Dict(outer) = bencode::dyn_from_bytes::<&[u8]>(&bytes).unwrap()
            else {
                panic!("dictionary");
            };
            assert_eq!(outer.len(), if included { 3 } else { 1 });
            assert!(!bytes.windows(OLD.len()).any(|w| w == OLD.as_bytes()));
        }
        engine
            .set_tracker_list(id, current, vec![])
            .await?;
        let without = engine.share_transfer(id, &hash)?;
        assert!(!share.same_sources(&without));
        assert_eq!(without.magnet(true).is_ok(), !private);
        assert_eq!(without.torrent_bytes(true).is_ok(), !private);
    }
    engine.stop().await;
    Ok(())
}

fn hybrid_info(length: u64, root: &[u8]) -> Vec<u8> {
    let mut info =
        format!("d12:meta versioni2e9:file treed1:ad0:d6:lengthi{length}e11:pieces root32:")
            .into_bytes();
    info.extend_from_slice(root);
    info.extend_from_slice(b"eee12:piece lengthi32768ee");
    info
}

#[test]
fn hybrid_exports_verify_merkle_layers_including_non_power_of_two_padding() -> Result<()> {
    let hashes: Vec<u8> = (0..96).collect();
    // Three 32 KiB pieces. The fourth is padded with the SHA-256 hash of two zero block hashes.
    let root: &[u8] = &[
        41, 26, 34, 25, 134, 112, 108, 126, 129, 234, 65, 205, 234, 208, 60, 252,
        230, 183, 9, 36, 185, 35, 226, 4, 117, 181, 236, 15, 18, 187, 46, 241,
    ];
    let info = hybrid_info(2 * 32768 + 1, root);
    let layers = |hashes: &[u8]| {
        let mut out = b"12:piece layersd".to_vec();
        string(&mut out, root);
        string(&mut out, hashes);
        out.push(b'e');
        out
    };
    let meta = metainfo(&info, &layers(&hashes));
    let verified = hybrid::verified_layers(&info, &meta)?.unwrap();
    assert_eq!(verified.get(root).unwrap().0, hashes);
    let encoded = SharedMetadata {
        announce: None,
        announce_list: vec![],
        info: RawValue(&info),
        piece_layers: Some(verified),
    };
    let mut serialized = Vec::new();
    bencode::bencode_serialize_to_writer(&encoded, &mut serialized)?;
    assert_eq!(
        hybrid::verified_layers(&info, &serialized)?
            .unwrap()
            .get(root)
            .unwrap()
            .0,
        hashes
    );
    for extra in [Vec::new(), layers(&hashes[..64]), layers(&[0; 96])] {
        assert!(hybrid::verified_layers(&info, &metainfo(&info, &extra)).is_err());
    }
    let small = hybrid_info(32768, root);
    assert!(
        hybrid::verified_layers(&small, &metainfo(&small, &[]))?
            .unwrap()
            .is_empty()
    );
    assert!(hybrid::verified_layers(&small, &meta).is_err());
    Ok(())
}
