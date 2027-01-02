use std::{fmt, path::PathBuf};

use super::{Bandwidth, Desktop, ThemeChoice, UpdatePrefs, Values, ViewPrefs, tf, tr};
use crate::i18n::Preference;

#[derive(PartialEq)]
enum Setting {
    #[cfg(windows)]
    Startup(Option<bool>),
    Folder(PathBuf),
    Limits(Bandwidth),
    QueueLimit(u16),
    Incoming(bool),
    View(ViewPrefs),
    Updates(UpdatePrefs),
    Language(Preference),
    Playback(crate::watch::ViewingOptions),
    Usage(bool),
}

impl Setting {
    fn from_editor(values: &Values, view: ViewPrefs) -> [Self; 9 + cfg!(windows) as usize] {
        [
            Self::Folder(values.folder.clone()),
            Self::Limits(values.limits),
            Self::QueueLimit(values.queue_limit),
            Self::Incoming(values.incoming),
            Self::View(view),
            Self::Updates(values.updates),
            Self::Language(values.language),
            Self::Playback(values.playback),
            #[cfg(windows)]
            Self::Startup(values.startup),
            Self::Usage(values.usage),
        ]
    }

    fn label(&self) -> &'static str {
        tr(match self {
            Self::Folder(_) => "Carpeta de descargas",
            Self::Limits(_) => "Límites de velocidad",
            Self::QueueLimit(_) => "Descargas simultáneas",
            Self::Incoming(_) => "Aceptar conexiones entrantes y usar DHT",
            Self::View(_) => "Ajustes",
            Self::Updates(_) => "Actualizaciones",
            Self::Language(_) => "Idioma",
            Self::Playback(_) => "Reproducción",
            Self::Usage(_) => super::diagnostics::USAGE,
            #[cfg(windows)]
            Self::Startup(_) => "Iniciar con Windows",
        })
    }

    async fn persist(&self, desktop: &Desktop, previous: &Self) -> anyhow::Result<()> {
        match self {
            #[cfg(windows)]
            Self::Startup(value) => value.map_or(Ok(()), crate::windows_startup::set),
            Self::Folder(path) => desktop.engine.set_default_folder(path.clone()),
            Self::Limits(limits) => {
                let Self::Limits(previous) = previous else {
                    unreachable!("paired settings")
                };
                desktop.engine.edit_bandwidth(*previous, *limits).await.map(|_| ())
            }
            Self::QueueLimit(limit) => desktop.engine.set_queue_limit(*limit).await,
            Self::Incoming(allow) => Ok(desktop.network.set_allow_incoming(*allow)?),
            Self::Usage(enabled) => crate::usage::save_consent(&desktop.state_dir, *enabled),
            Self::View(view) => view.save(&desktop.state_dir),
            Self::Updates(prefs) => {
                crate::folders::write_json(&desktop.state_dir.join("native-updates.json"), prefs)
            }
            Self::Language(language) => language.save(&desktop.state_dir),
            Self::Playback(options) => {
                let Self::Playback(previous) = previous else {
                    unreachable!("paired settings")
                };
                crate::watch::ViewingOptions::save_changes(&desktop.state_dir, *previous, *options)
                    .map(|_| ())
            }
        }
    }
}

impl fmt::Display for Setting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            #[cfg(windows)]
            Self::Startup(value) => write!(f, "{}", value.unwrap_or_default()),
            Self::Folder(path) => write!(f, "{}", path.display()),
            Self::QueueLimit(0) => f.write_str(tr("Sin límite")),
            Self::QueueLimit(limit) => write!(f, "{limit}"),
            Self::Limits(limits) => write!(
                f,
                "{} {} KiB/s · {} {} KiB/s",
                tr("Bajada"),
                limits.download_kib,
                tr("Subida"),
                limits.upload_kib
            ),
            Self::Incoming(allow) => write!(f, "{allow}"),
            Self::Usage(enabled) => write!(f, "{enabled}"),
            Self::View(view) => {
                let theme = tr(match view.theme {
                    ThemeChoice::Light => "Claro",
                    ThemeChoice::Dark => "Oscuro",
                    ThemeChoice::System => "Sistema",
                });
                write!(
                    f,
                    "{} {} · {} · {} {} · {} {} · {} {} · {} · {} {}",
                    tr("Tema"),
                    theme,
                    tr(if view.compact { "Compacta" } else { "Cómoda" }),
                    tr("Mostrar seeders y leechers"),
                    view.peer_columns,
                    tr("Añadir en pausa"),
                    view.add_paused,
                    tr("Usar la última carpeta de destino"),
                    view.use_last_folder,
                    view.initial_content.label(),
                    tr(super::library::AUTO_PAUSE),
                    crate::library_ui::dialogs::transfer_limits::goal::caption(Some(view.auto_pause)),
                )
            }
            Self::Updates(prefs) => write!(
                f,
                "{} {} · {} {}",
                tr("Buscar actualizaciones al iniciar y cada día"),
                prefs.check,
                tr("Instalar en segundo plano al dejar RustTorrent en la bandeja"),
                prefs.install
            ),
            Self::Language(language) => f.write_str(language.label()),
            Self::Playback(options) => write!(
                f,
                "{} · {} s",
                options.reopen.label(),
                options.short_seek_seconds
            ),
        }
    }
}

