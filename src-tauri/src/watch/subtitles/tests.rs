use super::*;
use crate::i18n::tr;
use eframe::egui::{
    self, Event, Key, Modifiers,
    accesskit::{Action, ActionRequest, Role, TreeUpdate},
};

fn files(paths: &[&str]) -> Vec<FileRow> {
    paths
        .iter()
        .enumerate()
        .map(|(i, path)| FileRow {
            index: 100 + 3 * i,
            path: path.to_string(),
            bytes: 50,
            progress_bytes: None,
            mime: String::new(),
            playable: false,
            wanted: true,
            priority: Default::default(),
        })
        .collect()
}

#[test]
fn catalog_promotes_exact_names_languages_and_whole_episode_tags_within_related_folders() {
    let mut files = files(&[
        "Show/S1/SHOW.S01E01.Pilot.mkv",
        "Show/S1/Show.S01E01.Pilot.srt",
        "Show/S1/Subs/Show.S01E01.Pilot.pt-BR.forced.ASS",
        "Show/S1/Subtitles/Show.S01E01.Pilot/English.vtt",
        "Show/S1/Show.S01E01.es.ssa",
        "Show/S1/Show.S01E010.es.srt",
        "Show/S2/Show.S01E01.Pilot.srt",
        "Show/Subtitles/S2/Show.S01E01.Pilot.srt",
        "Show/S1/Other.S01E01.srt",
        "Show/S1/Episode 10.srt",
        "Show/S1/Episode 2.srt",
        "Show/S1/missing.srt",
        "Show/S1/large.srt",
        "Show/S1/info.txt",
        "Show/S1/Show.S01E010.mkv",
    ]);
    files[0].playable = true;
    files[14].playable = true;
    files[11].bytes = 0;
    files[12].bytes = crate::engine::MAX_SUBTITLE_BYTES + 1;
    let cat = SubtitleCatalog::new(&files);
    let (order, scores) = cat.ranked(files[0].index);
    let suggested: Vec<_> = order
        .iter()
        .take_while(|&&pos| scores[pos] != u8::MAX)
        .map(|&pos| cat.entries[pos].index)
        .collect();
    assert_eq!(
        suggested,
        [
            files[1].index,
            files[2].index,
            files[3].index,
            files[4].index
        ]
    );
    assert_eq!(cat.entries.len(), 10);
    let sidecars: Vec<_> = cat.search.search("pilot *.ass *.vtt", order.iter().copied())
        .map(|pos| cat.entries[pos].index)
        .collect();
    assert_eq!(sidecars, [files[2].index, files[3].index]);
    assert!(cat.path(files[5].index).is_some());
    assert_eq!(cat.path(files[6].index), Some(files[6].path.as_str()));
    assert!(
        [0, 11, 12, 13]
            .into_iter()
            .all(|i| cat.path(files[i].index).is_none())
    );
    let episodes: Vec<_> = cat
        .search
        .search("episode", order.into_iter())
        .map(|pos| cat.entries[pos].index)
        .collect();
    assert_eq!(episodes, [files[10].index, files[9].index]);
    let (other, scores) = cat.ranked(files[14].index);
    assert_eq!(cat.entries[other[0]].index, files[5].index);
    assert_eq!(scores[*cat.by_index.get(&files[4].index).unwrap()], u8::MAX);
}

