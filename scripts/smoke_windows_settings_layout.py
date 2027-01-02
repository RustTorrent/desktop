"""Check the native settings editor at its default, compact and minimum window sizes."""

import argparse
import json
from pathlib import Path
import shutil
import tempfile
import time

from smoke_windows_desktop import run_desktop


IDLE_TIMEOUT_SECONDS = 120
LABELS = {
    "settings": "Ajustes",
    "search": "Buscar un ajuste",
    "connection": "Conexión",
    "schedule": "Programar el perfil alternativo",
    "speedProfile": "Perfil de velocidad",
    "profileScope": "Límites para todas las transferencias.",
    "rateHelp": "Introduce un límite en KiB/s. Usa 0 para quitarlo.",
    "download": "Bajada",
    "upload": "Subida",
    "unit": " KiB/s",
    "incoming": "Aceptar conexiones entrantes y usar DHT",
    "incomingRestart": "Al reiniciar, otros pares podrán conectarse a tu equipo.",
    "outgoing": "Solo tu equipo inicia conexiones con otros pares.",
    "scheduleHelp": "Marca los días en que empieza el horario.",
    "scheduleOffHelp": "Usa los límites alternativos en el horario guardado.",
    "scheduleOff": "Desactivado · {0}",
    "scheduleTiming": "{0} · {1}–{2}",
    "scheduleRates": "{0} de bajada · {1} de subida",
    "monday": "Lunes",
    "tuesday": "Martes",
    "wednesday": "Miércoles",
    "thursday": "Jueves",
    "friday": "Viernes",
    "saturday": "Sábado",
    "monShort": "Lun",
    "tueShort": "Mar",
    "friShort": "Vie",
    "nextDay": "{0} del día siguiente",
    "sunday": "Domingo",
    "startTime": "Hora de inicio",
    "endTime": "Hora de fin",
    "detach": "Separar diálogo en una ventana",
    "section": "Sección de ajustes",
    "appearance": "Apariencia",
    "library": "Biblioteca",
    "diagnostics": "Diagnóstico",
    "logs": "Abrir carpeta de registros",
    "updates": "Actualizaciones",
    "close": "Seguir descargando al cerrar la ventana",
    "closeHelp": "Para salir de RustTorrent, usa el menú del icono junto al reloj.",
    "startup": "Iniciar con Windows",
    "startupHelp": "Se abre en el área de notificación al iniciar sesión.",
    "alerts": "Mostrar avisos en Windows",
    "names": "Incluir el nombre de la transferencia en los avisos",
    "namesHelp": "Activa los avisos para elegir si incluyen el nombre de la transferencia.",
    "manage": "Aplicaciones de inicio",
    "manageHelp": "Comprueba si Windows permite iniciar RustTorrent.",
    "types": "Archivos .torrent y enlaces magnet",
    "defaults": "Aplicaciones predeterminadas",
    "save": "Guardar",
    "saveRestart": "Guardar y reiniciar",
    "cancel": "Cancelar",
    "playback": "Reproducción",
    "seek": "Salto corto",
    "seekHelp": "Se aplica a las flechas, a J y L y a los botones del reproductor.",
    "reopen": "Al reabrir un archivo",
    "framing": "Encuadre",
    "downloads": "Descargas",
    "queueLimit": "Descargas simultáneas",
    "defaultPaused": "Añadir en pausa de forma predeterminada",
    "changeFolder": "Cambiar carpeta de destino",
    "initialFiles": "Archivos seleccionados al añadir",
    "allFiles": "Todos los archivos",
    "audioFiles": "Solo audio",
    "fileFallback": "Si ningún archivo coincide, se seleccionan todos.",
}

# Whole-row controls expose their hit area to UIA. Their captions are painted
# inside that area, unlike standalone headings and labels beside a selector.
ALIGNMENT_LABELS = {
    "theme": "Tema",
    "language": "Idioma",
    "density": "Densidad de filas",
    "peerColumns": "Mostrar seeders y leechers",
    "folder": "Carpeta de descargas",
    "folderHint": "Se usará para las nuevas transferencias.",
    "reuse": "Usar la última carpeta de destino",
    "autoplay": "Reproducir el siguiente",
    "awake": "Mantener la pantalla encendida",
    "systemHeading": "Configuración de Windows",
    "installed": "Versión instalada",
    "checkUpdates": "Buscar actualizaciones al iniciar y cada día",
    "installUpdates": "Instalar en segundo plano al dejar RustTorrent en la bandeja",
    "usage": "Compartir estadísticas de uso",
    "privateLog": "Registro privado",
}
ALIGNMENT_PAGES = {
    "appearance": ("theme", "language"),
    "library": ("density", "peerColumns"),
    "downloads": ("folder", "folderHint", "queueLimit", "defaultPaused", "reuse"),
    "connection": ("speedProfile", "profileScope", "schedule", "incoming"),
    "playback": ("seek", "seekHelp", "reopen", "framing", "autoplay", "awake"),
    "Windows": ("close", "startup", "alerts", "names", "systemHeading", "manage", "defaults"),
    "updates": ("installed", "runningVersion", "checkUpdates", "installUpdates"),
    "diagnostics": ("usage", "privateLog", "logFile"),
}
WHOLE_ROWS = {
    "peerColumns", "defaultPaused", "reuse", "schedule", "incoming", "autoplay", "awake",
    "close", "startup", "alerts", "names", "manage", "defaults", "checkUpdates", "installUpdates", "usage",
}
ROW_INSET = 16
ROW_GUTTER = 8
HIT_INSET = ROW_INSET - ROW_GUTTER


class SettingsProgress:
    """Track completed log records from the worker, even if a native UIA call hangs."""

    def __init__(self, path):
        self.path = path
        self.offset = 0
        self.stage = "starting the isolated desktop"
        self.started = self.last_progress = time.monotonic()
        self.next_poll = self.started

    def poll(self):
        try:
            with self.path.open("rb") as log:
                log.seek(self.offset)
                records = log.read().rpartition(b"\n")[0]
        except FileNotFoundError:
            return
        if records:
            self.offset += len(records) + 1
            self.stage = records.splitlines()[-1].decode("utf-8").partition("\t")[2]
            self.last_progress = time.monotonic()

    def check(self):
        now = time.monotonic()
        if now < self.next_poll:
            return
        self.next_poll = now + 1
        self.poll()
        if time.monotonic() - self.last_progress >= IDLE_TIMEOUT_SECONDS:
            raise TimeoutError(f"No new settings step for {IDLE_TIMEOUT_SECONDS} seconds")

    def describe(self):
        now = time.monotonic()
        return f"{self.stage} ({now - self.started:.0f}s elapsed, {now - self.last_progress:.0f}s on this step)"


