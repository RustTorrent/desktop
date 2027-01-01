use crate::{
    CONTROL_HEIGHT,
    i18n::{tf, tr},
    library_ui::primary_button,
};
use eframe::egui::{
    self, Align, Align2, Color32, Context, Frame, Id, Layout, Rect, RichText, Sense, Stroke, Ui,
    pos2, vec2,
};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Spot {
    Open,
    Magnet,
    Navigation,
    Table,
    Queue,
    Inspector,
    Pieces,
    Selection,
    FilePriority,
    PlayFile,
    Settings,
    Timeline,
    Transport,
    Tracks,
    Playlist,
    Picture,
    PlayerWindow,
    Television,
}

use Spot::*;

const LIBRARY: &[Spot] = &[
    Open, Magnet, Navigation, Table, Queue, Inspector, Pieces, Selection, FilePriority, PlayFile, Settings,
];
const PLAYER: &[Spot] = &[
    Transport,
    Timeline,
    Tracks,
    Picture,
    Playlist,
    PlayerWindow,
    Television,
];

impl Spot {
    fn copy(self) -> (&'static str, &'static str) {
        match self {
            Open => (
                tr("Abrir un torrent"),
                tr(
                    "Elige un archivo .torrent o arrástralo a la ventana. Podrás revisar su contenido y la carpeta de destino antes de empezar.",
                ),
            ),
            Magnet => (
                tr("Añadir desde un enlace"),
                tr(
                    "Pega un enlace magnet y pulsa «Ver archivos». Cuando lleguen los metadatos podrás elegir qué descargar.",
                ),
            ),
            Navigation => (
                tr("Organizar transferencias"),
                tr(
                    "Filtra las transferencias por estado o por categoría. Abre el menú de una transferencia para asignarle una categoría.",
                ),
            ),
            Queue => (
                tr("Elegir el turno de descarga"),
                tr(
                    "Pulsa «Puesto» para ordenar la lista. Desde el menú de una transferencia puedes cambiar su turno o elegir «Descargar ahora» para darle una plaza.",
                ),
            ),
            Table => (
                tr("Seguir una transferencia"),
                tr(
                    "Selecciona una fila para ver sus archivos y pares. Para pausar o reanudar varias transferencias, usa Ctrl+clic para elegirlas una a una o Mayús+clic para seleccionar un intervalo.",
                ),
            ),
            Inspector => (
                tr("Explorar el contenido"),
                tr(
                    "Pulsa una carpeta para entrar. La ruta superior te permite volver. En Pares y Trackers puedes consultar de dónde llegan los datos.",
                ),
            ),
            Pieces => (
                tr("Ver qué partes ya tienes"),
                tr(
                    "Abre Piezas y elige un archivo. Cada tramo muestra cuántas piezas ha verificado RustTorrent en tu equipo.",
                ),
            ),
            Selection => (
                tr("Elegir qué descargar"),
                tr(
                    "Marca archivos sueltos o una carpeta entera. Un guion indica una selección parcial. Guarda los cambios cuando termines.",
                ),
            ),
            FilePriority => (
                tr("Elegir qué archivo va primero"),
                tr("Selecciona archivos o carpetas con Ctrl+clic. Usa Mayús+clic para marcar un intervalo. Abre «Prioridad» y elige qué piezas se descargarán primero."),
            ),
            PlayFile => (
                tr("Reproducir aquí"),
                tr(
                    "Pulsa el triángulo junto al archivo para abrir el reproductor. Puede empezar en cuanto estén disponibles las piezas que necesita.",
                ),
            ),
            Settings => (
                tr("Idioma y apariencia"),
                tr(
                    "Abre Ajustes con Ctrl+, y busca por nombre la opción que necesitas. Puedes probar un tema y pulsar Cancelar para volver al anterior.",
                ),
            ),
            Transport => (
                tr("Controlar la reproducción"),
                tr(
                    "Pulsa Espacio para pausar o continuar. Con ← y → saltas {0} segundos. En el vídeo o en la barra, mantén Mayús para ajustar de segundo en segundo.",
                ),
            ),
            Timeline => (
                tr("Buscar un momento"),
                tr(
                    "Arrastra la barra y suelta para saltar. Esc cancela el arrastre. Ctrl+G abre los tiempos y capítulos. Usa Ctrl+RePág o Ctrl+AvPág para saltar de capítulo.",
                ),
            ),
            Tracks => (
                tr("Audio y subtítulos"),
                tr(
                    "Elige el audio y los subtítulos, o añade subtítulos desde tu equipo. En Sincronización puedes adelantar o retrasar cada pista.",
                ),
            ),
            Picture => (
                tr("Elegir el encuadre"),
                tr(
                    "Puedes ver el fotograma entero o llenar la ventana recortando los bordes. Pulsa F para alternar la pantalla completa.",
                ),
            ),
            Playlist => (
                tr("Continuar con otro archivo"),
                tr(
                    "Con ocho archivos o más, busca con Ctrl+F. Recorre la lista con ↓/↑ y pulsa Intro para reproducir. «Reproducir el siguiente» encadena los archivos.",
                ),
            ),
            PlayerWindow => (
                tr("Ver el vídeo junto a la biblioteca"),
                tr(
                    "Separa el reproductor para gestionar las descargas mientras ves el vídeo. Puedes fijar su ventana encima o volver a acoplarla en el mismo punto.",
                ),
            ),
            Television => (
                tr("Reproducir en el televisor"),
                tr(
                    "Abre Enviar a TV para elegir un receptor de tu red. Elige Este equipo para volver al reproductor local.",
                ),
            ),
        }
    }
}

