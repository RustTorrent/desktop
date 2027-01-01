"""Combine the three WiX packages into a single Windows Installer download.

Use an English database as the fallback. The embedded language transforms
contain localization changes only. All editions share a single cabinet, product
identity, executable, upgrade family, startup policy and installation sequence.
Run on Windows before signing the final MSI.
"""
import argparse
from contextlib import contextmanager
import ctypes as c
from pathlib import Path
import shutil
import tempfile

msi = c.WinDLL("msi")
H = c.c_uint
W = c.c_wchar_p
P = c.POINTER(H)
TRANSFORMS = {
    3082: (3082, 1034, 2058, 4106, 5130, 6154, 7178, 8202, 9226, 10250, 11274,
           12298, 13322, 14346, 15370, 16394, 17418, 18442, 19466, 20490, 21514, 22538, 23562),
    1036: (1036, 2060, 3084, 4108, 5132, 6156, 7180, 8204, 9228, 10252, 11276,
           12300, 13324, 14348, 15372),
}


def api(name, *args, checked=True):
    func = getattr(msi, "Msi" + name)
    func.argtypes = args
    func.restype = H
    if not checked:
        return func

    def invoke(*values):
        rc = func(*values)
        if rc:
            raise OSError(rc, "Msi" + name)
    return invoke


close = api("CloseHandle", H)
open_db = api("OpenDatabaseW", W, c.c_void_p, P)
view = api("DatabaseOpenViewW", H, W, P)
execute = api("ViewExecute", H, H)
fetch = api("ViewFetch", H, P, checked=False)
record = api("CreateRecord", H, checked=False)
read = api("RecordGetStringW", H, H, W, P)
set_text = api("RecordSetStringW", H, H, W)
set_stream = api("RecordSetStreamW", H, H, W)
commit = api("DatabaseCommit", H)
generate = api("DatabaseGenerateTransformW", H, H, W, c.c_int, c.c_int)
describe = api("CreateTransformSummaryInfoW", H, H, W, c.c_int, c.c_int)
apply = api("DatabaseApplyTransformW", H, W, c.c_int)
summary = api("GetSummaryInformationW", H, W, H, P)
change_summary = api("SummaryInfoSetPropertyW", H, H, H, c.c_int, c.c_void_p, W)
save_summary = api("SummaryInfoPersist", H)


@contextmanager
def opened(action, *args):
    handle = H()
    action(*args, c.byref(handle))
    try:
        yield handle
    finally:
        close(handle)


def sql(db, statement, values=(), columns=0):
    with opened(view, db, statement) as cursor:
        params = record(len(values)) if values else 0
        try:
            for i, value in enumerate(values, 1):
                if isinstance(value, Path):
                    set_stream(params, i, str(value))
                else:
                    set_text(params, i, str(value))
            execute(cursor, params)
            rows = []
            while columns:
                row = H()
                status = fetch(cursor, c.byref(row))
                if status == 259:  # ERROR_NO_MORE_ITEMS
                    break
                if status:
                    raise OSError(status, "Read MSI row")
                try:
                    cells = []
                    buffer = c.create_unicode_buffer(65536)
                    for index in range(1, columns + 1):
                        count = H(len(buffer))
                        read(row, index, buffer, c.byref(count))
                        cells.append(buffer.value)
                    rows.append(tuple(cells))
                finally:
                    close(row)
            return rows
        finally:
            if params:
                close(params)


def prop(db, key):
    [(value,)] = sql(db, "SELECT `Value` FROM `Property` WHERE `Property`=?", (key,), 1)
    return value