#[test]
fn language_files_in_episode_folders_require_the_same_season_episode_and_series() {
    let mut files = files(&[
        r"Series\Atlas\Videos\Atlas.S01.E02.La.boya.mkv",
        "Series/Atlas/Videos/Atlas.1x02.es.srt",
        "Series/Atlas/Subs/S01E02/English.SDH.srt",
        "Series/Atlas/Subtitles/1x02/es-419.forced.srt",
        "Series/Atlas/Subs/S02E02/English.SDH.srt",
        "Series/Atlas/Subs/S01E20/English.SDH.srt",
        "Series/Otra/Subs/S01E02/English.SDH.srt",
        "Series/Atlas/Subs/Otra/S01E02/English.SDH.srt",
        "Series/Atlas/Subs/Otra.S01E02/English.SDH.srt",
        "Series/Atlas/Subs/S01E02/Interview.srt",
        "Series/Atlas/Subs/Episode 2/English.srt",
        "Series/Atlas/Subs/Atlas.S01E02/English.srt",
        "Series/Atlas/Videos/Atlas.S02E02.El.faro.avi",
        "Series/Atlas/Videos/Otra.S01E02.mkv",
        "Series/Atlas/Subs/Otra/Atlas.S01.E02.La.boya/English.srt",
    ]);
    for pos in [0, 12, 13] { files[pos].playable = true; }
    let suggestions = |catalog: &SubtitleCatalog, video: usize| {
        let (order, scores) = catalog.ranked(files[video].index);
        order.into_iter().filter(|&pos| scores[pos] != u8::MAX)
            .map(|pos| catalog.entries[pos].index).collect::<Vec<_>>()
    };
    let catalog = SubtitleCatalog::new(&files[..13]);
    assert_eq!(suggestions(&catalog, 0), [1, 11, 2, 3].map(|i| files[i].index));
    assert_eq!(suggestions(&catalog, 12), [files[4].index]);

    let mixed_series = SubtitleCatalog::new(&files);
    assert_eq!(suggestions(&mixed_series, 0), [files[1].index, files[11].index]);
    assert_eq!(suggestions(&mixed_series, 13), [files[8].index]);
}

#[test]
fn picture_dimensions_do_not_mix_subtitles_across_seasons() {
    let mut files = files(&[
        "Videos/Atlas.1920x1080.S01E02.avi",
        "Videos/Atlas.1920x1080.S02E02.avi",
        "Subs/Atlas.1x02.fr.srt",
        "Subs/Atlas.1920x1080.2x02.es.srt",
        "Subs/Atlas.1920x1080.E02.srt",
        "Subs/Atlas.1920x1080.S01E03.srt",
    ]);
    files[0].playable = true;
    files[1].playable = true;
    files[1].wanted = false;
    let catalog = SubtitleCatalog::new(&files);
    for (video, expected) in [(0, 2), (1, 3)] {
        let (order, scores) = catalog.ranked(files[video].index);
        assert_eq!(order.len(), 4);
        assert_eq!(catalog.entries[order[0]].index, files[expected].index);
        assert_ne!(scores[order[0]], u8::MAX);
        assert!(order[1..].iter().all(|&pos| scores[pos] == u8::MAX));
    }
}

#[test]
fn recommendations_follow_the_importer_across_editions_and_skipped_episodes() {
    let mut files = files(&[
        "Pilot.mkv", "Pilot.es.mkv", "Pilot.es.srt", "Pilot.fr.srt",
        "Subs/Pilot.es/English.sdh.vtt", "Pier.mkv", "Pier.avi", "Pier.srt",
        "River.mkv", "River.mp4", "River.flac", "River.ssa",
        r"Videos\Atlas.S02E03.mkv", "Subs/2x03/es-419.forced.ass", "Pilot.es.en.sdh.vtt",
    ]);
    for pos in [0, 1, 5, 6, 8, 9, 10, 12] { files[pos].playable = true; }
    files[1].wanted = false;
    files[6].wanted = false;
    files[9].bytes = 0;
    files[10].mime = "audio/flac".into();
    let catalog = SubtitleCatalog::new(&files);
    let suggestions = |video: usize| {
        let (order, scores) = catalog.ranked(files[video].index);
        order.into_iter().filter(|&pos| scores[pos] != u8::MAX)
            .map(|pos| catalog.entries[pos].index).collect::<Vec<_>>()
    };
    assert_eq!(suggestions(0), [files[3].index]);
    assert_eq!(suggestions(1), [files[2].index, files[4].index]);
    assert!(suggestions(5).is_empty() && suggestions(6).is_empty());
    assert_eq!(suggestions(8), [files[11].index]);
    assert!(suggestions(9).is_empty() && suggestions(10).is_empty());
    assert_eq!(suggestions(12), [files[13].index]);
    let preview: Vec<_> = files.iter().map(|f| crate::imports::PreviewFile {
        index: f.index, path: f.path.clone(), bytes: f.bytes,
    }).collect();
    for pos in 0..files.len() {
        let mut expected: Vec<_> = crate::subtitle_match::companions_for_video(&preview, pos)
            .into_iter().map(|item| files[item].index).collect();
        let mut actual = suggestions(pos);
        expected.sort_unstable();
        actual.sort_unstable();
        assert_eq!(actual, expected, "{}", files[pos].path);
    }
}