pub(crate) fn mark(ctx: &Context, spot: Spot, rect: Rect) {
    let rect = rect.intersect(ctx.screen_rect());
    if !rect.is_positive() {
        return;
    }
    let id = Id::new(("guía-destino", spot));
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| {
        if !d
            .get_temp::<(u64, Rect)>(id)
            .is_some_and(|(p, _)| p == pass)
        {
            d.insert_temp(id, (pass, rect));
        }
    });
}

pub(crate) fn button(ui: &mut Ui) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(
        vec2(crate::CONTROL_HEIGHT, crate::CONTROL_HEIGHT),
        Sense::click(),
    );
    let name = tr("Guía rápida (F1)");
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), name));
    let color = ui.visuals().text_color();
    if r.hovered() || r.has_focus() {
        ui.painter()
            .rect_filled(rect, 4., ui.visuals().widgets.hovered.weak_bg_fill);
    }
    ui.painter()
        .circle_stroke(rect.center(), 8., Stroke::new(1.3, color));
    ui.painter().text(
        rect.center() - vec2(0., 0.6),
        Align2::CENTER_CENTER,
        "?",
        egui::FontId::proportional(14.),
        color,
    );
    r.on_hover_text(name)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(crate) fn target(spot: Spot, response: egui::Response) -> egui::Response {
    mark(&response.ctx, spot, response.rect);
    response
}

pub(crate) enum Action {
    Pieces,
    Queue,
    OpenFile,
    OpenMagnet,
    Selection,
    Settings,
}

#[derive(Default)]
pub(crate) struct Guide {
    current: Option<Spot>,
    player: bool,
    move_focus: bool,
}

impl Guide {
    pub fn active(&self) -> bool {
        self.current.is_some()
    }
    pub fn start(&mut self, player: bool) {
        self.player = player;
        self.current = Some(if player { Transport } else { Open });
        self.move_focus = true;
    }
    pub fn close(&mut self) {
        self.current = None;
    }

    pub fn show(&mut self, ctx: &Context) -> Option<Action> {
        self.show_with_skip(ctx, 10)
    }

