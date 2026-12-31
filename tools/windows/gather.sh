#!/bin/bash
# Puts together what the Windows setup installs. Runs in Git Bash on Windows:
#   gather.sh <folder with qore.exe> <llvm-mingw.zip> <MinGit.zip> <new folder>
set -euo pipefail
from=$(realpath "$1") llvm=$(realpath "$2") mingit=$(realpath "$3")
repo=$(cd "$(dirname "$0")/../.." && pwd)
mkdir "$4"
cd "$4"
cp "$from/qore.exe" "$from/qorec.exe" "$from/LICENSE" "$from/README.md" .
cp -r "$from/docs" "$from/examples" .
mkdir -p studio licenses git
cp -r "$repo/studio/public" studio/
# Git Bash has no unzip, and the tar of Windows reads zip files.
if command -v unzip > /dev/null; then unpack() { unzip -q "$1" -d "$2"; }
else unpack() { mkdir -p "$2" && /c/Windows/System32/tar.exe -xf "$(cygpath -w "$1")" -C "$2"; }; fi
unpack "$mingit" git
cp git/LICENSE.txt licenses/git.txt
unpack "$llvm" unpacked
mv unpacked/* cc
rmdir unpacked
cp cc/LICENSE.TXT licenses/llvm-mingw.txt
# Only what builds programs for this kind of computer.
rm -rf cc/{aarch64,arm64ec,armv7,i686}-w64-mingw32* cc/share cc/libexec cc/python cc/lib/{python*,cmake,liblldb*}
find cc/lib/clang/*/lib -type f -not -name '*x86_64*' -delete
(cd cc/bin && find . -type f \( -name '*lldb*' -o -name 'clang-tidy*' -o -name 'clangd*' -o -name 'clang-format*' -o -name 'clang-scan*' \
  -o -name 'clang-repl*' -o -name 'clang-refactor*' -o -name 'aarch64-*' -o -name 'arm64ec-*' -o -name 'armv7-*' -o -name 'i686-*' \
  -o -name '*python*' -o -name 'make*' -o -name 'mingw32-make*' -o -name 'git-clang*' -o -name 'llvm-*.exe' -not -name 'llvm-rc.exe' \
  -not -name 'llvm-windres.exe' -not -name 'llvm-wrapper.exe' \) -delete)
# Programs are C, so C++ and the libraries for Linux are not needed.
rm -rf cc/include/c++ cc/lib/clang/*/lib/linux cc/bin/*uwp-* cc/x86_64-w64-mingw32/lib/libc++*.a
find cc/include -name '*.idl' -delete
# This also shows that the smaller compiler works.
./qore.exe build "$repo/studio/main.qore" --release --window --icon "$repo/tools/windows/qore.ico" -o "Qore Studio.exe"
du -sh . cc git