def capture(app, language, theme, destination, disposable_clipboard=False, connection_only=False, quick=False,
            alignment=False):
    worker = Path(__file__).with_suffix(".ps1")
    labels = {**LABELS, **ALIGNMENT_LABELS} if alignment else LABELS
    if language != "es":
        catalogues = worker.resolve().parents[1] / "src-tauri" / "locales"
        translated = dict(line.split("\t", 1) for catalogue in catalogues.glob(f"*.{language}.tsv")
                          for line in catalogue.read_text(encoding="utf-8-sig").splitlines() if "\t" in line)
        labels = {key: translated[value] for key, value in labels.items()}
    if alignment:
        labels = {**labels, "Windows": "Windows", "logFile": "debug.log",
                  "pages": ALIGNMENT_PAGES, "wholeRows": sorted(WHOLE_ROWS)}
    weekdays = f"{labels['monShort']}–{labels['friShort']}"
    overnight_days = f"{labels['tueShort']}–{labels['friShort']}"
    default_rates = labels["scheduleRates"].format("1024" + labels["unit"], "128" + labels["unit"])
    next_morning = labels["nextDay"].format("06:30")
    def paused_schedule(days, start, end, rates):
        timing = labels["scheduleTiming"].format(days, start, end)
        return "\n".join((labels["scheduleOffHelp"], labels["scheduleOff"].format(timing), rates))

    maximum = "976562" + labels["unit"]
    labels = {**labels, "scheduleSummary": paused_schedule(weekdays, "09:00", "18:00", default_rates),
              "overnight": paused_schedule(overnight_days, "22:15", next_morning,
                                           labels["scheduleRates"].format(maximum, maximum))}
    with tempfile.TemporaryDirectory(prefix="rusttorrent-settings-layout-") as temp:
        work = Path(temp)
        (work / "labels.json").write_text(json.dumps(labels), encoding="utf-8")
        progress = SettingsProgress(work / "progress.log")
        try:
            # Bound both a single stalled native call and the entire five-layout run.
            options = [language, theme, *(["-DisposableClipboard"] if disposable_clipboard else []),
                       *(["-ConnectionOnly"] if connection_only else []), *(["-Quick"] if quick else []),
                       *(["-Alignment"] if alignment else [])]
            run_desktop(app, work, worker, options=options, tick=progress.check, timeout=1200,
                        helpers=("smoke_windows_transfer_rows.ps1",))
        except (TimeoutError, RuntimeError) as error:
            progress.poll()
            message = f"{language}/{theme}: {error}. Last step: {progress.describe()}"
            report = work / "error.txt"
            if isinstance(error, TimeoutError) and report.is_file():
                message += "\n" + report.read_text(encoding="utf-8-sig")
            raise type(error)(message) from error
        finally:
            if destination:
                destination.mkdir(parents=True, exist_ok=True)
                for path in (*work.glob("*.png"), work / "layout.json", work / "error.txt", progress.path):
                    if path.is_file():
                        shutil.copyfile(path, destination / f"{language}-{theme}-{path.name}")
        data = json.loads((work / "layout.json").read_text(encoding="utf-8-sig"))
        return data


def verify_hover(context, row, sample, sidebar):
    idle, hover, restored = sample["states"]
    for state, paint in zip(("idle", "hover", "restored"), sample["states"]):
        if not paint["gutters"] or paint["sidebar"] != sidebar["fill"] or paint["row"] == paint["sidebar"]:
            raise ValueError(f"{context}: missing clear {ROW_GUTTER} px gutters at {state}: {paint}")
    if idle["row"] != sample["page"] or idle["row"] == hover["row"] or restored != idle:
        raise ValueError(f"{context}: row did not highlight and return to idle: {sample['states']}")
    edge = sample["edge"]
    if edge["left"] != sidebar["right"] + ROW_GUTTER or any(
            abs(edge[side] - row[side]) > 1 for side in ("left", "right", "top", "bottom")):
        raise ValueError(f"{context}: the painted hover {edge} misses the clickable row {row}")
    if edge["pixels"] < 0.65 * (edge["right"] - edge["left"]) * (edge["bottom"] - edge["top"]):
        raise ValueError(f"{context}: the hover does not cover the whole row")


def verify_alignment(language, samples):
    failures = []
    for layout in ("attached", "detached", "attached-compact", "detached-compact"):
        compact = layout.endswith("-compact")
        pages = samples[layout]
        reference = pages["appearance"]
        baseline = None
        for page, keys in ALIGNMENT_PAGES.items():
            sample = pages[page]
            context = f"{language}/{layout}/{page}"
            if compact:
                toolbar = sample["items"].get("toolbar")
                if not toolbar:
                    failures.append(f"{context}: missing compact header")
                    continue
                boundary = toolbar["left"]
            else:
                sidebar = sample["sidebar"]
                boundary = sidebar[0]["right"]
                if len(sidebar) != 3 or any(abs(s["right"] - s["hitRight"] - 6) > 1
                                            or abs(s["right"] - boundary) > 1
                                            or s["fill"] != sidebar[0]["fill"] for s in sidebar):
                    failures.append(f"{context}: inconsistent sidebar boundary {sidebar}")
                if page in ("Windows", "connection"):
                    key = "close" if page == "Windows" else "schedule"
                    verify_hover(context, sample["items"][key], sample["hover"], sidebar[0])
            if baseline is None:
                baseline = boundary
            if abs(boundary - baseline) > 1:
                failures.append(f"{context}: page edge moved from {baseline} to {boundary}")
            expected = boundary + ROW_INSET
            if page == "connection" and ("dividers" in sample or not compact):
                row = sample["items"]["schedule"]
                verify_schedule_dividers(context, sample["dividers"], row)
                verify_schedule_definitions(context, row, sample["scheduleInk"])
            if layout.startswith("attached") and sample["client"] != ([680, 470] if compact else [1120, 720]):
                failures.append(f"{context}: wrong manager size {sample['client']}")
            if sample["client"] != reference["client"]:
                failures.append(f"{context}: window size changed while navigating")
            required = {"toolbar"} if compact else {"heading"}
            required.update(keys[:2] if compact else keys)
            for key in sorted(required - sample["items"].keys()):
                failures.append(f"{context}: missing {key}")
            for key, item in sample["items"].items():
                if key == "toolbar":
                    continue
                if item["bottom"] > sample["footer"] - 4:
                    if key in required:
                        failures.append(f"{context}: {key} reaches the footer")
                    continue
                inset = HIT_INSET if key in WHOLE_ROWS else 0
                origin = item["left"] + inset
                if abs(origin - expected) > 1:
                    failures.append(f"{context}: {key} starts at {origin}, expected {expected}")
                # Glyphs such as I have a small side bearing. Check the actual
                # title and its wrapped help independently of UIA bounds.
                ink = item["ink"]
                if not ink or any(not -1 <= x - expected <= 3 for x in ink):
                    failures.append(f"{context}: {key} painted at {ink}, expected the text edge at {expected}")
    if failures:
        raise ValueError("\n".join(failures))


