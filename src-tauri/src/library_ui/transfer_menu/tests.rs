use super::*;
use crate::library_ui::workspace_tests::four_transfers;
use egui::OutputCommand;

mod keyboard;

fn metadata(title: &str, private: bool) -> Vec<u8> {
    let tracker = "http://127.0.0.1:1/announce?passkey=secret";
    let flag = if private { "7:privatei1e" } else { "" };
    format!(
        "d8:announce{}:{}4:infod6:lengthi1e4:name{}:{}12:piece lengthi16384e6:pieces20:01234567890123456789{}ee",
        tracker.len(), tracker, title.len(), title, flag
    ).into_bytes()
}

fn copy(
    menu: &OpenMenu, engine: &Engine, rows: &[&TorrentRow], nav: &categories::Navigation, field: CopyField,
) -> (Result<CopyNotice, &'static str>, Vec<String>) {
    // Observe egui commands before the platform integration. Tests never access
    // the Windows clipboard, including when they simulate a rejected selection.
    let ctx = Context::default();
    let mut result = None;
    let output = ctx.run(Default::default(), |ctx| {
        result = Some(menu.copy_selected(ctx, engine, rows, nav, field));
    });
    let copies = output.platform_output.commands.into_iter().filter_map(|command| match command {
        OutputCommand::CopyText(text) => Some(text),
        _ => None,
    }).collect();
    (result.unwrap(), copies)
}

