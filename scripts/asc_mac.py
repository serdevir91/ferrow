#!/usr/bin/env python3
"""App Store Connect helper for the Mac App Store version of Ferrow.

  asc_mac.py metadata            texts, categories, age rating, price, review notes from store/appstore_listing.json
  asc_mac.py screenshots DIR     replaces the Mac screenshots with DIR/*.png (sorted)
  asc_mac.py attach BUILD        puts build number BUILD on the version
  asc_mac.py testflight BUILD [EMAIL...]   beta texts, groups, testers, and BUILD sent to beta review
  asc_mac.py status              version, build and review state

Keys come from ~/Code/apple_credentials. It never submits the App Store version for review.
"""
import hashlib, json, os, sys, time
from pathlib import Path
sys.path.insert(0, str(Path.home() / "Code"))
import requests
import upload_to_appstore as u

ROOT = Path(__file__).resolve().parent.parent
L = json.loads((ROOT / "store/appstore_listing.json").read_text())
CRED = Path.home() / "Code/apple_credentials"
creds = u.load_credentials(custom_issuer=json.loads((CRED / "credentials.json").read_text())["issuer_id"],
                           custom_key_path=str(CRED / "AuthKey_UTX74ZRQW6.p8"))
API = "https://api.appstoreconnect.apple.com/"


def call(method, path, body=None, ok=(200, 201, 204), **params):
    r = requests.request(method, API + (path if path.startswith("v") else "v1/" + path), json=body, params=params, timeout=60,
                         headers={"Authorization": "Bearer " + u.generate_jwt_token(creds)})
    if r.status_code not in ok:
        errs = r.json().get("errors", []) if r.text else []
        raise SystemExit(f"{method} {path}: {r.status_code} " + "; ".join(f"{e.get('code')} {e.get('detail')}" for e in errs))
    return r.json() if r.text else {}


def update(kind, ident, **attrs):
    return call("PATCH", f"{kind}/{ident}", {"data": {"type": kind, "id": ident, "attributes": attrs}})


def rel(kind, ident):
    return {"data": {"type": kind, "id": ident}}


app = call("GET", "apps", **{"filter[bundleId]": L["bundle_id"]})["data"][0]["id"]
version = call("GET", f"apps/{app}/appStoreVersions", **{"filter[platform]": "MAC_OS", "limit": 1})["data"][0]
vid = version["id"]


def vloc():
    locs = call("GET", f"appStoreVersions/{vid}/appStoreVersionLocalizations")["data"]
    return next(x for x in locs if x["attributes"]["locale"] == L["language"])["id"]


def metadata():
    update("appStoreVersions", vid, versionString=L["version"], copyright=L["copyright"], releaseType="AFTER_APPROVAL")
    update("appStoreVersionLocalizations", vloc(), description=L["description"], keywords=L["keywords"],
           promotionalText=L["promotional_text"], supportUrl=L["support_url"], marketingUrl=L["marketing_url"])
    info = call("GET", f"apps/{app}/appInfos")["data"][0]["id"]
    loc = call("GET", f"appInfos/{info}/appInfoLocalizations")["data"][0]["id"]
    update("appInfoLocalizations", loc, name=L["name"], subtitle=L["subtitle"], privacyPolicyUrl=L["privacy_policy_url"])
    call("PATCH", f"appInfos/{info}", {"data": {"type": "appInfos", "id": info, "relationships": {
        "primaryCategory": rel("appCategories", L["primary_category"]), "secondaryCategory": rel("appCategories", L["secondary_category"])}}})
    age = call("GET", f"appInfos/{info}/ageRatingDeclaration")["data"]
    new = {}
    for k, v in age["attributes"].items():  # every question "no"/"none", except web access
        if v is None:
            new[k] = None
    print("unanswered age questions:", sorted(new))
    update("ageRatingDeclarations", age["id"], **age_answers(new))
    update("apps", app, contentRightsDeclaration="USES_THIRD_PARTY_CONTENT")
    d = call("GET", f"appStoreVersions/{vid}/appStoreReviewDetail", ok=(200, 404)).get("data")
    contact = {**contact_info(), "demoAccountRequired": False, "notes": L["review"]["notes"]}
    if d:
        update("appStoreReviewDetails", d["id"], **contact)
    else:
        call("POST", "appStoreReviewDetails", {"data": {"type": "appStoreReviewDetails", "attributes": contact,
                                                        "relationships": {"appStoreVersion": rel("appStoreVersions", vid)}}})
    free = next(p for p in call("GET", f"apps/{app}/appPricePoints", **{"filter[territory]": "USA", "limit": 5})["data"]
                if float(p["attributes"]["customerPrice"]) == 0)["id"]
    call("POST", "appPriceSchedules", {"data": {"type": "appPriceSchedules", "relationships": {
        "app": rel("apps", app), "baseTerritory": rel("territories", "USA"), "manualPrices": {"data": [{"type": "appPrices", "id": "${p}"}]}}},
        "included": [{"type": "appPrices", "id": "${p}", "attributes": {"startDate": None},
                      "relationships": {"appPricePoint": rel("appPricePoints", free)}}]})
    # Everywhere except mainland China (apps there need an ICP filing).
    if not call("GET", f"v1/apps/{app}/appAvailabilityV2", ok=(200, 404)).get("data"):
        ids = [t["id"] for t in call("GET", "territories", limit=200)["data"]]
        call("POST", "v2/appAvailabilities", {"data": {"type": "appAvailabilities", "attributes": {"availableInNewTerritories": True},
             "relationships": {"app": rel("apps", app), "territoryAvailabilities": {"data": [{"type": "territoryAvailabilities", "id": "${%s}" % t} for t in ids]}}},
             "included": [{"type": "territoryAvailabilities", "id": "${%s}" % t, "attributes": {"available": t != "CHN"},
                           "relationships": {"territory": rel("territories", t)}} for t in ids]})
    print("metadata saved")