def center(rect, axis):
    edges = ("left", "right") if axis == "x" else ("top", "bottom")
    return sum(rect[edge] for edge in edges) / 2


def verify_caption_spacing(context, row, caption, *, uia_edge=False):
    upper = caption["top"] - row["top"]
    lower = row["bottom"] - caption["bottom"]
    # UIA rounds a transparent hit target independently from the glyph raster.
    if min(upper, lower) < (9 if uia_edge else 10):
        raise ValueError(f"{context}: painted text has only {upper} px above and {lower} px below")
    # Measure empty scanlines between the glyphs. They include font bearings as well
    # as the four-point paragraph gap, and vary with descenders and diacritics.
    gap = caption["lineGap"]
    if not 4 <= gap <= 14:
        raise ValueError(f"{context}: painted title and help have {gap} px of separation")


def verify_section_choices(language, sample, client):
    context = f"{language} Settings sections at {client}"
    if sample["client"] != client:
        raise ValueError(f"{context}: wrong client area {sample['client']}")
    previous = None
    for key in ("appearance", "library", "downloads", "connection", "playback", "Windows", "updates", "diagnostics"):
        row = sample["rows"][key]
        if (not 0 <= row["left"] < row["right"] <= client[0] or
                not 0 <= row["top"] < row["bottom"] <= client[1] or
                abs(row["bottom"] - row["top"] - 32) > 1 or row.get("inkHeight", 0) < 8):
            raise ValueError(f"{context}: clipped or missing {key} at {row}")
        if previous and (not -1 <= row["top"] - previous["bottom"] <= 4 or
                         any(abs(row[edge] - previous[edge]) > 1 for edge in ("left", "right"))):
            raise ValueError(f"{context}: misaligned {key} at {row} following {previous}")
        previous = row


def verify_compact_attached(language, sample):
    context = f"{language} compact attached Settings"
    if sample["client"] != [680, 470]:
        raise ValueError(f"{context}: expected a 680 by 470 client, got {sample['client']}")
    left, top = sample["clientLeft"], sample["clientTop"]
    for first, second in (("section", "search"), ("cancel", "save")):
        a, b = sample[first], sample[second]
        if (any(abs(a[edge] - b[edge]) > 1 for edge in ("top", "bottom"))
                or not left <= a["left"] < a["right"] <= b["left"] - 7 < b["right"] <= left + 680):
            raise ValueError(f"{context}: {first} and {second} do not share a row: {a} and {b}")
        for target in (a, b):
            if abs(target["bottom"] - target["top"] - 32) > 1 or not top <= target["top"] < target["bottom"] <= top + 470:
                raise ValueError(f"{context}: incorrect control height or clipping at {target}")
    if sample["search"]["bottom"] >= sample["cancel"]["top"]:
        raise ValueError(f"{context}: the header and footer overlap")
    verify_section_choices(language, sample["choices"], [680, 470])


def verify_connection_fit(language, size, states):
    reference = states["off"]
    for mode in (("off", "on", "pending", "restored") if size == "attached" else ("off", "pending", "restored")):
        sample = states[mode]
        context = f"{language} {size} Connection {mode}"
        if size == "attached" and sample["client"] != [1120, 720]:
            raise ValueError(f"{context}: expected a 1120 by 720 client area, got {sample['client']}")
        if size == "compact-short" and (sample["width"], sample["height"]) != (520, 450):
            raise ValueError(f"{context}: expected a 520 by 450 Windows frame")
        for key in ("download", "upload", "cancel", "save"):
            if any(abs(sample[key][edge] - reference[key][edge]) > 1 for edge in ("top", "bottom", "left", "right")):
                raise ValueError(f"{context}: {key} moved from {reference[key]} to {sample[key]}")
        if abs(sample["divider"] - reference["divider"]) > 1:
            raise ValueError(f"{context}: the footer divider moved")
        row = sample["incoming"]
        caption = sample.get("ink", {}).get("caption")
        if row["bottom"] > sample["divider"] or not caption:
            raise ValueError(f"{context}: the final setting {row} is clipped by the footer at {sample['divider']}")
        verify_caption_spacing(context, row, caption, uia_edge=True)
        save = sample["save"]
        previous = None
        for key in (("saveRestart", "cancel", "save") if mode == "pending" else ("cancel", "save")):
            target = sample[key]
            if (abs(target["bottom"] - target["top"] - 32) > 1 or
                    any(abs(target[edge] - save[edge]) > 1 for edge in ("top", "bottom")) or
                    (previous and target["left"] - previous["right"] < 7)):
                raise ValueError(f"{context}: misaligned footer button {key} at {target}")
            previous = target
        if mode == "pending":
            button = sample["saveRestart"]
            ink = sample["restartInk"]
            left = ink["left"] - button["left"]
            right = button["right"] - ink["right"]
            # TEXT_BUTTON_INSET is 12 logical pixels per side. Allow for raster rounding.
            if min(left, right) < 11 or abs(left - right) > 3:
                raise ValueError(f"{context}: restart text insets are {left} px left and {right} px right")


