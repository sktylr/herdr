#!/bin/sh
set -eu

version=3.5.1
archive=NerdFontsSymbolsOnly.tar.xz
checksum=01172f37db8543edb102e5cb5c64101c9f4686630804d49b419aa07b23a69996
font=SymbolsNerdFontMono-Regular.ttf

font_dir=${1:-}
if [ -z "$font_dir" ]; then
    case "$(uname -s)" in
        Darwin) font_dir="$HOME/Library/Fonts" ;;
        Linux) font_dir="${XDG_DATA_HOME:-$HOME/.local/share}/fonts" ;;
        *) echo "Set FONT_DIR to your user font directory." >&2; exit 1 ;;
    esac
fi

temp_dir=$(mktemp -d)
trap 'rm -rf "$temp_dir"' EXIT
cd "$temp_dir"
curl -fsSL "https://github.com/ryanoasis/nerd-fonts/releases/download/v$version/$archive" -o "$archive"
if command -v sha256sum >/dev/null 2>&1; then
    printf '%s  %s\n' "$checksum" "$archive" | sha256sum -c -
else
    printf '%s  %s\n' "$checksum" "$archive" | shasum -a 256 -c -
fi
tar -xf "$archive" "$font"
cd - >/dev/null
install -d "$font_dir"
install -m 644 "$temp_dir/$font" "$font_dir/$font"