BOOLS = {"advertising", "gambling", "healthOrWellnessTopics", "lootBox", "messagingAndChat", "parentalControls", "ageAssurance",
         "unrestrictedWebAccess", "userGeneratedContent", "datingAndRelationships", "sharedLocation", "socialMedia", "socialMediaAgeRestricted"}


def age_answers(open_questions):
    skip = {"kidsAgeBand", "ageRatingOverride", "ageRatingOverrideV2", "koreaAgeRatingOverride", "developerAgeRatingInfoUrl",
            "gracRatingClassificationNumber"}
    out = {k: (False if k in BOOLS else "NONE") for k in open_questions if k not in skip}
    out["unrestrictedWebAccess"] = True
    return out


def screenshots(folder):
    loc = vloc()
    sets = call("GET", f"appStoreVersionLocalizations/{loc}/appScreenshotSets")["data"]
    s = next((x["id"] for x in sets if x["attributes"]["screenshotDisplayType"] == "APP_DESKTOP"), None)
    if not s:
        s = call("POST", "appScreenshotSets", {"data": {"type": "appScreenshotSets", "attributes": {"screenshotDisplayType": "APP_DESKTOP"},
                 "relationships": {"appStoreVersionLocalization": rel("appStoreVersionLocalizations", loc)}}})["data"]["id"]
    for old in call("GET", f"appScreenshotSets/{s}/appScreenshots")["data"]:
        call("DELETE", f"appScreenshots/{old['id']}")
    for f in sorted(Path(folder).glob("*.png")):
        raw = f.read_bytes()
        d = call("POST", "appScreenshots", {"data": {"type": "appScreenshots", "attributes": {"fileName": f.name, "fileSize": len(raw)},
                 "relationships": {"appScreenshotSet": rel("appScreenshotSets", s)}}})["data"]
        for op in d["attributes"]["uploadOperations"]:
            requests.request(op["method"], op["url"], data=raw[op["offset"]:op["offset"] + op["length"]], timeout=300,
                             headers={h["name"]: h["value"] for h in op["requestHeaders"]}).raise_for_status()
        update("appScreenshots", d["id"], uploaded=True, sourceFileChecksum=hashlib.md5(raw).hexdigest())
    for _ in range(30):
        st = [x["attributes"]["assetDeliveryState"]["state"] for x in call("GET", f"appScreenshotSets/{s}/appScreenshots")["data"]]
        if all(x in ("COMPLETE", "FAILED") for x in st):
            break
        time.sleep(5)
    print("screenshots:", st)


def contact_info():
    """Name, phone and email for Apple's reviewers. Private, so it is kept outside the repo."""
    return json.loads((CRED / "contact.json").read_text())