    pub(crate) fn show_with_skip(&mut self, ctx: &Context, seconds: u8) -> Option<Action> {
        let current = self.current?;
        let pass = ctx.cumulative_pass_nr();
        let steps: Vec<_> = (if self.player { PLAYER } else { LIBRARY })
            .iter()
            .filter_map(|&spot| {
                let (n, rect) =
                    ctx.data(|d| d.get_temp::<(u64, Rect)>(Id::new(("guía-destino", spot))))?;
                (n == pass).then_some((spot, rect))
            })
            .collect();
        let Some((first, _)) = steps.first() else {
            self.close();
            return None;
        };
        let index = steps.iter().position(|(s, _)| *s == current).unwrap_or(0);
        let (step, rect) = steps[index];
        if current != step {
            self.current = Some(*first);
        }
        let screen = ctx.screen_rect();
        let target = rect.expand(3.).intersect(screen);
        let width = (screen.width() - 24.).min(355.);
        let id = Id::new(("guía-activa", self.player));
        let last_size = ctx.memory(|m| m.area_rect(id)).map(|r| r.size());
        let pos = placement(screen, target, last_size.unwrap_or(vec2(width, 0.)), step);
        let (title, body) = step.copy();
        let transport = (step == Transport).then(|| body.replace("{0}", &seconds.to_string()));
        let body = transport.as_deref().unwrap_or(body);
        let progress = tf("Paso {0} de {1}", &[&(index + 1), &steps.len()]);
        let mut forward = false;
        let mut back = false;
        let mut close = false;
        let mut action = None;
        let area = egui::Area::new(id)
            .kind(egui::UiKind::Modal)
            .order(egui::Order::Foreground)
            .sense(Sense::hover())
            .movable(false)
            .fixed_pos(pos)
            .constrain_to(screen.shrink(5.));
        let modal = egui::Modal::new(id)
            .area(area)
            .backdrop_color(Color32::TRANSPARENT)
            .frame(Frame::NONE)
            .show(ctx, |ui| {
                let painter = ctx.layer_painter(ui.layer_id()).with_clip_rect(screen);
                let veil = Color32::from_black_alpha(if ui.visuals().dark_mode { 132 } else { 77 });
                for part in [
                    Rect::from_min_max(screen.min, pos2(screen.right(), target.top())),
                    Rect::from_min_max(pos2(screen.left(), target.bottom()), screen.max),
                    Rect::from_min_max(pos2(screen.left(), target.top()), target.left_bottom()),
                    Rect::from_min_max(target.right_top(), pos2(screen.right(), target.bottom())),
                ] {
                    if part.is_positive() {
                        painter.rect_filled(part, 0., veil);
                    }
                }
                let accent = if ui.visuals().dark_mode {
                    Color32::from_rgb(255, 154, 107)
                } else {
                    Color32::from_rgb(164, 58, 27)
                };
                painter.rect_stroke(
                    target,
                    3.,
                    Stroke::new(2., accent),
                    egui::StrokeKind::Inside,
                );
                let frame = Frame::popup(ui.style())
                    .fill(ui.visuals().window_fill)
                    .inner_margin(14)
                    .corner_radius(6);
                frame.show(ui, |ui| {
                    ui.set_width((width - 30.).max(60.));
                    ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(progress).size(12.).color(accent).strong());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            close = ui
                                .add(
                                    egui::Button::new(tr("Cerrar guía")).frame_when_inactive(false),
                                )
                                .clicked();
                        });
                    });
                    ui.add_space(3.);
                    ui.heading(title);
                    ui.add_space(2.);
                    ui.label(body);
                    ui.add_space(9.);
                    ui.horizontal(|ui| {
                        back = ui
                            .add_enabled(
                                index > 0,
                                egui::Button::new(tr("Atrás")).min_size(vec2(88., CONTROL_HEIGHT)),
                            )
                            .clicked();
                        let available_action = match step {
                            Open => Some(Action::OpenFile),
                            Magnet => Some(Action::OpenMagnet),
                            Selection => Some(Action::Selection),
                            Pieces => Some(Action::Pieces),
                            Queue => Some(Action::Queue),
                            Settings => Some(Action::Settings),
                            _ => None,
                        };
                        if available_action.is_some() && ui.button(tr("Probar ahora")).clicked() {
                            action = available_action;
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let text = if index + 1 == steps.len() {
                                tr("Terminar")
                            } else {
                                tr("Siguiente")
                            };
                            let next = primary_button(ui, text, true);
                            if self.move_focus && !ui.is_sizing_pass() {
                                next.request_focus();
                                self.move_focus = false;
                            }
                            forward = next.clicked();
                        });
                    });
                });
            });
        // A translation or a resize can change the number of lines above the actions.
        // Reposition using the measured frame before painting it over its target.
        let card = modal.response.rect;
        if last_size.is_none()
            || card
                .min
                .distance(placement(screen, target, card.size(), step))
                > 1.
        {
            ctx.request_discard("place the guide beside its highlighted control");
        }
        ctx.accesskit_node_builder(id, |n| {
            n.set_role(egui::accesskit::Role::Dialog);
            n.set_label(title);
            n.set_description(body);
        });
        let pressed = |k| ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
        if close
            || modal.backdrop_response.clicked()
            || action.is_some()
            || pressed(egui::Key::Escape)
        {
            self.close();
        } else if back || pressed(egui::Key::ArrowLeft) {
            self.current = Some(steps[index.saturating_sub(1)].0);
            self.move_focus = true;
        } else if forward || pressed(egui::Key::ArrowRight) {
            self.current = steps.get(index + 1).map(|s| s.0);
            self.move_focus = true;
        }
        action
    }
}

