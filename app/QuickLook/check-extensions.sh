#!/bin/sh
# Checks a built Bomcad.app's Quick Look extensions: each is sandboxed with nothing more, each
# names the types it draws, and the app exports only its own scene type and owns no other.
#
#   app/QuickLook/check-extensions.sh [path/to/Bomcad.app]
#
# The default is the release build scripts/build-app.sh makes.
set -eu

root=$(cd "$(dirname "$0")/../.." && pwd)
app=${1:-"$root/app/build/DerivedData/Build/Products/Release/Bomcad.app"}
failures=0

fail() {
    echo "check-extensions: $1" >&2
    failures=$((failures + 1))
}

# A key's value: JSON for an array or a dictionary, the bare text for anything else.
value() {
    plutil -extract "$2" json -o - "$1" 2>/dev/null || plutil -extract "$2" raw -o - "$1" 2>/dev/null || echo "missing"
}

[ -d "$app" ] || { echo "check-extensions: $app is not built; run scripts/build-app.sh --release" >&2; exit 66; }

check_extension() {
    name=$1 point=$2 types=$3
    appex="$app/Contents/PlugIns/$name.appex"
    if [ ! -d "$appex" ]; then
        fail "$name.appex is not embedded in $app/Contents/PlugIns"
        return
    fi
    # Signing to run locally adds get-task-allow; a distribution signature drops it.
    entitlements=$(codesign -d --entitlements - --xml "$appex" 2>/dev/null | plutil -convert json -o - - |
        sed -e 's/"com.apple.security.get-task-allow":true,\{0,1\}//' -e 's/,}/}/')
    [ "$entitlements" = '{"com.apple.security.app-sandbox":true}' ] ||
        fail "$name has entitlements beyond the sandbox: $entitlements"
    plist="$appex/Contents/Info.plist"
    [ "$(value "$plist" NSExtension.NSExtensionPointIdentifier)" = "$point" ] ||
        fail "$name is not a $point extension"
    [ "$(value "$plist" NSExtension.NSExtensionAttributes.QLSupportedContentTypes)" = "$types" ] ||
        fail "$name draws $(value "$plist" NSExtension.NSExtensionAttributes.QLSupportedContentTypes), not $types"
}

own='"com.bomcad.mesh"'
derived='"dyn.ah62d4rv4ge8xg5pg","dyn.ah62d4rv4ge80s25tqvwu","dyn.ah62d4rv4ge80s25t"'
system='"public.standard-tesselated-geometry-format","public.geometry-definition-format","org.khronos.gltf","org.khronos.glb"'
check_extension BomcadThumbnail com.apple.quicklook.thumbnail "[$own,$system,$derived]"
check_extension BomcadPreview com.apple.quicklook.preview "[$own,$derived]"
[ "$(value "$app/Contents/PlugIns/BomcadPreview.appex/Contents/Info.plist" NSExtension.NSExtensionAttributes.QLIsDataBasedPreview)" = "true" ] ||
    fail "BomcadPreview is not a data-based preview"

info="$app/Contents/Info.plist"
exported=$(value "$info" UTExportedTypeDeclarations)
[ "$exported" = '[{"UTTypeIdentifier":"com.bomcad.mesh","UTTypeDescription":"Bomcad scene","UTTypeConformsTo":["public.data"],"UTTypeTagSpecification":{"public.filename-extension":["mesh"]}}]' ] ||
    fail "the app exports more or other than its scene type: $exported"
case $(value "$info" CFBundleDocumentTypes) in
    *'"Owner"'*) fail "the app claims Owner rank for a document type" ;;
esac

if [ "$failures" -gt 0 ]; then
    exit 1
fi
echo "check-extensions: both extensions sandboxed alone, types as declared, only com.bomcad.mesh exported"
