#!/usr/bin/env python3
"""Makes the import test data in desktop/tests/import: fake browser profiles, an Android backup and
a Safari export. Everything in it is made up. The encryption comes from Python's `cryptography`
(OpenSSL), so the Rust readers are checked against something other than themselves.

Run: python3 scripts/import_fixtures.py   (needs: pip install cryptography)
The folder also works as FERROW_IMPORT_ROOT for a test run of the app (docs/ARCHITECTURE.md).
"""
import base64, hashlib, json, os, shutil, sqlite3, zipfile
from pathlib import Path

from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes
from cryptography.hazmat.primitives.ciphers.aead import AESGCM

OUT = Path(__file__).resolve().parent.parent / "desktop/tests/import"
T = 1700000000
EPOCH = 11644473600


def chrome(t):
    return (t + EPOCH) * 1_000_000


def mac_v10(secret, text):
    key = hashlib.pbkdf2_hmac("sha1", secret.encode(), b"saltysalt", 1003, 16)
    b = text.encode()
    n = 16 - len(b) % 16
    e = Cipher(algorithms.AES(key), modes.CBC(b" " * 16)).encryptor()
    return b"v10" + e.update(b + bytes([n]) * n) + e.finalize()


def login_db(path, rows):
    path.unlink(missing_ok=True)
    db = sqlite3.connect(path)
    db.execute("CREATE TABLE logins(origin_url VARCHAR NOT NULL, action_url VARCHAR, username_element VARCHAR, username_value VARCHAR, password_element VARCHAR, password_value BLOB, signon_realm VARCHAR NOT NULL, date_created INTEGER NOT NULL, blacklisted_by_user INTEGER NOT NULL, date_last_used INTEGER NOT NULL DEFAULT 0, date_password_modified INTEGER NOT NULL DEFAULT 0, id INTEGER PRIMARY KEY AUTOINCREMENT)")
    for url, user, blob, never in rows:
        db.execute("INSERT INTO logins(origin_url,username_value,password_value,signon_realm,date_created,blacklisted_by_user,date_last_used,date_password_modified) VALUES(?,?,?,?,?,?,?,?)", (url, user, blob, url, chrome(T - 100), never, chrome(T), chrome(T)))
    db.commit()
    db.close()


def history_db(path, rows, wal_rows=()):
    work = path.with_name("work.db")
    for p in (work, path, Path(f"{path}-wal")):
        p.unlink(missing_ok=True)
    db = sqlite3.connect(work)
    db.execute("PRAGMA journal_mode=WAL")
    db.execute("CREATE TABLE urls(id INTEGER PRIMARY KEY AUTOINCREMENT, url LONGVARCHAR, title LONGVARCHAR, visit_count INTEGER DEFAULT 0 NOT NULL, typed_count INTEGER DEFAULT 0 NOT NULL, last_visit_time INTEGER NOT NULL, hidden INTEGER DEFAULT 0 NOT NULL)")
    ins = "INSERT INTO urls(url,title,visit_count,last_visit_time,hidden) VALUES(?,?,1,?,?)"
    db.executemany(ins, rows)
    db.commit()
    db.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    db.executemany(ins, wal_rows)
    db.commit()
    shutil.copy(work, path)  # while open: the last rows are only in the -wal file
    shutil.copy(f"{work}-wal", f"{path}-wal")
    db.close()
    for p in (work, Path(f"{work}-wal"), Path(f"{work}-shm")):
        p.unlink(missing_ok=True)


shutil.rmtree(OUT, ignore_errors=True)
d = OUT / "Google/Chrome/Default"
d.mkdir(parents=True)
secret = "fake-safe-storage-secret"
(OUT / "Chrome Safe Storage.secret").write_text(secret + "\n")
(OUT / "Google/Chrome/Local State").write_text(json.dumps({"profile": {"info_cache": {"Default": {"name": "Ada"}, "Profile 1": {"name": "Work"}, "../evil": {"name": "x"}}}}))
login_db(d / "Login Data", [
    ("https://shop.example/login", "ada@example.com", mac_v10(secret, "fake-pässword-1"), 0),
    ("https://mail.example/", "ada", mac_v10(secret, "sixteen-bytes-ok"), 0),
    ("android://hash@com.example.app/", "ada", mac_v10(secret, "app"), 0),
    ("https://never.example/", "", b"", 1),
])
(d / "Bookmarks").write_text(json.dumps({"checksum": "0", "roots": {
    "bookmark_bar": {"type": "folder", "name": "Bookmarks bar", "children": [
        {"type": "url", "name": "Shop", "url": "https://shop.example/", "date_added": str(chrome(T))},
        {"type": "folder", "name": "News", "children": [{"type": "url", "name": "News", "url": "https://news.example/", "date_added": str(chrome(T + 1))}]},
        {"type": "url", "name": "Bookmarklet", "url": "javascript:void(0)"}]},
    "other": {"type": "folder", "name": "Other", "children": []}, "synced": {"type": "folder", "children": []}}, "version": 1}))
