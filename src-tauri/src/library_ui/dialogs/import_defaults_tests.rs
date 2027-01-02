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
            auto_pause: 150,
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
        assert_eq!(file.auto_pause, 150);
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
        assert_eq!(discovered.auto_pause, 150);
        // An override belongs to this magnet only, even after changing
        // the download folder, category and selected files.
        discovered.auto_pause = u16::MAX;
        assert_eq!(ViewPrefs::load(state).auto_pause, 150);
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
        let crate::engine::ImportAttempt::Added(torrent) = engine.import_with_share_target(
            (*discovered.bytes).clone(), Some(root.clone()), discovered.peers.clone(),
            discovered.paused, discovered.selected_indices(), Default::default(),
            None, discovered.auto_pause,
        ).await? else { anyhow::bail!("unexpected disk review"); };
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
        assert_eq!(handle.share_target(), u16::MAX);
        assert_eq!(ViewPrefs::load(state).auto_pause, 150);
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

#[test]
fn review_selector_stays_put_through_each_choice_and_new_arrivals() -> anyhow::Result<()> {
    use super::transfer_limits::goal::{CHOICES, caption};
    let state = tempfile::tempdir()?;
    let bytes = b"d4:infod6:lengthi5e4:name8:nota.txt12:piece lengthi16384e6:pieces20:01234567890123456789ee".to_vec();
    let mut app = LibraryUi::new();
    let mut dialog = Dialog::Import(Import::prepare(bytes, vec![], Default::default(), state.path())
        .map_err(anyhow::Error::msg)?);
    let heading = tr("Añadir torrent");
    for scale in [1., 1.25, 1.5, 2.] {
        // Only the space available inside the title row, after Dock and Close.
        for width in [418., 544., 590., 664.] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 380.))),
                ..Default::default()
            };
            input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
            let mut old = None;
            for (index, goal) in CHOICES.into_iter().enumerate() {
                if let Dialog::Import(import) = &mut dialog { import.auto_pause = goal; }
                app.queue.clear();
                if index % 2 == 1 {
                    app.queue_items([crate::shell_open::OpenItem::File("next.torrent".into())]);
                }
                let frame = ctx.run(input.clone(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        waiting::header(ui, &mut app, &mut dialog, heading);
                    });
                });
                let label = tr("Pausa automática");
                let value = caption(Some(goal));
                let tree = frame.platform_output.accesskit_update.unwrap();
                let choice = tree.nodes.iter().map(|(_, n)| n)
                    .find(|n| n.label() == Some(label) && n.value() == Some(value.as_str())).unwrap();
                let field = choice.bounds().unwrap();
                assert!(field.x1 <= f64::from(width * scale) && field.y1 <= f64::from(48. * scale));
                assert_eq!(*old.get_or_insert(field), field);
                let baseline = |s: &str| {
                    let text = frame.shapes.iter().find_map(|shape| match &shape.shape {
                        egui::Shape::Text(t) if t.galley.text() == s => Some(t),
                        _ => None,
                    }).unwrap_or_else(|| panic!("missing visible text {s} at {width} and {scale}"));
                    assert!(!text.galley.elided, "truncated {s}");
                    let row = &text.galley.rows[0];
                    ((text.pos.y + row.pos.y + row.glyphs[0].pos.y) * scale).round()
                };
                assert!((baseline(label) - baseline(&value)).abs() <= 1.);
                if index % 2 == 1 {
                    let waiting = tf("{0} en espera", &[&1]);
                    assert!((baseline(&waiting) - baseline(&value)).abs() <= 1.,
                        "queue and pause rule at {width} and {scale}");
                }
            }
        }
    }
    Ok(())
}