fn request(tree: &TreeUpdate, path: &str, action: Action) -> Event {
    let (id, _) = tree
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some(path) && n.supports_action(action))
        .unwrap_or_else(|| panic!("Missing {path} / {action:?}"));
    Event::AccessKitActionRequest(ActionRequest {
        action,
        target: *id,
        data: None,
    })
}

fn key(key: Key) -> Vec<Event> {
    [true, false]
        .map(|pressed| Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
        .into()
}

struct Window {
    ctx: egui::Context,
    picker: SubtitlePicker,
    catalog: SubtitleCatalog,
    media: usize,
    availability: SubtitleAvailability,
    pending: Option<usize>,
    opening_file: Option<usize>,
    attached: Option<usize>,
    notice: Option<String>,
}

impl Window {
    fn new(paths: &[&str]) -> Self {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut paths = paths.to_vec();
        paths.push("Series/Capítulo 2.mkv");
        let mut rows = files(&paths);
        let current = rows.last_mut().unwrap();
        current.playable = true;
        let media = current.index;
        let catalog = SubtitleCatalog::new(&rows);
        let files = catalog
            .entries
            .iter()
            .map(|entry| {
                (
                    entry.index,
                    SubtitleProgress {
                        wanted: true,
                        total_bytes: 50,
                        verified_bytes: Some(50),
                    },
                )
            })
            .collect();
        let mut picker = SubtitlePicker::default();
        picker.open = true;
        Self {
            ctx,
            picker,
            catalog,
            media,
            availability: SubtitleAvailability { files, state: SubtitleDownloadState::Downloading },
            pending: None,
            opening_file: None,
            attached: None,
            notice: None,
        }
    }
    fn draw(&mut self, events: Vec<Event>) -> (Option<SubtitleAction>, TreeUpdate) {
        let mut response = None;
        let output = self.ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(360., 340.),
                )),
                ..Default::default()
            },
            |ctx| {
                response = self.picker.show(
                    ctx,
                    &self.catalog,
                    self.media,
                    &self.availability,
                    self.pending,
                    self.opening_file,
                    self.attached,
                    self.notice.as_deref(),
                );
            },
        );
        (response, output.platform_output.accesskit_update.unwrap())
    }
    fn settled(&mut self) -> TreeUpdate {
        for _ in 0..3 {
            self.draw(vec![]);
        }
        self.draw(vec![]).1
    }
    fn click(&mut self, name: &str) -> Option<SubtitleAction> {
        let tree = self.settled();
        self.draw(vec![request(&tree, name, Action::Click)]).0
    }
}

#[test]
fn an_ambiguous_track_remains_available_without_the_current_video_label() {
    let track = "Series/Capítulo 2.es.srt";
    let mut win = Window::new(&[track]);
    let mut rows = files(&[track, "Series/Capítulo 2.mkv", "Series/Capítulo 2.avi"]);
    rows[1].playable = true;
    rows[2].playable = true;
    rows[2].wanted = false;
    win.catalog = SubtitleCatalog::new(&rows);
    let tree = win.settled();
    let node = tree.nodes.iter().find(|(_, n)| n.label() == Some(track)).unwrap();
    assert_eq!(node.1.description(), Some(tr("Listo")));
    assert_eq!(win.click(track), Some(SubtitleAction::Use(rows[0].index)));
}

