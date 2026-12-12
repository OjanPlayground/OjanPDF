#!/usr/bin/env bash
# Downloads prebuilt PDFium (github.com/bblanchon/pdfium-binaries) into ./vendor/pdfium
set -euo pipefail
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64)  pkg=pdfium-mac-arm64 ;;
  Darwin-x86_64) pkg=pdfium-mac-x64 ;;
  Linux-x86_64)  pkg=pdfium-linux-x64 ;;
  Linux-aarch64) pkg=pdfium-linux-arm64 ;;
  *) echo "unsupported platform: $(uname -sm)" >&2; exit 1 ;;
esac
dest="$(cd "$(dirname "$0")/.." && pwd)/vendor/pdfium"
mkdir -p "$dest"
curl -fL "https://github.com/bblanchon/pdfium-binaries/releases/latest/download/$pkg.tgz" | tar -xz -C "$dest"
echo "PDFium installed: $dest/lib"
