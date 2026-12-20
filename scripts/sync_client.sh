# Sourced by build_mac.sh, build_windows.sh and release.sh: bakes the Google OAuth "Desktop app"
# client (project ferrow-518307) into ferrow-desktop for Settings > Sync, via option_env!
# FERROW_GOOGLE_CLIENT_ID / FERROW_GOOGLE_CLIENT_SECRET. Never committed; builds without the file
# show "Sync is not available in this build". The values are never printed.
SYNC_CLIENT_FILE=${SYNC_CLIENT_FILE:-$HOME/SigningBackup/ferrow/oauth_desktop.json}
if [[ -z "${FERROW_GOOGLE_CLIENT_ID:-}" && -f "$SYNC_CLIENT_FILE" ]]; then
  export FERROW_GOOGLE_CLIENT_ID=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("client_id",""))' "$SYNC_CLIENT_FILE")
  export FERROW_GOOGLE_CLIENT_SECRET=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("client_secret",""))' "$SYNC_CLIENT_FILE")
fi
if [[ -z "${FERROW_GOOGLE_CLIENT_ID:-}" ]]; then echo "note: no Google OAuth client ($SYNC_CLIENT_FILE): this build has no sync" >&2; fi