pub(in crate::library_ui::dialogs) async fn apply(
    desktop: &Desktop,
    saved: &Values,
    draft: &Values,
    current_view: ViewPrefs,
) -> Result<(), String> {
    let before = Setting::from_editor(saved, current_view);
    let after = Setting::from_editor(draft, current_view.with_edits(saved.view, draft.view));
    let mut applied: Vec<(Setting, Setting)> = Vec::new();
    for (old, new) in before.into_iter().zip(after) {
        if old == new {
            continue;
        }
        if let Err(error) = new.persist(desktop, &old).await {
            let detail = format!(
                "{} · {}",
                new.label(),
                crate::i18n::message(&format!("{error:#}"))
            );
            let mut messages = vec![tf("No se pudo guardar la preferencia: {0}", &[&detail])];
            for (prior, written) in applied.into_iter().rev() {
                if let Err(revert_error) = prior.persist(desktop, &written).await {
                    messages.push(tf(
                        "No se pudo restaurar {0}. Último valor guardado: {1}. Valor anterior: {2}. {3}",
                        &[&prior.label(), &written, &prior, &crate::i18n::message(&format!("{revert_error:#}"))],
                    ));
                }
            }
            return Err(messages.join("\n"));
        }
        applied.push((old, new));
    }
    // Take the snapshot only after the last edit succeeded. An unavailable
    // backup directory must never make the settings transaction fail.
    #[cfg(windows)]
    if !applied.is_empty() {
        crate::library_ui::preference_backup::capture(&desktop.state_dir);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{engine::Engine, network_settings::NetworkSettings};
    use std::{fs, path::Path};

    async fn profile(dir: &Path) -> anyhow::Result<(Desktop, Values, ViewPrefs)> {
        let downloads = dir.join("downloads");
        let engine = Engine::new(downloads.clone(), dir.join("session"), false).await?;
        let limits = Bandwidth {
            download_kib: 87,
            upload_kib: 21,
            ..Default::default()
        };
        engine.set_bandwidth(limits).await?;
        let view = ViewPrefs {
            compact: true,
            peer_columns: false,
            ..Default::default()
        };
        view.save(dir)?;
        let saved = Values {
            #[cfg(windows)]
            startup: None,
            folder: downloads.clone(),
            queue_limit: engine.queue_limit(),
            limits,
            language: crate::i18n::preference(),
            playback: Default::default(),
            view,
            updates: UpdatePrefs::default(),
            incoming: false,
            usage: false,
        };
        let desktop = Desktop {
            engine,
            downloads,
            network: NetworkSettings::load(dir)?,
            runtime: tokio::runtime::Handle::current(),
            resources: dir.to_owned(),
            state_dir: dir.to_owned(),
            restart: false.into(),
        };
        Ok((desktop, saved, view))
    }

    #[tokio::test]
    async fn late_write_failure_restores_values_and_the_same_draft_can_be_retried()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path();
        let (desktop, saved, mut view) = profile(path).await?;
        view.order = view.order.click(crate::library_ui::Sort::Upload);
        view.save(path)?;
        let updates_path = path.join("native-updates.json");
        fs::create_dir(&updates_path)?;
        let mut draft = saved.clone();
        draft.folder = path.join("other");
        fs::create_dir(&draft.folder)?;
        draft.limits = Bandwidth {
            download_kib: 234,
            upload_kib: 56,
            ..saved.limits
        };
        draft.incoming = true;
        draft.queue_limit = 2;
        draft.view.theme = ThemeChoice::Dark;
        draft.view.add_paused = true;
        draft.view.auto_pause = u16::MAX;
        draft.updates.check = !draft.updates.check;
        draft.usage = crate::usage::origin().is_some();
        let error = apply(&desktop, &saved, &draft, view).await.unwrap_err();
        assert!(error.contains(tr("Actualizaciones")), "{error}");
        assert_eq!(desktop.engine.default_folder(), saved.folder);
        assert_eq!(desktop.engine.bandwidth(), saved.limits);
        assert_eq!(desktop.engine.queue_limit(), saved.queue_limit);
        assert_eq!(Bandwidth::load(&path.join("session"))?, saved.limits);
        assert!(!desktop.network.allow_incoming()?);
        assert!(ViewPrefs::load(path) == view);
        assert!(!crate::usage::consent(path));
        fs::remove_dir(&updates_path)?;
        apply(&desktop, &saved, &draft, view)
            .await
            .map_err(anyhow::Error::msg)?;
        assert_eq!(
            desktop.engine.default_folder(),
            crate::folders::existing_root(&draft.folder)?
        );
        assert_eq!(desktop.engine.bandwidth(), draft.limits);
        assert_eq!(desktop.engine.queue_limit(), draft.queue_limit);
        assert!(desktop.network.allow_incoming()?);
        let restored = ViewPrefs::load(path);
        assert_eq!(restored.order, view.order);
        assert_eq!(restored.auto_pause, u16::MAX);
        assert!(restored.compact && !restored.peer_columns && restored.add_paused);
        assert_eq!(restored.theme, ThemeChoice::Dark);
        let updates: UpdatePrefs = serde_json::from_slice(&fs::read(updates_path)?)?;
        assert!(draft.updates == updates);
        assert_eq!(crate::usage::consent(path), draft.usage);
        desktop.engine.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn save_library_and_import_options_preserves_quick_view_changes_in_the_same_profile()
    -> anyhow::Result<()> {
        use crate::library_ui::view::InitialContent;
        let dir = tempfile::tempdir()?;
        let (desktop, saved, mut current) = profile(dir.path()).await?;
        let mut draft = saved.clone();
        draft.view.initial_content = InitialContent::Video;
        draft.view.use_last_folder = true;
        draft.view.peer_columns = true;
        current.compact = false;
        current.auto_pause = 150;
        current.order = current.order.click(crate::library_ui::Sort::Remaining);
        current.save(dir.path())?;
        apply(&desktop, &saved, &draft, current)
            .await
            .map_err(anyhow::Error::msg)?;
        let persisted = ViewPrefs::load(dir.path());
        assert_eq!(persisted.order, current.order);
        assert_eq!(persisted.auto_pause, 150);
        assert!(!persisted.compact && persisted.peer_columns && persisted.use_last_folder);
        assert!(persisted.initial_content == InitialContent::Video);
        desktop.engine.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn unchanged_settings_do_not_touch_an_unwritable_updates_file() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path();
        let (desktop, saved, view) = profile(path).await?;
        fs::create_dir(path.join("native-updates.json"))?;
        let mut draft = saved.clone();
        draft.view.add_paused = true;
        apply(&desktop, &saved, &draft, view)
            .await
            .map_err(anyhow::Error::msg)?;
        assert!(ViewPrefs::load(path).add_paused);
        assert!(path.join("native-updates.json").is_dir());
        desktop.engine.stop().await;
        Ok(())
    }

    #[tokio::test]
    async fn an_unavailable_original_folder_is_reported_with_both_values_and_the_initial_error()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path();
        let (desktop, mut saved, view) = profile(path).await?;
        saved.folder = path.join("old-drive");
        fs::create_dir(&saved.folder)?;
        desktop.engine.set_default_folder(saved.folder.clone())?;
        fs::remove_dir(&saved.folder)?;
        let mut draft = saved.clone();
        draft.folder = path.join("online-drive");
        fs::create_dir(&draft.folder)?;
        draft.updates.check = !draft.updates.check;
        fs::create_dir(path.join("native-updates.json"))?;
        let error = apply(&desktop, &saved, &draft, view).await.unwrap_err();
        assert!(
            error.contains(tr("Actualizaciones")) && error.contains(tr("Carpeta de descargas")),
            "{error}"
        );
        assert!(
            error.contains("old-drive") && error.contains("online-drive"),
            "{error}"
        );
        assert_eq!(
            desktop.engine.default_folder(),
            crate::folders::existing_root(&draft.folder)?
        );
        desktop.engine.stop().await;
        Ok(())
    }
}