#[tokio::test]
async fn magnets_are_one_atomic_copy_in_current_table_order_without_local_names_or_trackers() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (desktop, mut library) = four_transfers(temp.path()).await?;
    let engine = &desktop.engine;
    let titles = ["Mar & sol + 2.txt", "Río #3.txt", "Private.txt"];
    for (index, title) in titles.iter().enumerate() {
        engine.import_prepared(metadata(title, index == 2), None, vec![], true, None).await?;
    }
    library.rows = engine.list();
    let rows: Vec<_> = titles.iter().map(|name| library.rows.iter().find(|r| r.name == *name).unwrap()).collect();
    library.nav.edit(temp.path(), &library.rows, categories::Edit::Alias {
        id: rows[0].id, hash: rows[0].info_hash.clone(), name: "Local label".into(),
    })?;
    let popup = egui::Id::new("menu");
    let single = OpenMenu::capture(popup, engine, rows[0], &rows, None);
    for (field, value, expected) in [
        (CopyField::Name, "Local label", tr("Nombre copiado")),
        (CopyField::Hash, rows[0].info_hash.as_str(), tr("Info hash copiado")),
    ] {
        let (notice, texts) = copy(&single, engine, &rows, &library.nav, field);
        assert_eq!(texts, [value]);
        assert_eq!(notice.unwrap().label(), expected);
    }
    let magnets = |menu: &OpenMenu, visible: &[&TorrentRow]| copy(menu, engine, visible, &library.nav, CopyField::Magnet);
    let (notice, links) = magnets(&single, &rows);
    assert_eq!(notice, Ok(CopyNotice::Magnets(1)));
    assert_eq!(links.len(), 1);
    let first = &links[0];
    assert!(first.ends_with("&dn=Mar+%26+sol+%2B+2.txt"));
    for row in &rows[..2] {
        library.transfers.hashes.insert(row.info_hash.clone());
    }
    let selected = OpenMenu::capture(popup, engine, rows[0], &rows, Some(&library.transfers));
    let (notice, links) = magnets(&selected, &[rows[2], rows[1], rows[0]]);
    assert_eq!(notice, Ok(CopyNotice::Magnets(2)));
    assert_eq!(links.len(), 1);
    let lines: Vec<_> = links[0].lines().collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[1], first);
    for (line, row) in lines.iter().zip(rows[..2].iter().rev()) {
        let url = url::Url::parse(line)?;
        assert_eq!(url.scheme(), "magnet");
        let pairs: Vec<_> = url.query_pairs().collect();
        assert_eq!(pairs.len(), 2);
        assert_eq!(pairs[0].0, "xt");
        assert_eq!(pairs[0].1, format!("urn:btih:{}", row.info_hash));
        assert_eq!(pairs[1].0, "dn");
        assert_eq!(pairs[1].1, row.name.as_str());
    }
    assert!(!links[0].contains("secret"));
    assert!(!links[0].contains("Local"));
    assert!(!links[0].contains("127.0.0.1"));

    // Drive the real group action with keyboard focus and an accessibility
    // activation. The footer acknowledges the count without opening a dialog.
    let ctx = Context::default();
    ctx.enable_accesskit();
    let render = |library: &mut LibraryUi, events| {
        ctx.run(egui::RawInput {
            events, screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 470.))),
            ..Default::default()
        }, |ctx| library.workspace(ctx, &desktop)).platform_output
    };
    let mut view = LibraryUi::new();
    view.rows = engine.list();
    view.select(rows[0].id);
    view.transfers.hashes.insert(rows[1].info_hash.clone());
    render(&mut view, vec![]);
    let response = ctx.read_response(transfer_viewport::row_id(rows[0])).unwrap();
    let id = egui::Popup::default_response_id(&response);
    view.copy_notice = Some(CopyNotice::RelativePaths(3).timed(&ctx));
    for (label, notice, expected) in [
        (tr("Copiar nombres"), CopyNotice::Names(2), tf("{0} nombres copiados", &[&2])),
        (tr("Copiar hashes"), CopyNotice::Hashes(2), tf("{0} hashes copiados", &[&2])),
        (tr("Copiar enlaces magnet"), CopyNotice::Magnets(2), tf("{0} enlaces magnet copiados", &[&2])),
    ] {
        response.request_focus();
        egui::Popup::open_id(&ctx, id);
        render(&mut view, vec![]);
        let tree = render(&mut view, vec![]).accesskit_update.unwrap();
        let button = tree.nodes.iter().find(|(_, n)| n.label() == Some(label)).unwrap().0;
        let clicked = render(&mut view, vec![egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
            target: button, action: egui::accesskit::Action::Click, data: None,
        })]);
        let messages: Vec<_> = clicked.commands.iter().filter_map(|cmd| match cmd {
            OutputCommand::CopyText(text) => Some(text),
            _ => None,
        }).collect();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].lines().count(), 2);
        assert!(!egui::Popup::is_id_open(&ctx, id));
        assert!(view.dialog.is_none() && view.error.is_none());
        assert_eq!(view.transfers.hashes, library.transfers.hashes);
        assert_eq!(view.copy_notice.unwrap().0, notice);
        let feedback = render(&mut view, vec![]).accesskit_update.unwrap();
        assert!(feedback.nodes.iter().any(|(_, n)| n.label() == Some(expected.as_str()) || n.value() == Some(expected.as_str())));
    }

    // One private or missing row after a valid row must not copy the prefix.
    library.transfers.hashes.insert(rows[2].info_hash.clone());
    assert!(!selected.matches(rows[0], Some(&library.transfers)));
    let mixed = OpenMenu::capture(popup, engine, rows[0], &rows, Some(&library.transfers));
    let private = OpenMenu::capture(popup, engine, rows[2], &rows, None);
    for menu in [&mixed, &private] {
        let (result, links) = magnets(menu, &rows);
        assert!(result.unwrap_err().contains(tr("Compartir transferencia…")));
        assert!(links.is_empty());
    }
    for field in [CopyField::Name, CopyField::Hash, CopyField::Magnet] {
        let (result, texts) = copy(&selected, engine, &rows[..1], &library.nav, field);
        assert!(result.is_err() && texts.is_empty());
    }
    // The JSON session allocates max(id) + 1. Remove the higher, unselected
    // private row first so the public torrent really reuses its old slot.
    engine.remove(rows[2].id).await?;
    engine.remove(rows[1].id).await?;
    let replacement = engine.import_prepared(metadata(titles[1], false), None, vec![], true, None).await?;
    assert_eq!(replacement.id, rows[1].id);
    assert!(!selected.current(engine));
    assert!(single.current(engine));
    for field in [CopyField::Name, CopyField::Hash, CopyField::Magnet] {
        let (result, texts) = copy(&selected, engine, &rows, &library.nav, field);
        assert!(result.is_err() && texts.is_empty());
    }
    engine.stop().await;
    Ok(())
}