history_db(d / "History", [("https://news.example/", "News", chrome(T), 0), ("https://hidden.example/", "", chrome(T), 1), ("chrome://settings/", "Settings", chrome(T), 0)],
           [("https://wal.example/", "Latest", chrome(T + 500), 0)])
w = OUT / "Google/Chrome/Profile 1"
w.mkdir()
(w / "Bookmarks").write_text(json.dumps({"roots": {"bookmark_bar": {"type": "folder", "children": [{"type": "url", "name": "Wiki", "url": "https://wiki.example/"}]}}}))

nonce = bytes(range(12))
login_db(OUT / "Windows Login Data", [
    ("https://win.example/", "ada", b"v10" + nonce + AESGCM(bytes([9] * 32)).encrypt(nonce, b"fake-windows-1", None), 0),
    ("https://bound.example/", "ada", b"v20" + bytes(60), 0),
])

f = OUT / "Firefox/Profiles/abc.default-release"
f.mkdir(parents=True)
(OUT / "Firefox/profiles.ini").write_text("[Install123]\nDefault=Profiles/abc.default-release\n\n[Profile1]\nName=default\nIsRelative=1\nPath=Profiles/gone.default\n\n[Profile0]\nName=default-release\nIsRelative=1\nPath=Profiles/abc.default-release\nDefault=1\n\n[General]\nStartWithLastProfile=1\n")
db = sqlite3.connect(f / "places.sqlite")
db.execute("CREATE TABLE moz_places(id INTEGER PRIMARY KEY, url LONGVARCHAR, title LONGVARCHAR, visit_count INTEGER DEFAULT 0, hidden INTEGER DEFAULT 0 NOT NULL, last_visit_date INTEGER)")
db.execute("CREATE TABLE moz_bookmarks(id INTEGER PRIMARY KEY, type INTEGER, fk INTEGER DEFAULT NULL, parent INTEGER, title LONGVARCHAR, dateAdded INTEGER, guid TEXT)")
db.executemany("INSERT INTO moz_places VALUES(?,?,?,?,?,?)", [(1, "https://fox.example/", "Fox page", 3, 0, T * 1_000_000), (2, "https://fox.example/frame", None, 1, 1, T * 1_000_000), (3, "place:sort=8", "Recent", 0, 0, None)])
db.executemany("INSERT INTO moz_bookmarks VALUES(?,?,?,?,?,?,?)", [
    (1, 2, None, 0, "", 0, "root________"), (2, 2, None, 1, "menu", 0, "menu________"), (3, 2, None, 1, "tags", 0, "tags________"), (4, 2, None, 3, "red", 0, "tagred______"),
    (5, 1, 1, 2, "Fox", T * 1_000_000, "bm__________"), (6, 1, 1, 4, None, T * 1_000_000, "bmtag_______"), (7, 1, 3, 2, "Recent", T * 1_000_000, "smart_______")])
db.commit()
db.close()

# Android backup (Backup.kt, export): passwords under PBKDF2-HMAC-SHA256 + AES-256-GCM.
salt, iv = bytes(range(16)), bytes(range(12))
key = hashlib.pbkdf2_hmac("sha256", "made up phrase".encode(), salt, 210_000, 32)
logins = [{"url": "https://shop.example", "username": "ada@example.com", "password": "fake-pässword-1", "created": T * 1000}, {"url": "https://phone.example", "username": "", "password": "fake-phone-2", "created": T * 1000}]
b64 = lambda b: base64.b64encode(b).decode()
(OUT / "ferrow-backup.json").write_text(json.dumps({
    "format": "ferrow-backup", "version": 1, "app": "0.0.21-beta", "created": T * 1000, "hasPasswords": True,
    "passwords": {"cipher": "AES-256-GCM", "kdf": "PBKDF2WithHmacSHA256", "iterations": 210000, "salt": b64(salt), "iv": b64(iv), "data": b64(AESGCM(key).encrypt(iv, json.dumps(logins, ensure_ascii=False).encode(), None))},
    "settings": {"theme": {"t": "s", "v": "dark"}},
    "bookmarks": [{"url": "https://shop.example/", "title": "Shop", "created": T * 1000}],
    "history": [{"url": "https://phone.example/", "title": "Phone", "visits": 2, "last": (T + 100) * 1000}],
    "notes": [{"id": 1, "text": "A note from the phone", "time": T * 1000}], "extensions": []}))

with zipfile.ZipFile(OUT / "safari-export.zip", "w", zipfile.ZIP_DEFLATED) as z:
    z.writestr("Bookmarks.html", '<!DOCTYPE NETSCAPE-Bookmark-file-1><DL><DT><A HREF="https://safari.example/">Safari page</A></DL>')
    z.writestr("History.json", json.dumps({"metadata": {"browser_name": "Safari", "data_type": "history"}, "history": [{"url": "https://safari.example/h", "title": "H", "time_usec": T * 1_000_000, "visit_count": 1}]}))
    z.writestr("Passwords.csv", "Title,URL,Username,Password,Notes,OTPAuth\nsafari.example (ada),https://safari.example/,ada,fake-safari-1,,\n")
    z.writestr("PaymentCards.json", json.dumps({"payment_cards": [{"card_number": "0000000000000000"}]}))
print("wrote", OUT)