def layout(db):
    tables = {"File": 8, "Component": 6, "Media": 6, "Directory": 3, "Upgrade": 7,
              "InstallExecuteSequence": 3, "InstallUISequence": 3, "ControlEvent": 6,
              "Registry": 6, "CustomAction": 4, "Property": 2, "Shortcut": 10}
    # Only localized display strings may differ in registration and action rows.
    descriptions = {
        ("1", r"Software\Classes\RustTorrent.Torrent", ""),
        ("1", r"Software\RustTorrent\Desktop\Capabilities", "ApplicationDescription"),
    }
    labels = {"RtSetupTitle", "RtSummary", "RtFinishTitle", "RtFinishDetail", "RtInstallVerb"}
    metadata = labels | {"ProductCode", "ProductLanguage", "ProductName",
                         "WIXUI_EXITDIALOGOPTIONALCHECKBOXTEXT"}

    def invariant(table, row):
        if table == "Registry" and row[1:4] in descriptions:
            return row[:4] + row[5:]
        if table == "CustomAction" and row[1] == "51" and row[2] in labels:
            return row[:3]
        if table == "Property" and row[0] in metadata:
            return row[:1]
        return row

    return {table: sorted(invariant(table, row) for row in
                          sql(db, f"SELECT * FROM `{table}`", columns=count))
            for table, count in tables.items()}


def combine(english, spanish, french, output):
    if output.exists() or output.is_symlink():
        raise FileExistsError(output)
    with tempfile.TemporaryDirectory(dir=output.parent) as folder:
        root = Path(folder)
        work = root / "combined.msi"
        shutil.copyfile(english, work)
        with opened(open_db, str(english), 0) as original:
            if prop(original, "ProductLanguage") != "1033":
                raise ValueError("Expected en-US fallback")
            product = prop(original, "ProductCode")
            expected = layout(original)
            for lang, file in ((3082, spanish), (1036, french)):
                target = root / f"{lang}.msi"
                transform = root / f"{lang}.mst"
                shutil.copyfile(file, target)
                with opened(open_db, str(target), 1) as local:
                    if prop(local, "ProductLanguage") != str(lang):
                        raise ValueError("Wrong source language")
                    if layout(local) != expected or any(prop(original, name) != prop(local, name)
                            for name in ("ProductVersion", "UpgradeCode", "Manufacturer")):
                        raise ValueError("Installer layouts or identities differ")
                    sql(local, "UPDATE `Property` SET `Value`=? WHERE `Property`='ProductCode'", (product,))
                    commit(local)
                    generate(local, original, str(transform), 0, 0)
                    describe(local, original, str(transform), 0, 0)
                    title = prop(local, "RtSetupTitle")
                if transform.stat().st_size >= 512 * 1024:
                    raise ValueError("Oversized language transform")
                # Use a separate uncommitted database to check the direction of the transform.
                with opened(open_db, str(work), 1) as check:
                    apply(check, str(transform), 0)
                    if (prop(check, "ProductLanguage") != str(lang) or prop(check, "ProductCode") != product
                            or prop(check, "RtSetupTitle") != title or layout(check) != expected):
                        raise ValueError("Invalid localized package")
        with opened(open_db, str(work), 1) as db:
            ids = ["1033"]
            for primary, aliases in TRANSFORMS.items():
                for alias in aliases:
                    sql(db, "INSERT INTO `_Storages` (`Name`, `Data`) VALUES (?, ?)",
                        (str(alias), root / f"{primary}.mst"))
                    ids.append(str(alias))
            with opened(summary, db, None, 1) as info:
                change_summary(info, 7, 30, 0, None, "x64;" + ",".join(ids))
                save_summary(info)
            commit(db)
        with opened(open_db, str(work), 0) as db:
            names = {name for name, in sql(db, "SELECT `Name` FROM `_Storages`", columns=1)}
            if names != set(ids[1:]) or prop(db, "ProductLanguage") != "1033":
                raise ValueError("Language storage mismatch")
        work.rename(output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("english", "spanish", "french", "output"):
        parser.add_argument("--" + option, type=Path, required=True)
    combine(**vars(parser.parse_args()))
    print("Verified English, Spanish and French installer databases and embedded transforms.")