def verify_windows_viewport(context, page, target):
    viewport = page["viewport"]
    top, bottom = viewport["top"], viewport["bottom"]
    section, save = page["items"]["section"], page["items"]["save"]
    if not section["bottom"] <= viewport["header"] < top < bottom <= viewport["footer"] < save["top"]:
        raise ValueError(f"{context}: unexpected scroll track or dividers {viewport}")
    for key in ("close", "startup", "alerts", "names", "manage", "defaults"):
        row = page["items"][key]
        # The full accessibility bounds stay stable while an edge can
        # reduce both 10 px vertical insets to 5 px each.
        clipped = max(0, top - row["top"]) + max(0, row["bottom"] - bottom)
        fits = clipped <= 10
        ink = viewport["ink"].get(key)
        if not fits and ink:
            raise ValueError(f"{context}: partial {key} row {row['top']}..{row['bottom']} paints at {ink} "
                             f"with viewport {top}..{bottom}")
        if (fits or key == target) and not ink:
            raise ValueError(f"{context}: missing complete {key} row in viewport {top}..{bottom}")


def verify_windows(size, top, bottom, *intermediate):
    switches = ("close", "startup", "alerts", "names")
    shortcuts = ("manage", "defaults")
    keys = switches + shortcuts
    visible = {}
    for page in (top, bottom, *intermediate):
        footer = page["items"]["save"]
        if not 0 <= page["height"] - footer["bottom"] <= 48:
            raise ValueError(f"{size}: Save is outside its footer")
        rows = page["items"]
        for upper, lower in zip(keys, keys[1:]):
            if upper in rows and lower in rows and rows[upper]["bottom"] > rows[lower]["top"]:
                raise ValueError(f"{size}: {upper} overlaps {lower}")
        for key, ink in page["paint"].items():
            # Prefer a top/bottom frame where the row does not have keyboard focus.
            visible.setdefault(key, (rows[key], ink, page is not top))
    missing = set(keys) - visible.keys()
    if missing:
        raise ValueError(f"{size}: no fully visible capture for {sorted(missing)}")
    reference, first_ink, _ = visible["close"]
    # The scroll track lies beyond a clear strip outside the clickable row.
    if not 7 <= top["items"]["save"]["right"] - reference["right"] - ROW_GUTTER <= 14:
        raise ValueError(f"{size}: the scroll gutter has no dedicated space")
    for key in keys:
        row, ink, scrolled = visible[key]
        if not row["focusable"] or not 0 < row["left"] < row["right"] < top["width"]:
            raise ValueError(f"{size}: {key} is clipped or unreachable by keyboard")
        if any(abs(row[edge] - reference[edge]) > 2 for edge in ("left", "right")):
            raise ValueError(f"{size}: {key} has a different clickable column")
        if not {"caption", "mark"} <= ink.keys():
            raise ValueError(f"{size}: {key} has no separate visible caption and control")
        caption, mark = ink["caption"], ink["mark"]
        if key == "startup":
            verify_caption_spacing(f"{size} Windows startup", row, caption)
        if not HIT_INSET <= caption["left"] - row["left"] <= HIT_INSET + 3:
            raise ValueError(f"{size}: {key} label lacks its inner margin")
        if key in switches:
            if not HIT_INSET <= row["right"] - mark["right"] <= HIT_INSET + 3:
                raise ValueError(f"{size}: {key} switch lacks its inner margin")
            upper, lower = mark["top"] - row["top"], row["bottom"] - mark["bottom"]
            # A fractional scroll can round the UIA rectangle and the rasterized track onto
            # adjacent pixels. Accept 9/11 solely for a full-height, centred track after scrolling.
            rounded = (scrolled and sorted((upper, lower)) == [9, 11]
                       and row["bottom"] - row["top"] == 40 and mark["bottom"] - mark["top"] == 20)
            if min(upper, lower) < 10 and not rounded:
                raise ValueError(f"{size}: {key} switch has vertical margins of {upper} and {lower} px")
        if abs(caption["left"] - first_ink["caption"]["left"]) > 3:
            raise ValueError(f"{size}: {key} text starts outside the shared column")
        if mark["left"] - caption["right"] < 8:
            raise ValueError(f"{size}: {key} text runs into its trailing control")
        if abs(center(mark, "x") - center(first_ink["mark"], "x")) > 3:
            raise ValueError(f"{size}: {key} icon or switch misses the vertical control axis")
        for part in (mark, caption):
            if abs(center(part, "y") - center(row, "y")) > 3.5:
                raise ValueError(f"{size}: {key} text or control is off-centre vertically: {part}")
        if key in shortcuts:
            track = first_ink["mark"]
            if not 5 <= mark["right"] - mark["left"] < track["right"] - track["left"]:
                raise ValueError(f"{size}: {key} has no distinct external-link icon")
    actions = [visible[key][0] for key in shortcuts]
    if abs((actions[0]["bottom"] - actions[0]["top"]) - (actions[1]["bottom"] - actions[1]["top"])) > 2:
        raise ValueError(f"{size}: the two system shortcuts have different heights")
    if bottom["items"]["save"]["top"] - bottom["items"]["defaults"]["bottom"] < 4:
        raise ValueError(f"{size}: the last system action is hidden by the footer")


def verify_label(size, label, control):
    if label["right"] <= control["left"] + 1:
        if abs(label["top"] + label["bottom"] - control["top"] - control["bottom"]) > 5:
            raise ValueError(f"{size}: the label and control have different vertical centres")
    elif not (abs(label["left"] - control["left"]) <= 2 and label["bottom"] <= control["top"]):
        raise ValueError(f"{size}: the label overlaps its control")


