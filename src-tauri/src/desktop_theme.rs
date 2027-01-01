use std::{collections::HashMap, time::Duration};

use eframe::egui::{Context, Theme};
use futures_util::StreamExt;
use tokio::{runtime::Handle, sync::watch, task::JoinHandle};
use zbus::{Connection, Proxy, zvariant::OwnedValue};

const NAMESPACE: &str = "org.freedesktop.appearance";
const KEY: &str = "color-scheme";

/// Winit 0.30 reports no system theme for Linux. The XDG portal works across
/// X11 and Wayland and signals preference changes without polling the desktop.
pub(crate) struct Monitor {
    current: watch::Receiver<Option<Theme>>,
    task: JoinHandle<()>,
}

impl Monitor {
    pub(crate) fn start(runtime: &Handle, ctx: Context) -> Self {
        let (sender, current) = watch::channel(None);
        let task = runtime.spawn(async move {
            loop {
                let _ = listen(&sender, &ctx).await;
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        });
        Self { current, task }
    }

    pub(crate) fn current(&self) -> Option<Theme> {
        *self.current.borrow()
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn listen(sender: &watch::Sender<Option<Theme>>, ctx: &Context) -> zbus::Result<()> {
    let bus = Connection::session().await?;
    let proxy = Proxy::new(
        &bus,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Settings",
    )
    .await?;
    let mut changes = proxy.receive_signal("SettingChanged").await?;
    let mut settings: HashMap<String, HashMap<String, OwnedValue>> =
        proxy.call("ReadAll", &(vec![NAMESPACE],)).await?;
    let publish = |value: Option<OwnedValue>| {
        let theme = match value.and_then(|v| u32::try_from(v).ok()) {
            Some(1) => Some(Theme::Dark),
            Some(2) => Some(Theme::Light),
            _ => None,
        };
        if sender.send_replace(theme) != theme {
            ctx.request_repaint();
        }
    };
    publish(
        settings
            .get_mut(NAMESPACE)
            .and_then(|values| values.remove(KEY)),
    );
    while let Some(message) = changes.next().await {
        let Ok((namespace, key, value)) =
            message.body().deserialize::<(String, String, OwnedValue)>()
        else {
            continue;
        };
        if namespace == NAMESPACE && key == KEY {
            publish(Some(value));
        }
    }
    Ok(())
}