fn placement(screen: Rect, target: Rect, card: egui::Vec2, spot: Spot) -> egui::Pos2 {
    let safe = screen.shrink(9.);
    let margin = 10.;
    let x = target
        .left()
        .clamp(safe.left(), (safe.right() - card.x).max(safe.left()));
    let y = target
        .top()
        .clamp(safe.top(), (safe.bottom() - card.y).max(safe.top()));
    let above = target.top() - margin - card.y;
    let below = target.bottom() + margin;
    let fits_above = above >= safe.top();
    let fits_below = below + card.y <= safe.bottom();
    if fits_above && (spot == Inspector || !fits_below) {
        pos2(x, above)
    } else if fits_below {
        pos2(x, below)
    } else if target.right() + margin + card.x <= safe.right() {
        pos2(target.right() + margin, y)
    } else if target.left() - margin - card.x >= safe.left() {
        pos2(target.left() - margin - card.x, y)
    } else {
        // A large target (for example the transfer table) may leave no clear side.
        // Keep as much of the highlighted control visible as the viewport allows.
        [
            pos2(x, safe.top()),
            pos2(x, (safe.bottom() - card.y).max(safe.top())),
            pos2(safe.left(), y),
            pos2((safe.right() - card.x).max(safe.left()), y),
        ]
        .into_iter()
        .min_by(|a, b| {
            let covered = |p| Rect::from_min_size(p, card).intersect(target).area();
            covered(*a).total_cmp(&covered(*b))
        })
        .unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guide_actions_fit_the_card_and_keyboard_focus_follows_the_step() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut guide = Guide::default();
        guide.start(false);
        let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(600., 350.));
        let open = Rect::from_min_size(pos2(10., 295.), vec2(95., 32.));
        let magnet = Rect::from_min_size(pos2(492., 8.), vec2(92., 32.));
        let mut draw = |events| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                mark(ctx, Open, open);
                mark(ctx, Magnet, magnet);
                guide.show(ctx);
            })
            .platform_output
            .accesskit_update
            .unwrap()
        };
        let tap = |key| {
            [true, false]
                .map(|pressed| egui::Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                })
                .into()
        };
        for (next, target) in [(tr("Siguiente"), open), (tr("Terminar"), magnet)] {
            draw(vec![]);
            let tree = draw(vec![]);
            let card = ctx.memory(|m| m.area_rect(Id::new(("guía-activa", false))).unwrap());
            assert!(
                screen.contains_rect(card) && !card.intersects(target.expand(3.)),
                "{card:?} / {target:?}"
            );
            let mut buttons = vec![];
            for label in [tr("Cerrar guía"), tr("Atrás"), tr("Probar ahora"), next] {
                let (id, node) = tree
                    .nodes
                    .iter()
                    .find(|(_, n)| {
                        n.role() == egui::accesskit::Role::Button && n.label() == Some(label)
                    })
                    .unwrap_or_else(|| panic!("missing guide button {label}"));
                let bounds = node.bounds().unwrap();
                let rect = Rect::from_min_max(
                    pos2(bounds.x0 as f32, bounds.y0 as f32),
                    pos2(bounds.x1 as f32, bounds.y1 as f32),
                );
                assert!(
                    card.contains_rect(rect) && rect.height() == CONTROL_HEIGHT,
                    "{label}: {rect:?}"
                );
                assert!(buttons.iter().all(|other| !rect.intersects(*other)));
                if label == next {
                    assert_eq!(tree.focus, *id);
                }
                buttons.push(rect);
            }
            assert_eq!(buttons[1].size(), buttons[3].size());
            draw(tap(egui::Key::Enter));
        }
        assert!(!guide.active());
    }

    #[test]
    fn popover_stays_visible_and_clear_of_controls_on_small_windows() {
        let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(680., 470.));
        let size = vec2(355., 176.);
        for target in [
            Rect::from_min_size(pos2(10., 10.), vec2(95., 30.)),
            Rect::from_min_size(pos2(610., 420.), vec2(50., 28.)),
            Rect::from_min_size(pos2(20., 210.), vec2(260., 28.)),
        ] {
            let rect = Rect::from_min_size(placement(screen, target, size, Open), size);
            assert!(screen.contains_rect(rect));
            assert!(!rect.intersects(target));
        }
    }

    #[test]
    fn inspector_help_leaves_file_rows_visible_when_there_is_room_above() {
        let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(1160., 780.));
        let card = vec2(355., 176.);
        let tabs = Rect::from_min_size(pos2(212., 360.), vec2(924., 30.));
        let help = Rect::from_min_size(placement(screen, tabs, card, Inspector), card);
        assert!(screen.contains_rect(help) && help.bottom() < tabs.top());
        let near_top = tabs.translate(vec2(0., -310.));
        assert!(placement(screen, near_top, card, Inspector).y > near_top.bottom());
    }
}