def verify_selector(size, control, ink):
    if not {"caption", "mark"} <= ink.keys():
        raise ValueError(f"{size}: the selected value or arrow is not visible in the capture")
    insets = ink["caption"]["left"] - control["left"], control["right"] - ink["mark"]["right"]
    if min(insets) < 15 or abs(insets[0] - insets[1]) > 4:
        raise ValueError(f"{size}: the selector text and arrow have uneven inner margins {insets}")
    if abs(center(ink["caption"], "y") - center(control, "y")) > 3:
        raise ValueError(f"{size}: the selected value is vertically off-centre")
    if abs(center(ink["mark"], "y") - center(control, "y")) > 1:
        raise ValueError(f"{size}: the arrow is vertically off-centre")


def verify_navigation(size, page):
    combo = page["items"]["section"]
    search = page["items"]["search"]
    navigation = page["navigation"]
    if "section-label" in page["items"] or abs(center(combo, "y") - center(search, "y")) > 3:
        raise ValueError(f"{size}: the native window needs a single row for navigation and search")
    if search["left"] - combo["right"] < 6:
        raise ValueError(f"{size}: the section selector crowds the settings search")
    bottom_gap = navigation["separatorBelow"] - combo["bottom"]
    if bottom_gap < 8:
        raise ValueError(f"{size}: the header controls sit only {bottom_gap} px from the divider")
    verify_selector(f"{size} navigation", combo, navigation["ink"])


def verify_playback(size, page):
    items = page["items"]
    for key in ("seek", "reopen", "framing"):
        field = items[key]
        label = items[f"{key}-label"]
        if key == "seek":
            help_text = items["seekHelp"]
            if abs(label["left"] - help_text["left"]) > 2 or not 0 <= help_text["top"] - label["bottom"] <= 6:
                raise ValueError(f"{size}: seek help is detached from its label")
            label = dict(label, right=max(label["right"], help_text["right"]), bottom=help_text["bottom"])
        verify_label(size, label, field)
        verify_selector(f"{size} {key}", field, page["paint"][key])
        if not field["focusable"]:
            raise ValueError(f"{size}: {key} is unreachable by keyboard")
        if edge_pair(field) != edge_pair(items["seek"]):
            raise ValueError(f"{size}: selector widths differ")


def verify_schedule_definitions(context, row, ink):
    caption, preview = ink["caption"], ink["preview"]
    details = preview["lines"]
    entries = [line for line in details if "valueLeft" in line]
    if len(entries) != 2:
        raise ValueError(f"{context}: expected a painted label and value for both hours and limits, saw {details}")
    if preview.get("rule"):
        raise ValueError(f"{context}: the saved schedule still has a vertical accent")
    for line in entries:
        if line["valueLeft"] - line["labelRight"] < 12:
            raise ValueError(f"{context}: the schedule label touches its value: {line}")
        if abs(line["left"] - caption["left"]) > 2:
            raise ValueError(f"{context}: the saved label misses the title edge: {line}")
        if abs(line["left"] - entries[0]["left"]) > 2 or abs(line["valueLeft"] - entries[0]["valueLeft"]) > 2:
            raise ValueError(f"{context}: the schedule label or value is outside its column: {line}")
    for line in details:
        if row["right"] - line["right"] < HIT_INSET - 1:
            raise ValueError(f"{context}: a schedule value reaches the trailing inset: {line}")
        if "valueLeft" not in line and abs(line["left"] - entries[0]["valueLeft"]) > 2:
            raise ValueError(f"{context}: a wrapped schedule value leaves its column: {line}")


def verify_schedule_header(context, edge, ink):
    caption, track = ink["caption"], ink["mark"]
    lines = caption["lines"]
    if len(lines) < 2:
        raise ValueError(f"{context}: a schedule title and its explanation must be visible together")
    title, *note = lines
    if abs(center(title, "y") - center(track, "y")) > 3 or not 9 <= track["top"] - edge["top"] <= 12:
        raise ValueError(f"{context}: switch must line up with its title and upper inset: {title}, {track}")
    if any(not HIT_INSET <= margin <= HIT_INSET + 3
           for margin in (title["left"] - edge["left"], edge["right"] - track["right"])):
        raise ValueError(f"{context}: title or switch is too close to its side of the header")
    if note[0]["top"] < track["bottom"] + 3:
        raise ValueError(f"{context}: the note sits beside the track or touches it")
    for line in note:
        if abs(line["left"] - title["left"]) > 2 or track["left"] - line["right"] < 15:
            raise ValueError(f"{context}: a line of the note reaches the switch column or misses the title edge: {line}")
    verify_caption_spacing(context, edge, caption)


def verify_schedule_dividers(context, dividers, row):
    if not dividers["plain"] or not dividers["gutters"]:
        raise ValueError(f"{context}: the schedule must have clear sides and no enclosing surface")
    if abs(row["top"] - dividers["top"] - 8) > 1:
        raise ValueError(f"{context}: the top divider needs 7 px of clear space above the header")
    for name in ("first", "last"):
        rule = dividers[name]
        margins = rule["left"] - row["left"], row["right"] - rule["right"]
        if not rule["single"] or any(abs(m - HIT_INSET) > 1 for m in margins):
            raise ValueError(f"{context}: {name} divider must be 1 px tall and span the text column: {rule}")
    if edge_pair(dividers["first"]) != edge_pair(dividers["last"]):
        raise ValueError(f"{context}: the two schedule dividers have different widths")


