use super::*;
use crate::{
    engine::{Engine, MagnetLookup},
    library_ui::view::InitialContent,
    network_settings::NetworkSettings,
};
use librqbit::{ListenerOptions, Session, SessionOptions};
use std::fs;

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn torrent_and_loopback_magnet_use_saved_content_and_folder_and_allow_a_different_destination()
-> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(30), async {
        let temp = tempfile::tempdir()?;
        let state = temp.path();
        let seed_folder = state.join("seed");
        let album = seed_folder.join("Colección");
        fs::create_dir_all(&album)?;
        for file in ["ep2.mkv", "ep1.mp4", "ep1.es.srt", "otro.srt", "audio.flac", "nota.txt"] {
            fs::write(album.join(file), file.as_bytes())?;
        }
        let seeder = Session::new_with_opts(
            seed_folder,
            SessionOptions {
                listen: Some(ListenerOptions {
                    listen_addr: ([127, 0, 0, 1], 0).into(),
                    ..Default::default()
                }),
                dht: None,
                disable_trackers: true,
                disable_local_service_discovery: true,
                ipv4_only: true,
                ..Default::default()
            },
        )
        .await?;
        let (metadata, seeded) = seeder
            .create_and_serve_torrent(&album, Default::default())
            .await?;
        seeded.wait_until_completed().await?;
        let last = state.join("anterior");
        fs::create_dir(&last)?;
        RecentFolders::load(state).remember(state, &last);
        let preferred = ViewPrefs {
            initial_content: InitialContent::VideoSubtitles,
            use_last_folder: true,
            add_paused: true,
            ..Default::default()
        };
        preferred.save(state)?;
        let torrent_file = state.join("coleccion.torrent");
        fs::write(&torrent_file, metadata.as_bytes()?)?;
        let (_, bytes) = crate::imports::read_torrent_file(&torrent_file)
            .await
            .map_err(anyhow::Error::msg)?;
        let default = state.join("default");
        let desktop = Arc::new(Desktop {
            engine: Engine::new(default.clone(), state.join("session"), false).await?,
            network: NetworkSettings::load(state)?,
            runtime: tokio::runtime::Handle::current(),
            state_dir: state.to_owned(),
            resources: state.to_owned(),
            downloads: default.clone(),
            restart: false.into(),
        });
        let engine = &desktop.engine;
        let mut library = LibraryUi::new();
        let films = state.join("Proyecciones");
        fs::create_dir(&films)?;
        library.nav.edit(state, &[], categories::Edit::Create {
            name: "Cine".into(), assign: vec![], folder: Some(films.clone()),
        })?;
        library.nav.scope = categories::Scope::Category("Cine".into());
        let file = Import::prepare(bytes, vec![], ViewPrefs::load(state), state)
            .map_err(anyhow::Error::msg)?;
        assert_eq!(file.destination.root(&library.nav, &default), last);
        let file = file.in_category(library.import_category());
        assert_eq!(file.destination.root(&library.nav, &default), films);
        assert!(file.paused);
        let titles: Vec<_> = file
            .selection
            .wanted_media()
            .map(|f| f.path.as_str())
            .collect();
        assert_eq!(titles, ["ep1.mp4", "ep2.mkv"]);
        let magnet = format!(
            "{}&x.pe={}",
            metadata.as_magnet(),
            seeder.listen_addr().unwrap()
        );
        let Some(MagnetLookup::Metadata { bytes, peers }) = engine
            .discover_magnet(magnet, CancellationToken::new())
            .await?
        else {
            anyhow::bail!("No se recibieron los metadatos de la prueba");
        };
        let discovered = Import::prepare(bytes, peers, ViewPrefs::load(state), state)
            .map_err(anyhow::Error::msg)?;
        let mut discovered = discovered.in_category(library.import_category());
        assert_eq!(discovered.selected_indices(), file.selected_indices());
        assert_eq!(discovered.destination.root(&library.nav, &default), films);
        let custom = state.join("elegida");
        fs::create_dir(&custom)?;
        discovered.destination.chosen = Some(custom.clone());
        discovered.destination.category = None;
        assert_eq!(discovered.destination.root(&library.nav, &default), custom);
        discovered.destination.category = library.import_category();
        assert_eq!(discovered.destination.root(&library.nav, &default), custom);
        discovered.destination.chosen = None;
        let root = discovered.destination.root(&library.nav, &default).to_owned();
        let torrent = engine
            .import_prepared(
                (*discovered.bytes).clone(),
                Some(root.clone()),
                discovered.peers.clone(),
                discovered.paused,
                discovered.selected_indices(),
            )
            .await?;
        let id = torrent.id;
        assert!(torrent.created);
        let ctx = Context::default();
        let complete = |library: &mut LibraryUi, result, root, category| {
            library.sender.send((0, Ok(Change::Imported {
                torrent: result,
                play: None,
                space_wait_error: None,
                destination: Some(ImportedDestination {
                    hash: discovered.hash.clone(), root, category,
                }),
            }))).ok().unwrap();
            library.apply_events(&ctx, &desktop);
        };
        complete(&mut library, torrent, root, Some("Cine".into()));
        assert_eq!(library.nav.category(&discovered.hash), Some("Cine"));
        assert_eq!(library.import_category().as_deref(), Some("Cine"));
        assert_eq!(RecentFolders::load(state).last_available(), Some(films.clone()));
        let duplicate = engine.import_prepared(
            (*file.bytes).clone(), Some(custom.clone()), vec![], true, None,
        ).await?;
        assert!(!duplicate.created);
        let batch_scope = library.import_category();
        let batch = vec![state.join("first.torrent"), state.join("second.torrent")];
        assert!(library.sender.send((0, Ok(Change::Paths(batch.clone(), batch_scope)))).is_ok());
        library.apply_events(&ctx, &desktop);
        complete(&mut library, duplicate, custom.clone(), None);
        assert!(library.import_category().is_none());
        // Revealing the first (already imported) item resets the library filter.
        // Its siblings still belong to the category where the batch was opened.
        for expected in batch {
            assert!(matches!(library.queue.pop_front(),
                Some((crate::shell_open::OpenItem::File(path), Some(name)))
                    if path == expected && name == "Cine"));
        }
        library.queue_items([crate::shell_open::OpenItem::File(torrent_file.clone())]);
        assert!(matches!(library.queue.pop_front(),
            Some((crate::shell_open::OpenItem::File(path), None)) if path == torrent_file));
        let mut reopened = categories::Navigation::default();
        reopened.load(state)?;
        assert_eq!(reopened.category(&discovered.hash), Some("Cine"));
        assert_eq!(RecentFolders::load(state).last_available(), Some(films.clone()));
        assert!(!custom.join(&discovered.hash).exists());
        let handle = engine.handle(id)?;
        handle.wait_until_initialized().await?;
        assert_eq!(
            handle.output_folder().parent(),
            Some(dunce::canonicalize(&films)?.as_path())
        );
        assert!(handle.is_paused());
        let wanted = engine
            .files(id)?
            .into_iter()
            .filter(|f| f.wanted)
            .map(|f| f.path)
            .collect::<BTreeSet<_>>();
        assert_eq!(wanted, BTreeSet::from(["ep1.mp4".into(), "ep1.es.srt".into(), "ep2.mkv".into()]));
        engine.stop().await;
        seeder.stop().await;
        Ok::<(), anyhow::Error>(())
    })
    .await??;
    Ok(())
}

#[test]
fn unavailable_last_destination_and_absent_media_fall_back_to_the_standard_import()
-> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let state = temp.path();
    let missing = state.join("desconectado");
    RecentFolders::load(state).remember(state, &missing);
    let bytes = b"d4:infod6:lengthi5e4:name8:nota.txt12:piece lengthi16384e6:pieces20:01234567890123456789ee".to_vec();
    let view = ViewPrefs {
        initial_content: InitialContent::Audio,
        use_last_folder: true,
        ..Default::default()
    };
    let import = Import::prepare(bytes.clone(), vec![], view, state).map_err(anyhow::Error::msg)?;
    assert!(import.destination.last.is_none());
    assert!(import.selected_indices().is_none());
    assert_eq!(import.selection.wanted, BTreeSet::from([0]));
    fs::create_dir(&missing)?;
    let normal =
        Import::prepare(bytes, vec![], ViewPrefs::default(), state).map_err(anyhow::Error::msg)?;
    assert!(normal.destination.last.is_none());
    assert!(!normal.paused);
    Ok(())
}