#[test]
fn duplicates_keep_separate_actions_and_the_short_list_keeps_the_footer_by_its_last_row() {
    let paths = [
        "Series/Capítulo 2.srt",
        "Series/Subs/Capítulo 2.srt",
        "Otro/Capítulo 2.srt",
    ];
    let mut win = Window::new(&paths);
    win.availability.files.get_mut(&103).unwrap().verified_bytes = Some(12);
    win.availability.files.get_mut(&106).unwrap().verified_bytes = Some(0);
    win.availability.files.get_mut(&106).unwrap().wanted = false;
    let tree = win.settled();
    let bounds = |label: &str| {
        tree.nodes
            .iter()
            .find(|(_, n)| n.label() == Some(label))
            .unwrap()
            .1
            .bounds()
            .unwrap()
    };
    let last = bounds(paths[2]);
    let close = bounds(tr("Cerrar"));
    assert!(close.y0 >= last.y1 && close.y0 - last.y1 < 25. && close.y1 < 340.);
    let recommended = tree
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some(paths[0]))
        .unwrap();
    assert!(
        recommended
            .1
            .description()
            .unwrap()
            .contains(tr("Para este archivo"))
    );
    assert_eq!(win.click(paths[0]), Some(SubtitleAction::Use(100)));
    assert_eq!(win.click(paths[1]), Some(SubtitleAction::Use(103)));
    assert_eq!(win.click(paths[2]), None);
    assert_eq!(
        win.click(tr("Incluir y usar")),
        Some(SubtitleAction::Include(106))
    );
    win.opening_file = Some(100);
    let tree = win.settled();
    assert!(
        tree.nodes.iter().any(|(_, n)| n.label() == Some(paths[0])
            && n.description().unwrap().contains(tr("Abriendo…")))
    );
    assert_eq!(win.click(paths[0]), None);
    win.opening_file = None;
    win.attached = Some(100);
    win.availability.files.remove(&103);
    let tree = win.settled();
    assert!(tree.nodes.iter().any(
        |(_, n)| n.label() == Some(paths[0]) && n.description().unwrap().contains(tr("En uso"))
    ));
    assert!(
        tree.nodes
            .iter()
            .any(|(_, n)| n.label() == Some(paths[1]) && n.is_disabled())
    );
}

#[test]
fn pending_subtitle_reports_verified_bytes_and_keeps_cancel_and_close_in_place() {
    use SubtitleDownloadState::*;
    let path = "Series/Subs/S01E02/English.srt";
    let mut win = Window::new(&[path]);
    win.pending = Some(100);
    let mut positions = None;
    for (state, bytes, title) in [
        (Checking, None, tr("Comprobando las piezas guardadas…").to_owned()),
        (Downloading, Some(0), tr("Esperando piezas del torrent").to_owned()),
        (Paused, Some(17), tr("Descarga en pausa").to_owned()),
        (Queued(4), Some(17), crate::i18n::tf("En cola · puesto {0}", &[&4])),
        (PausedForSpace, Some(17), tr("En pausa por espacio").to_owned()),
    ] {
        win.availability.state = state;
        win.availability.files.get_mut(&100).unwrap().verified_bytes = bytes;
        let tree = win.settled();
        let count = bytes.map_or_else(|| tr("Pendiente de verificación").to_owned(), |n|
            crate::i18n::tf("{0} de {1} bytes verificados", &[&n, &50]));
        for label in [&*title, &*count] {
            assert!(tree.nodes.iter().any(|(_, n)| n.value() == Some(label)), "{label}");
        }
        assert!(tree.nodes.iter().any(|(_, n)| n.description() == Some(path)));
        let button = |label| tree.nodes.iter().find(|(_, n)| n.label() == Some(label))
            .unwrap().1.bounds().unwrap();
        let cancel = button(tr("Cancelar espera"));
        let close = button(tr("Cerrar"));
        assert!(cancel.x1 <= 360. && cancel.y1 < close.y0 && close.y1 <= 340.);
        assert_eq!(*positions.get_or_insert((cancel, close)), (cancel, close));
    }
    assert_eq!(win.click(tr("Cancelar espera")), Some(SubtitleAction::CancelPending));
}

