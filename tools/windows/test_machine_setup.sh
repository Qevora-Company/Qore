#!/bin/bash
# CI runs on a disposable elevated Windows runner.
set -euo pipefail
setup=$(realpath "$1") version=$2
program_files=$(powershell -NoProfile -Command '$env:ProgramW6432' | tr -d '\r')
folder="$(cygpath -u "$program_files")/Qore"
shown=$(cygpath -w "$folder")
test ! -e "$folder"
user_before=$(powershell -NoProfile -Command '[Environment]::GetEnvironmentVariable("Path", "User")')
start() { powershell -NoProfile -Command "exit (Start-Process -Wait -PassThru -FilePath '$(cygpath -w "$1")' -ArgumentList '$2').ExitCode"; }
start "$setup" "/S"
test -f "$folder/qore.exe" -a -f "$folder/Qore Studio.exe" -a -f "$folder/cc/bin/clang.exe"
powershell -NoProfile -Command '
  $folder = Join-Path $env:ProgramW6432 "Qore"
  $env:Path = [Environment]::GetEnvironmentVariable("Path", "Machine")
  if (@($env:Path -split ";" | Where-Object { $_ -eq $folder }).Count -ne 1) { exit 1 }
  if ((Get-Command qore.exe).Source -ne (Join-Path $folder "qore.exe")) { exit 1 }
  qore --version
  exit $LASTEXITCODE' | grep -F "qore $version"
start "$folder/uninstall-qore.exe" "/S _?=$shown"
test ! -e "$folder/qore.exe"
if powershell -NoProfile -Command '[Environment]::GetEnvironmentVariable("Path", "Machine")' | grep -F "$shown"; then exit 1; fi
test "$user_before" = "$(powershell -NoProfile -Command '[Environment]::GetEnvironmentVariable("Path", "User")')"
echo "Machine PATH and uninstall passed."