def verify_connection_highlight(size, sample):
    row, hover, focus = (sample[name] for name in ("row", "hover", "focus"))
    context = f"{size} connection schedule"
    for name, paint in (("hover", hover), ("focus", focus)):
        if any(abs(paint[edge] - row[edge]) > 2 for edge in ("left", "right", "top", "bottom")):
            raise ValueError(f"{context}: {name} does not outline the clickable row: {paint} vs {row}")
    area = (hover["right"] - hover["left"]) * (hover["bottom"] - hover["top"])
    if hover["pixels"] < 0.65 * area:
        raise ValueError(f"{context}: moving the pointer did not highlight the whole row")
    if not 0 < focus["pixels"] < hover["pixels"]:
        raise ValueError(f"{context}: the focused switch has no separate keyboard outline")
    ink = sample["ink"]
    if not {"caption", "mark"} <= ink.keys():
        raise ValueError(f"{context}: the caption or switch is missing")
    caption, mark = ink["caption"], ink["mark"]
    # The untouched row is transparent. Its hover fill supplies the painted
    # boundary; UIA can round the whole rectangle one pixel away from that edge.
    for state, reading, edge in (("rest", sample["restInk"], hover), ("hover", ink, hover),
                                 ("focus", sample["focusInk"], focus)):
        verify_schedule_header(f"{context} at {state}", edge, reading)
        verify_schedule_definitions(f"{context} at {state}", edge, reading)
        details = reading["preview"]["lines"]
        if len(details) != 2:
            raise ValueError(f"{context}: expected two saved values below the header on {state}: {details}")
        timing, limits = details
        # Six logical points precede the first line box. Painted ink starts
        # slightly lower depending on language and the Windows font.
        gap = timing["top"] - row["bottom"]
        if not 6 <= gap <= 13 or not 3 <= limits["top"] - timing["bottom"] <= 13:
            raise ValueError(f"{context}: {gap} px before the saved hours or misplaced limits on {state}: {details}")
        if reading["caption"] != caption or reading["preview"] != ink["preview"]:
            raise ValueError(f"{context}: header or saved values move on {state}")
    verify_speed_profile(size, sample["profile"], caption)
    dividers = sample["dividers"]
    verify_schedule_dividers(context, dividers, row)
    for name, paint in (("hover", hover), ("focus", focus)):
        if not sample[f"{name}Gutters"] or any(abs(paint[side] - row[side]) > 1 for side in ("left", "right")):
            raise ValueError(f"{context}: {name} paint must cover the clickable row and leave clear gutters")
    bottom = dividers["bottom"] - ink["preview"]["lines"][-1]["bottom"]
    if not 8 <= bottom <= 17:
        raise ValueError(f"{context}: the last saved value ends {bottom} px above the lower divider")
    profile = sample["profile"]
    if not 7 <= profile["dividerGap"] <= 22:
        raise ValueError(f"{context}: gap after the speed profile is {profile['dividerGap']} px")
    if profile["fill"] != dividers["page"] or sample["fill"] != dividers["page"]:
        raise ValueError(f"{context}: schedule and speed profile must share the page background")
    if any(abs(dividers["first"][side] - profile["span"][side]) > 1 for side in ("left", "right")):
        raise ValueError(f"{context}: the dividers do not align with the speed fields")
    if abs(profile["span"]["left"] - caption["left"]) > 3 or abs(profile["span"]["right"] - mark["right"]) > 2:
        raise ValueError(f"{context}: the rate controls miss the schedule caption or switch column")
    if not 7 <= sample["groupGap"] <= 16:
        raise ValueError(f"{context}: expected a visible gap before peer connections, got {sample['groupGap']} px")
    peer = sample["peerInk"]
    if abs(peer["caption"]["left"] - caption["left"]) > 3 or abs(peer["mark"]["right"] - mark["right"]) > 2:
        raise ValueError(f"{context}: the peer setting uses different text or switch edges")
    peer_row = sample["peerRow"]
    peer_edge = sample["peerEdge"]
    if not sample["peerGutters"] or any(abs(peer_edge[side] - row[side]) > 1 for side in ("left", "right")):
        raise ValueError(f"{size}: the peer highlight does not share the schedule gutters")
    if any(abs(peer_edge[edge] - peer_row[edge]) > 2 for edge in ("left", "right", "top", "bottom")):
        raise ValueError(f"{size}: incoming connection highlight {peer_edge} misses the edges of its hit target {peer_row}")
    verify_caption_spacing(f"{size} incoming connections", peer_edge, peer["caption"])
    if (peer["mark"]["left"] - peer["caption"]["right"] < 8
            or any(abs(center(peer[key], "y") - center(peer_edge, "y")) > 3 for key in ("caption", "mark"))):
        raise ValueError(f"{size}: incoming connection text is crowded or off-centre against its switch")
    if abs(sample["groupGap"] - (peer_row["top"] - dividers["bottom"])) > 2:
        raise ValueError(f"{context}: the gap before peer connections crosses another painted surface")


def edge_pair(row):
    return row["left"], row["right"]


