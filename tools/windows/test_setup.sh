#!/bin/bash
# Installs Qore with the finished setup, uses it like a person without any
# developer tools, and removes it. Runs in Git Bash on Windows.
set -euo pipefail
setup=$(realpath "$1") version=$2
folder="$(cygpath -u "$TEMP")/Place for Qore"
shown=$(cygpath -w "$folder")
# The folder has to come last and without quotes, which Bash would add.
start() { powershell -NoProfile -Command "exit (Start-Process -Wait -PassThru -FilePath '$(cygpath -w "$1")' -ArgumentList '$2').ExitCode"; }
start "$setup" "/S /D=$shown"
ls "$folder" || { ls "$LOCALAPPDATA/Programs/Qore"; exit 1; }
test -f "$folder/cc/bin/clang.exe" -a -f "$folder/git/cmd/git.exe" -a -f "$folder/studio/public/app.js"
powershell -NoProfile -Command '[Environment]::GetEnvironmentVariable("Path", "User")' | grep -F "$shown"
# Nothing of the developer tools of this machine.
export PATH="$folder:/c/Windows/System32:/c/Windows/System32/WindowsPowerShell/v1.0:/c/Windows:/usr/bin"
work=$(mktemp -d); cd "$work"
test "$(qore --version | tr -d '\r')" = "qore $version"
qore new site --website
(cd site && qore build . --release && qore test .)
cat > secure.qore <<'Q'
fn main() {
    let page = http::get("https://api.github.com/zen")
    print("{http::status()} {http::error()}")
    assert(http::status() == 200 || http::status() == 403)
    print("{page.len() > 0}")
}
Q
qore run secure.qore

# Qore Studio, first without a window.
export QORE_STUDIO_HOME="$(cygpath -m "$work")/settings" QORE_STUDIO_TOKEN=test QORE_STUDIO_PORT=9900
QORE_STUDIO_NO_WINDOW=1 "$folder/Qore Studio.exe" > studio.log 2>&1 &
studio=$!
ask() { curl -sS --fail-with-body --max-time 90 --retry 10 --retry-connrefused --retry-delay 1 -H 'x-studio: test' -d "$2" "http://127.0.0.1:9900/api/$1"; echo; }
curl -sS --retry 10 --retry-connrefused --retry-delay 1 "http://127.0.0.1:9900/?t=test" | grep -q 'content="test"'
ask state '{}' | tee state.json
grep -q "\"version\":\"$version\"" state.json
place=$(cygpath -m "$work")
ask open "{\"path\":\"$place/site\"}"
ask tree '{}' | grep -q pages/home.html
ask save '{"path":"typo.qore","content":"fn main() { retrun }\n"}'
ask check '{"file":"main.qore"}' | grep -q '"errors":\[\]'
ask git-state '{}' | tee git.json
grep -q '"git":true' git.json
ask run '{"mode":"run","file":"main.qore","port":"8099"}'
curl -sS --max-time 60 --retry 30 --retry-connrefused --retry-delay 1 http://127.0.0.1:8099/ | grep -q "<h1>"
ask stop '{}'
kill $studio || true
wait $studio || true

# Then the way that a double click starts it.
unset QORE_STUDIO_TOKEN QORE_STUDIO_PORT
"$folder/Qore Studio.exe" &
studio=$!
# The first moment, and then the finished window.
for picture in "0.7 first" "1.5 second" "12 studio"; do
  sleep "${picture% *}"
  powershell -NoProfile -File "$(cygpath -w "$OLDPWD")/tools/windows/screen.ps1" "$(cygpath -w "$OLDPWD")\\${picture#* }.png" || true
done
kill -0 $studio
# A window of its own, and no browser.
powershell -NoProfile -Command '
  $own = Get-Process "Qore Studio" | Where-Object { $_.MainWindowTitle -like "*Qore Studio*" }
  $browser = Get-CimInstance Win32_Process -Filter "Name = ''"'msedge.exe'"'' or Name = ''"'chrome.exe'"''" | Where-Object { $_.CommandLine -like "*--app=*" }
  "Window: $($own.MainWindowTitle). Web views: $(@(Get-Process msedgewebview2 -ErrorAction SilentlyContinue).Count)"
  if (-not $own -or $browser) { exit 1 }'
kill $studio || true
sleep 3

cd "$TEMP"
start "$folder/uninstall-qore.exe" "/S _?=$shown"
test ! -e "$folder/qore.exe" -a ! -e "$folder/cc"
if powershell -NoProfile -Command '[Environment]::GetEnvironmentVariable("Path", "User")' | grep -F "$shown"; then exit 1; fi
echo "The setup works."
