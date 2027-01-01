use std::{
    ffi::CStr,
    ptr,
    sync::{Arc, Mutex},
};

use anyhow::{Result, bail, ensure};

use super::{
    NativePlayer,
    ffi::{Api, Handle, RendererEvent},
};

const ADDED: i32 = 0x502;
const DELETED: i32 = 0x503;

pub(crate) struct Renderer {
    api: Arc<Api>,
    item: Handle,
    pub name: String,
    pub video: bool,
}

// VLC renderer items are immutable, reference-counted descriptions. Holding
// the DLL and the item keeps a chosen receiver valid across decoder changes.
unsafe impl Send for Renderer {}
unsafe impl Sync for Renderer {}

impl Drop for Renderer {
    fn drop(&mut self) {
        unsafe { (self.api.renderer_item_release)(self.item) }
    }
}

#[derive(Default)]
struct List {
    items: Vec<Arc<Renderer>>,
    changed: bool,
}

struct Callback {
    api: Arc<Api>,
    list: Mutex<List>,
}

unsafe extern "C" fn on_renderer(event: *const RendererEvent, opaque: Handle) {
    let cb = unsafe { &*opaque.cast::<Callback>() };
    let event = unsafe { &*event };
    let item = event.item;
    if item.is_null() {
        return;
    }
    let mut list = cb.list.lock().unwrap_or_else(|e| e.into_inner());
    if event.kind == DELETED {
        if let Some(pos) = list.items.iter().position(|v| v.item == item) {
            list.items.remove(pos);
            list.changed = true;
        }
        return;
    }
    if event.kind != ADDED || list.items.iter().any(|v| v.item == item) {
        return;
    }
    let kind = unsafe { (cb.api.renderer_item_type)(item) };
    if kind.is_null() || unsafe { CStr::from_ptr(kind) }.to_bytes() != b"chromecast" {
        return;
    }
    let name = unsafe { (cb.api.renderer_item_name)(item) };
    if name.is_null() {
        return;
    }
    list.items.push(Arc::new(Renderer {
        api: cb.api.clone(),
        item: unsafe { (cb.api.renderer_item_hold)(item) },
        name: unsafe { CStr::from_ptr(name) }
            .to_string_lossy()
            .into_owned(),
        video: unsafe { (cb.api.renderer_item_flags)(item) } & 2 != 0,
    }));
    list.items.sort_by(|a, b| a.name.cmp(&b.name));
    list.changed = true;
}

pub(crate) struct Discovery {
    // Dropped after callbacks have been detached and discovery has stopped.
    cb: Box<Callback>,
    handle: Handle,
    manager: Handle,
    attached: Vec<i32>,
}

impl Discovery {
    pub fn changes(&self) -> Option<Vec<Arc<Renderer>>> {
        let mut list = self.cb.list.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut list.changed).then(|| list.items.clone())
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        let opaque = (&*self.cb as *const Callback).cast_mut().cast();
        unsafe {
            (self.cb.api.renderer_discoverer_stop)(self.handle);
            for kind in self.attached.drain(..) {
                (self.cb.api.event_detach)(self.manager, kind, on_renderer, opaque);
            }
            (self.cb.api.renderer_discoverer_release)(self.handle);
        }
    }
}

impl NativePlayer {
    pub(crate) fn discover_renderers(&self) -> Result<Discovery> {
        // microdns ships with the Windows build. Linux distributions may use Avahi instead.
        for name in [c"microdns_renderer", c"avahi_renderer"] {
            let handle =
                unsafe { (self.api.renderer_discoverer_new)(self.instance, name.as_ptr()) };
            if handle.is_null() {
                continue;
            }
            let cb = Box::new(Callback {
                api: self.api.clone(),
                list: Mutex::default(),
            });
            let opaque = (&*cb as *const Callback).cast_mut().cast();
            let manager = unsafe { (self.api.renderer_discoverer_event_manager)(handle) };
            let mut discovery = Discovery {
                cb,
                handle,
                manager,
                attached: Vec::new(),
            };
            for kind in [ADDED, DELETED] {
                ensure!(
                    unsafe { (self.api.event_attach)(manager, kind, on_renderer, opaque) } == 0,
                    "No se pudo iniciar la búsqueda de televisores."
                );
                discovery.attached.push(kind);
            }
            if unsafe { (self.api.renderer_discoverer_start)(handle) } == 0 {
                return Ok(discovery);
            }
        }
        bail!("No se pudo iniciar la búsqueda de televisores.")
    }

    pub(crate) fn set_renderer(&self, receiver: Option<&Renderer>) -> Result<()> {
        let item = receiver.map_or(ptr::null_mut(), |r| r.item);
        ensure!(
            unsafe { (self.api.media_player_set_renderer)(self.player, item) } == 0,
            "No se pudo cambiar el destino de reproducción."
        );
        Ok(())
    }
}