def verify_speed_profile(size, sample, schedule_caption):
    fields, units = sample["items"], sample["units"]
    profile = fields["speedProfile"]
    if units:
        raise ValueError(f"{size}: speed units were rendered separately from their values")
    span = sample["span"]
    # All three desktop translations fit three fields across the 400-pixel
    # content span in the compact 520 × 450 Windows frame.
    if span["right"] - span["left"] >= 400 and not sample["threeColumns"]:
        raise ValueError(f"{size}: the profile and both rates should share one row at this width")
    if sample["threeColumns"]:
        names = ("speedProfile", "download", "upload")
        previous = None
        for key in names:
            label, field = fields[f"{key}-label"], fields[key]
            if (abs(label["left"] - field["left"]) > 2 or abs(label["top"] - span["top"]) > 1
                    or not 3 <= field["top"] - label["bottom"] <= 7 or label["right"] > field["right"]):
                raise ValueError(f"{size}: {key} caption is crowded or misaligned above its field")
            glyphs = sample["labelInk"][key]
            ink = sample["fieldInk"][key]
            if (abs(glyphs["left"] - field["left"]) > 2 or glyphs["right"] > field["right"]
                    or ink["surfaceTop"] - glyphs["bottom"] < 4 or ink["fill"] == sample["fill"]):
                raise ValueError(f"{size}: {key} label ink touches its neighbours or the panel")
            if (abs(field["top"] - profile["top"]) > 1 or abs(field["bottom"] - field["top"] - 32) > 1
                    or abs((field["right"] - field["left"]) - (profile["right"] - profile["left"])) > 2
                    or previous and not 10 <= field["left"] - previous["right"] <= 14):
                raise ValueError(f"{size}: {key} breaks the common baseline, height or column width")
            previous = field
            if key == "speedProfile":
                verify_selector(size, field, ink)
            elif (min(ink["left"] - field["left"], field["right"] - ink["right"]) < 9
                  or abs(center(ink, "x") - center(field, "x")) > 3
                  or abs(center(ink, "y") - center(field, "y")) > 3):
                raise ValueError(f"{size}: {key} value or units are clipped or off-centre")
        scope = fields["profileScope-label"]
        if (abs(scope["left"] - profile["left"]) > 1 or not 4 <= scope["top"] - profile["bottom"] <= 12
                or scope["right"] > span["right"] + 1 or scope["bottom"] > fields["save"]["top"] - 8
                or abs(scope["left"] - schedule_caption["left"]) > 3):
            raise ValueError(f"{size}: the shared profile explanation misses its fields or the fixed footer")
        return
    download, upload = (sample["cards"][key] for key in ("download", "upload"))
    for key, card in (("download", download), ("upload", upload)):
        label, field = fields[f"{key}-label"], fields[key]
        if card["fill"] == sample["fill"] or card["fill"] == card["inputFill"]:
            raise ValueError(f"{size}: {key} caption and input lack a common visible surface")
        if any(not 8 <= inset <= 12 for inset in (label["left"] - card["left"], card["right"] - field["right"])):
            raise ValueError(f"{size}: {key} caption or value touches the edge of its surface")
        if not 5 <= card["bottom"] - field["bottom"] <= 8:
            raise ValueError(f"{size}: {key} input lacks bottom padding")
        if label["right"] <= field["left"]:
            if (field["left"] - label["right"] < 6 or abs(center(label, "y") - center(field, "y")) > 3
                    or not 5 <= field["top"] - card["top"] <= 8):
                raise ValueError(f"{size}: {key} caption and value are crowded or misaligned")
        elif (field["top"] - label["bottom"] < 3 or abs(label["left"] - field["left"]) > 2
              or label["top"] - card["top"] < 5):
            raise ValueError(f"{size}: {key} caption and value overlap in their narrow surface")
        if abs(field["bottom"] - field["top"] - (profile["bottom"] - profile["top"])) > 1:
            raise ValueError(f"{size}: {key} field height differs from the profile selector")
    title, scope = fields["speedProfile-label"], fields["profileScope-label"]
    if size.endswith(" compact") and scope["bottom"] - scope["top"] > title["bottom"] - title["top"] + 2:
        raise ValueError(f"{size}: the profile selector forces its short explanation onto two lines")
    if abs(title["left"] - scope["left"]) > 1 or not 3 <= scope["top"] - title["bottom"] <= 7:
        raise ValueError(f"{size}: the speed profile explanation is detached from its title")
    verify_label(size, dict(title, right=max(title["right"], scope["right"]), bottom=scope["bottom"]), profile)
    if any(abs(item["left"] - schedule_caption["left"]) > 3 for item in (title, download)):
        raise ValueError(f"{size}: the profile, rate columns and schedule do not start on the same edge")
    if abs(profile["right"] - upload["right"]) > 2 or not 12 <= upload["left"] - download["right"] <= 20:
        raise ValueError(f"{size}: the two speed fields break the profile column layout")
    if (abs((download["right"] - download["left"]) - (upload["right"] - upload["left"])) > 2
            or abs(download["top"] - upload["top"]) > 1
            or download["bottom"] > fields["save"]["top"] - 4):
        raise ValueError(f"{size}: the speed fields have different sizes or are clipped by the footer")


def verify_expanded_schedule(size, sample):
    items = sample["expanded"]
    if "overnight" in items:
        overnight = items["overnight"]
        verify_schedule_dividers(f"{size} overnight draft", overnight["dividers"], overnight["row"])
        verify_schedule_definitions(f"{size} overnight draft at maximum rate", overnight["row"], overnight["ink"])
    # The resting row is transparent. Measure its margins against the visible
    # outline and verify the independently rounded accessibility bounds below.
    verify_schedule_header(f"{size} expanded schedule", items["headerHoverEdge"], items["headerInk"])
    for state in ("Hover", "Focus"):
        edge, ink = items[f"header{state}Edge"], items[f"header{state}Ink"]
        if not items[f"header{state}Gutters"] or any(
                abs(edge[k] - items["headerRow"][k]) > 1 for k in ("left", "right", "top", "bottom")):
            raise ValueError(f"{size}: the expanded {state.lower()} outline misses the header")
        verify_schedule_header(f"{size} expanded {state.lower()}", edge, ink)
        if ink["caption"] != items["headerInk"]["caption"]:
            raise ValueError(f"{size}: the expanded title or note moved on {state.lower()}")
    monday, sunday, start, end = (items[key] for key in ("monday", "sunday", "startTime", "endTime"))
    title_left = sample["ink"]["caption"]["left"]
    if any(abs(item["left"] - title_left) > 3 for item in (monday, start)):
        raise ValueError(f"{size}: the weekdays or time fields do not start beneath the switch caption")
    if abs(monday["top"] - sunday["top"]) > 1 or abs(start["top"] - end["top"]) > 1:
        raise ValueError(f"{size}: the weekday buttons or time fields do not share a baseline")
    if abs(sunday["right"] - end["right"]) > 2:
        raise ValueError(f"{size}: Sunday misses the right edge of the end time")
    previous = None
    for index, key in enumerate(("monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday")):
        button = items[key]
        if (abs(button["top"] - monday["top"]) > 1 or abs(button["bottom"] - button["top"] - 32) > 1
                or abs((button["right"] - button["left"]) - (monday["right"] - monday["left"])) > 2
                or previous and not 3 <= button["left"] - previous["right"] <= 5):
            raise ValueError(f"{size}: {key} differs in size or spacing from its neighbouring day")
        previous = button
        marker = button["marker"]
        if index < 5:
            if (not marker or not 12 <= marker["right"] - marker["left"] <= 16
                    or not 1 <= marker["bottom"] - marker["top"] <= 3 or abs(center(button, "x") - center(marker, "x")) > 2
                    or not 3 <= button["bottom"] - marker["bottom"] <= 5):
                raise ValueError(f"{size}: the selected {key} has no distinct inset marker")
        elif marker:
            raise ValueError(f"{size}: the unselected {key} has a spurious day marker")
    if not (items["schedule"]["bottom"] <= monday["top"] < monday["bottom"] < start["top"]
            < start["bottom"] <= items["save"]["top"] - 4):
        raise ValueError(f"{size}: the expanded schedule overlaps another control or its footer")
    span = sample["profile"]["span"]
    if (abs(start["left"] - span["left"]) > 2 or abs(end["right"] - span["right"]) > 2
            or abs((start["right"] - start["left"]) - (end["right"] - end["left"])) > 2
            or not 12 <= end["left"] - start["right"] <= 20):
        raise ValueError(f"{size}: the schedule time fields do not fill two equal columns inside the profile")
    if start["fill"] != end["fill"] or start["fill"] == items["clockGutter"]:
        raise ValueError(f"{size}: one or both time fields are indistinguishable from the page")
    if sunday["right"] > items["schedule"]["right"] - HIT_INSET + 1:
        raise ValueError(f"{size}: the last weekday reaches the row edge")