def testflight(number, testers):
    """Internal group (every build) for TESTERS, public link group, and build NUMBER sent to beta review."""
    b = call("GET", "builds", **{"filter[app]": app, "filter[version]": number, "filter[preReleaseVersion.platform]": "MAC_OS"})["data"][0]["id"]
    info = {"description": L["beta"]["description"], "feedbackEmail": contact_info()["contactEmail"],
            "marketingUrl": L["marketing_url"], "privacyPolicyUrl": L["privacy_policy_url"]}
    loc = next((x["id"] for x in call("GET", f"apps/{app}/betaAppLocalizations")["data"] if x["attributes"]["locale"] == L["language"]), None)
    if loc:
        update("betaAppLocalizations", loc, **info)
    else:
        call("POST", "betaAppLocalizations", {"data": {"type": "betaAppLocalizations", "attributes": {**info, "locale": L["language"]},
                                                       "relationships": {"app": rel("apps", app)}}})
    update("betaAppReviewDetails", call("GET", f"apps/{app}/betaAppReviewDetail")["data"]["id"], **contact_info(),
           demoAccountRequired=False, notes=L["review"]["notes"])
    new = {"whatsNew": L["beta"]["what_to_test"]}
    loc = next((x["id"] for x in call("GET", f"builds/{b}/betaBuildLocalizations")["data"] if x["attributes"]["locale"] == L["language"]), None)
    if loc:
        update("betaBuildLocalizations", loc, **new)
    else:
        call("POST", "betaBuildLocalizations", {"data": {"type": "betaBuildLocalizations", "attributes": {**new, "locale": L["language"]},
                                                         "relationships": {"build": rel("builds", b)}}})
    groups = {g["attributes"]["name"]: g["id"] for g in call("GET", f"apps/{app}/betaGroups")["data"]}
    for name, attrs in (("Test", {"isInternalGroup": True, "hasAccessToAllBuilds": True}), ("Public Beta", {"publicLinkEnabled": True})):
        if name not in groups:
            groups[name] = call("POST", "betaGroups", {"data": {"type": "betaGroups", "attributes": {"name": name, "feedbackEnabled": True, **attrs},
                                                                "relationships": {"app": rel("apps", app)}}})["data"]["id"]
    have = {t["attributes"]["email"] for t in call("GET", f"betaGroups/{groups['Test']}/betaTesters")["data"]}
    for email in set(testers) - have:
        call("POST", "betaTesters", {"data": {"type": "betaTesters", "attributes": {"email": email},
                                              "relationships": {"betaGroups": {"data": [{"type": "betaGroups", "id": groups["Test"]}]}}}})
        print("internal tester added")
    call("POST", f"betaGroups/{groups['Public Beta']}/relationships/builds", {"data": [{"type": "builds", "id": b}]})
    if not call("GET", "betaAppReviewSubmissions", **{"filter[build]": b})["data"]:
        call("POST", "betaAppReviewSubmissions", {"data": {"type": "betaAppReviewSubmissions", "relationships": {"build": rel("builds", b)}}})
    print(call("GET", f"builds/{b}/buildBetaDetail")["data"]["attributes"])
    print(call("GET", f"betaGroups/{groups['Public Beta']}")["data"]["attributes"]["publicLink"])


def attach(number):
    b = call("GET", "builds", **{"filter[app]": app, "filter[version]": number, "filter[preReleaseVersion.platform]": "MAC_OS"})["data"]
    if not b or b[0]["attributes"]["processingState"] != "VALID":
        raise SystemExit("build not ready: " + (b[0]["attributes"]["processingState"] if b else "not found"))
    call("PATCH", f"appStoreVersions/{vid}/relationships/build", rel("builds", b[0]["id"]))
    print("build", number, "attached")


def status():
    a = call("GET", f"appStoreVersions/{vid}")["data"]["attributes"]
    print("app", app, "version", a["versionString"], a.get("appVersionState") or a.get("appStoreState"))
    for b in call("GET", "builds", **{"filter[app]": app, "limit": 5})["data"]:
        print("build", b["attributes"]["version"], b["attributes"]["processingState"])
    for r in call("GET", "reviewSubmissions", **{"filter[app]": app})["data"]:
        print("review", r["attributes"]["state"], r["attributes"]["submittedDate"])


cmd = sys.argv[1] if len(sys.argv) > 1 else "status"
{"metadata": metadata, "status": status, "screenshots": lambda: screenshots(sys.argv[2]), "attach": lambda: attach(sys.argv[2]),
 "testflight": lambda: testflight(sys.argv[2], sys.argv[3:])}[cmd]()