#[test]
fn long_picker_filters_natural_paths_and_keeps_keyboard_and_cancel_available() {
    let paths = (1..=150)
        .map(|i| format!("Series/Capítulo {i}.srt"))
        .collect::<Vec<_>>();
    let mut win = Window::new(&paths.iter().map(String::as_str).collect::<Vec<_>>());
    win.availability.files.remove(&103); // The first suggestion isn't in the verified snapshot.
    let tree = win.settled();
    let rows = tree
        .nodes
        .iter()
        .filter(|(_, n)| n.role() == Role::Button && n.label().is_some_and(|s| s.ends_with(".srt")))
        .count();
    assert!((1..12).contains(&rows));
    let search = tr("Buscar subtítulos");
    win.draw(vec![request(&tree, search, Action::Focus)]);
    win.draw(key(Key::ArrowDown));
    let focus = win.settled();
    assert!(
        focus
            .nodes
            .iter()
            .any(|(id, n)| *id == focus.focus && n.label() == Some(paths[0].as_str()))
    );
    win.draw(key(Key::End));
    let tree = win.settled();
    assert!(
        tree.nodes
            .iter()
            .any(|(id, n)| *id == tree.focus && n.label() == Some(paths[149].as_str()))
    );
    assert_eq!(
        win.draw(key(Key::Enter)).0,
        Some(SubtitleAction::Use(100 + 3 * 149))
    );
    win.pending = Some(100);
    let issue = "The file could not be opened at its original location. Choose another subtitle or close this dialog.";
    win.notice = Some(issue.into());
    let tree = win.settled();
    win.draw(vec![request(&tree, search, Action::Focus)]);
    win.draw(vec![Event::Text("serieS\\CAPITULO 142".into())]);
    let tree = win.settled();
    assert!(
        tree.nodes
            .iter()
            .any(|(_, n)| n.label() == Some(paths[141].as_str()))
    );
    assert!(tree.nodes.iter().any(|(_, n)| n.value() == Some(issue)));
    let close = tree
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some(tr("Cerrar")))
        .unwrap()
        .1
        .bounds()
        .unwrap();
    assert!(close.y1 <= 340. && close.x1 <= 360.);
    assert!(
        !tree
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some(paths[0].as_str()))
    );
    assert_eq!(
        win.click(tr("Cancelar espera")),
        Some(SubtitleAction::CancelPending)
    );
    assert_eq!(win.click(tr("Cerrar")), Some(SubtitleAction::Close));
    assert!(!win.picker.open);
}

#[test]
fn closing_an_invoked_picker_emits_valid_focus_before_returning_to_a_visible_player_control() {
    for tracks_visible_after_close in [true, false] {
        let mut window = Window::new(&["Series/Capítulo 2.srt"]);
        window.picker.open = false;
        let mut menu_open = true;
        let mut last_focus = None;
        let mut render = |events: Vec<Event>| {
            let output = window.ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    let modal_at_start = window.picker.open;
                    let returning = window.picker.return_to_player;
                    let restore =
                        crate::watch::shortcuts::guard_escape(ctx, last_focus, modal_at_start);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let video = ui.button("video surface");
                        window.picker.focus_player_control(&video);
                        if tracks_visible_after_close || menu_open || modal_at_start {
                            let tracks = ui.button("tracks button");
                            window.picker.focus_player_control(&tracks);
                        }
                        if menu_open && ui.button("transient submenu item").clicked() {
                            menu_open = false;
                            window.picker.open = true;
                        }
                    });
                    if window.picker.open {
                        window.picker.show(
                            ctx,
                            &window.catalog,
                            window.media,
                            &window.availability,
                            None,
                            None,
                            None,
                            None,
                        );
                    }
                    last_focus = if window.picker.return_to_player {
                        if returning {
                            window.picker.return_to_player = false;
                        }
                        ctx.memory(|m| m.focused())
                    } else {
                        crate::watch::shortcuts::restore_focus(ctx, restore)
                    };
                },
            );
            let tree = output.platform_output.accesskit_update.unwrap();
            assert!(
                tree.nodes.iter().any(|(id, _)| *id == tree.focus),
                "AccessKit rejects a focus ID not present in the emitted tree"
            );
            tree
        };
        let tree = render(vec![]);
        let tree = render(vec![request(
            &tree,
            "transient submenu item",
            Action::Focus,
        )]);
        assert!(
            tree.nodes
                .iter()
                .any(|(id, n)| *id == tree.focus && n.label() == Some("transient submenu item"))
        );
        render(vec![request(
            &tree,
            "transient submenu item",
            Action::Click,
        )]);
        render(vec![]);
        let tree = render(vec![]);
        assert!(
            !tree
                .nodes
                .iter()
                .any(|(_, n)| n.label() == Some("transient submenu item"))
        );
        render(vec![request(&tree, tr("Cerrar"), Action::Click)]);
        let tree = render(vec![]);
        let target = if tracks_visible_after_close {
            "tracks button"
        } else {
            "video surface"
        };
        assert!(
            tree.nodes
                .iter()
                .any(|(id, n)| *id == tree.focus && n.label() == Some(target))
        );
    }
}