def verify_minimum_windows(lang, samples):
    first = samples["minimum-top"]
    verify_windows_viewport(f"{lang} minimum top", first, "close")
    step = samples["minimum-step"]
    if step["items"]["close"]["top"] >= first["items"]["close"]["top"]:
        raise ValueError(f"{lang}: the Windows page did not move after a wheel tick")
    verify_windows_viewport(f"{lang} minimum wheel tick", step, "startup")
    verify_windows_viewport(f"{lang} minimum notifications", samples["minimum-notifications"], "names")
    verify_windows(f"{lang} minimum", first, samples["minimum-bottom"], samples["minimum-notifications"])
    verify_navigation(f"{lang} minimum", first)
    for route in ("bottom", "keyboard"):
        last = samples[f"minimum-{route}"]
        footer = last["items"]["save"]
        action = last["items"]["defaults"]
        if (not 0 <= last["height"] - footer["bottom"] <= 48 or
                not 0 < action["top"] < action["bottom"] <= footer["top"] - 4 or
                first["items"]["close"]["top"] <= last["items"].get("close", {"top": -1})["top"]):
            raise ValueError(f"{lang}: the last action cannot be reached above the footer at minimum size ({route})")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--capture-directory", type=Path, help="Save native screenshots and UI Automation coordinates.")
    parser.add_argument("--language", choices=("es", "en", "fr"), help="Check one language. By default all three are checked.")
    parser.add_argument("--theme", choices=("dark", "light"), help="Override the usual theme for each language.")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--alignment", action="store_true",
                      help="Measure the text column in all eight Settings pages, attached, detached and compact.")
    mode.add_argument("--connection-only", action="store_true",
                      help="Check Connection, its footer and the section selectors in the default and short windows.")
    mode.add_argument("--quick", action="store_true",
                      help="Run the Connection checks plus Windows settings at 510 by 320, including row clipping, "
                           "wheel scrolling and Tab navigation to the last shortcut.")
    parser.add_argument("--disposable-clipboard", action="store_true",
                        help="Exercise Ctrl+V on a disposable Windows runner. Replaces its clipboard contents.")
    args = parser.parse_args()
    app = args.application.resolve(strict=True)
    samples = {lang: capture(app, lang, args.theme or theme, args.capture_directory, args.disposable_clipboard,
                             args.connection_only, args.quick, args.alignment) for lang, theme in
               (("es", "dark"), ("en", "dark"), ("fr", "light")) if args.language in (None, lang)}
    for lang, samples_by_size in samples.items():
        if args.alignment:
            verify_alignment(lang, samples_by_size)
            continue
        verify_compact_attached(lang, samples_by_size["attached-compact"])
        verify_section_choices(lang, samples_by_size["minimum-choices"], [510, 320])
        for size in ("attached", "compact-short"):
            verify_connection_fit(lang, size, samples_by_size[f"{size}-fit"])
        if args.connection_only:
            continue
        verify_minimum_windows(lang, samples_by_size)
        if args.quick:
            continue
        hit = samples_by_size["compact-search"]
        row, caption, section = hit["row"], hit["ink"]["caption"], hit["ink"]["mark"]
        if not hit["gutters"] or edge_pair(row) != edge_pair(samples_by_size["compact-top"]["items"]["close"]):
            raise ValueError(f"{lang}: the search result does not share the Windows row gutters")
        if not (HIT_INSET - 1 <= caption["left"] - row["left"] <= HIT_INSET + 3
                and HIT_INSET - 1 <= row["right"] - section["right"] <= HIT_INSET + 3
                and section["left"] - caption["right"] >= 12):
            raise ValueError(f"{lang}: painted search title and section are too close to each other or their edges")
        for name in ("attached", "normal", "compact", "compact-short", "minimum"):
            verify_connection_highlight(f"{lang} {name}", samples_by_size[f"{name}-connection-highlight"])
        for name in ("compact", "normal"):
            verify_expanded_schedule(f"{lang} {name}", samples_by_size[f"{name}-connection-highlight"])
        for name in ("normal", "compact"):
            size = f"{lang} {name}"
            windows = samples_by_size[f"{name}-top"]
            playback = samples_by_size[f"{name}-playback"]
            verify_windows(size, windows, samples_by_size[f"{name}-bottom"])
            verify_playback(size, playback)
            if name == "normal":
                if not {"manage", "defaults"} <= windows["paint"].keys():
                    raise ValueError(f"{size}: system shortcuts are not fully visible before scrolling")
            else:
                verify_navigation(size, windows)
            row_ink = windows["paint"]["close"]
            if abs(row_ink["mark"]["right"] - playback["items"]["seek"]["right"]) > 2:
                raise ValueError(f"{size}: the setting switch and playback selector end on different edges")
            if abs(row_ink["caption"]["left"] - playback["items"]["seek-label"]["left"]) > 3:
                raise ValueError(f"{size}: the setting and playback captions start on different edges")
    if args.alignment:
        print(f"Verified all eight Settings pages ({', '.join(samples)}) in four layouts using UIA and painted labels.")
        raise SystemExit(0)
    if args.connection_only:
        print(f"Verified Connection and its footer ({', '.join(samples)}) at default and short window sizes.")
        raise SystemExit(0)
    if args.quick:
        print(f"Verified Connection and minimum-size Windows settings ({', '.join(samples)}), "
              "including painted rows, wheel scrolling and keyboard navigation.")
        raise SystemExit(0)
    print(f"Verified native settings ({', '.join(samples)}) at four window sizes, including painted text, "
          "switches and shortcut icons, accessible descriptions, keyboard selection and the pinned footer.")
