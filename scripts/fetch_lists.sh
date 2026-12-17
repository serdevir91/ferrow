#!/bin/zsh
# Downloads the filter lists bundled in the APK (refreshed at runtime later).
set -euo pipefail
A=${0:a:h:h}/android/app/src/main/assets
mkdir -p $A
curl -fsSL https://easylist.to/easylist/easylist.txt -o $A/easylist.txt
curl -fsSL https://easylist.to/easylist/easyprivacy.txt -o $A/easyprivacy.txt
ls -la $A
