#!/bin/bash
# 建 macOS 版：dist/IsItGreenYet.app（Apple Silicon，含 .NET 執行階段，不用另外安裝）。
# 只做 ad-hoc 簽署，沒有 Apple Developer ID 簽章與公證，給自己這台 Mac 用。
#
#   tools/build-macos-app.sh [輸出資料夾，預設 dist]
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
output="${1:-$root/dist}"
project="$root/src/IsItGreenYet.Mac/IsItGreenYet.Mac.csproj"
app="$output/IsItGreenYet.app"
export DOTNET_CLI_TELEMETRY_OPTOUT=1

if [[ "$(uname -s)" != Darwin ]]; then
    echo "只能在 macOS 上建置（要用 codesign 與 plutil）。" >&2
    exit 1
fi
command -v dotnet >/dev/null || { echo "找不到 dotnet：先安裝 .NET 10 SDK（版本見 global.json）。" >&2; exit 1; }

# 在暫存資料夾組好、簽好才換掉舊的：中途失敗時，原本的 App 還在。
stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
bundle="$stage/IsItGreenYet.app"
mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Resources/Licenses"

dotnet publish "$project" -c Release -p:MacBundle=true -p:PublishSingleFile=true -p:DebugType=none -o "$bundle/Contents/MacOS"

version="$(dotnet msbuild "$project" -getProperty:Version)"
sed "s/@VERSION@/$version/g" "$root/packaging/macos/Info.plist" > "$bundle/Contents/Info.plist"
plutil -lint "$bundle/Contents/Info.plist"
cp "$root/packaging/macos/AppIcon.icns" "$bundle/Contents/Resources/"

# 授權全文：自己的，以及跟著 App 散布的套件附的那幾份（清單見 THIRD-PARTY-NOTICES.macos.md）。
licenses="$bundle/Contents/Resources/Licenses"
cp "$root/LICENSE" "$root/THIRD-PARTY-NOTICES.md" "$root/THIRD-PARTY-NOTICES.macos.md" "$licenses/"
packages="$(dotnet nuget locals global-packages --list | sed 's/^global-packages: //')"
copy_license() { # 套件名稱（小寫） 版本 檔名…
    local package="$packages/$1/$2" file
    for file in "${@:3}"; do
        cp "$package/$file" "$licenses/$1-$file"
    done
}
resolved() { # 從 lock 檔讀出解析到的版本
    plutil -extract "dependencies.net10\\.0.$1.resolved" raw -o - "$root/src/IsItGreenYet.Mac/packages.lock.json"
}
copy_license skiasharp.nativeassets.macos "$(resolved 'SkiaSharp\.NativeAssets\.macOS')" LICENSE.txt THIRD-PARTY-NOTICES.txt
copy_license harfbuzzsharp.nativeassets.macos "$(resolved 'HarfBuzzSharp\.NativeAssets\.macOS')" LICENSE.txt THIRD-PARTY-NOTICES.txt
runtime="$(dotnet msbuild "$project" -p:MacBundle=true -getProperty:BundledNETCoreAppPackageVersion)"
copy_license microsoft.netcore.app.runtime.osx-arm64 "$runtime" LICENSE.TXT THIRD-PARTY-NOTICES.TXT

codesign --force --deep --sign - "$bundle"
codesign --verify --deep --strict "$bundle"

mkdir -p "$output"
rm -rf "$app"
mv "$bundle" "$app"
echo "完成：$app（版本 $version，$(du -sh "$app" | cut -f1 | tr -d ' ')）"
