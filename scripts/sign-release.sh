# Code signing of a packaged editor, sourced by scripts/package-release.sh.
#
# A platform is signed when its credentials are set, and left unsigned when they are not. Credentials
# that are only partly set stop the build: a release that was meant to be signed must not ship unsigned.
#
# Windows, either of:
#   Azure Artifact Signing  ARTIFACT_SIGNING_ENDPOINT, ARTIFACT_SIGNING_ACCOUNT, ARTIFACT_SIGNING_PROFILE,
#                           AZURE_TENANT_ID, AZURE_CLIENT_ID, AZURE_CLIENT_SECRET
#   a certificate file      WINDOWS_CERTIFICATE (base64 of a .pfx), WINDOWS_CERTIFICATE_PASSWORD
# macOS, a Developer ID certificate and notarisation:
#   MACOS_CERTIFICATE (base64 of a .p12), MACOS_CERTIFICATE_PASSWORD, MACOS_SIGN_IDENTITY,
#   APPLE_ID, APPLE_TEAM_ID, APPLE_APP_PASSWORD (an app-specific password)
#
# The names are also listed in SIGNING_VARIABLES: package-release.sh keeps them out of the environment
# of the build, so that no build script of a dependency can read them.

SIGNING_VARIABLES=(
  ARTIFACT_SIGNING_ENDPOINT ARTIFACT_SIGNING_ACCOUNT ARTIFACT_SIGNING_PROFILE
  AZURE_TENANT_ID AZURE_CLIENT_ID AZURE_CLIENT_SECRET
  WINDOWS_CERTIFICATE WINDOWS_CERTIFICATE_PASSWORD
  MACOS_CERTIFICATE MACOS_CERTIFICATE_PASSWORD MACOS_SIGN_IDENTITY
  APPLE_ID APPLE_TEAM_ID APPLE_APP_PASSWORD
)

# The Azure signing library, from nuget.org.
ARTIFACT_SIGNING_CLIENT=1.0.151
ARTIFACT_SIGNING_CLIENT_SHA256=35375a4bc4e1102da729fc3d8d9925f774c3baae6b8b7ff6398d948ca9ab0d8a

need_variables() {
  local name
  for name in "$@"; do
    [ -n "${!name:-}" ] || { echo "signing is configured but $name is not set" >&2; exit 1; }
  done
}

# signing_wanted <target>: whether this target is signed.
signing_wanted() {
  case "$1" in
    *windows*) [ -n "${ARTIFACT_SIGNING_ENDPOINT:-}${WINDOWS_CERTIFICATE:-}" ] ;;
    *apple*) [ -n "${MACOS_CERTIFICATE:-}" ] ;;
    *) return 1 ;;
  esac
}

# sign_windows <work dir> <file>...
sign_windows() {
  local work="$1" signtool file
  shift
  signtool=$(ls -d "/c/Program Files (x86)/Windows Kits/10/bin/"10.*/x64/signtool.exe | sort -V | tail -1)
  local files=()
  for file in "$@"; do files+=("$(cygpath -w "$file")"); done
  # Git Bash would turn signtool's /options into paths.
  export MSYS2_ARG_CONV_EXCL='*'
  if [ -n "${ARTIFACT_SIGNING_ENDPOINT:-}" ]; then
    need_variables ARTIFACT_SIGNING_ACCOUNT ARTIFACT_SIGNING_PROFILE AZURE_TENANT_ID AZURE_CLIENT_ID AZURE_CLIENT_SECRET
    curl -fsSL -o "$work/signing-client.zip" \
      "https://api.nuget.org/v3-flatcontainer/microsoft.artifactsigning.client/$ARTIFACT_SIGNING_CLIENT/microsoft.artifactsigning.client.$ARTIFACT_SIGNING_CLIENT.nupkg"
    echo "$ARTIFACT_SIGNING_CLIENT_SHA256  $work/signing-client.zip" | sha256sum --check --status ||
      { echo "the signing client is not the expected file" >&2; exit 1; }
    7z x -bd -y "-o$(cygpath -w "$work/signing-client")" "$(cygpath -w "$work/signing-client.zip")" > /dev/null
    printf '{"Endpoint": "%s", "CodeSigningAccountName": "%s", "CertificateProfileName": "%s"}\n' \
      "$ARTIFACT_SIGNING_ENDPOINT" "$ARTIFACT_SIGNING_ACCOUNT" "$ARTIFACT_SIGNING_PROFILE" > "$work/signing.json"
    AZURE_TENANT_ID="$AZURE_TENANT_ID" AZURE_CLIENT_ID="$AZURE_CLIENT_ID" AZURE_CLIENT_SECRET="$AZURE_CLIENT_SECRET" \
      "$signtool" sign /v /fd SHA256 /tr "http://timestamp.acs.microsoft.com" /td SHA256 \
      /dlib "$(cygpath -w "$work/signing-client/bin/x64/Azure.CodeSigning.Dlib.dll")" \
      /dmdf "$(cygpath -w "$work/signing.json")" "${files[@]}"
  else
    need_variables WINDOWS_CERTIFICATE_PASSWORD
    printf '%s' "$WINDOWS_CERTIFICATE" | base64 --decode > "$work/certificate.pfx"
    "$signtool" sign /fd SHA256 /tr "http://timestamp.digicert.com" /td SHA256 \
      /f "$(cygpath -w "$work/certificate.pfx")" /p "$WINDOWS_CERTIFICATE_PASSWORD" "${files[@]}"
    rm -f -- "$work/certificate.pfx"
  fi
  "$signtool" verify /pa "${files[@]}"
  unset MSYS2_ARG_CONV_EXCL
}

# import_macos_certificate <work dir>: a keychain of this build's own, holding the certificate.
import_macos_certificate() {
  local work="$1" keychain="$1/signing.keychain-db" password
  need_variables MACOS_CERTIFICATE_PASSWORD MACOS_SIGN_IDENTITY APPLE_ID APPLE_TEAM_ID APPLE_APP_PASSWORD
  password=$(uuidgen)
  printf '%s' "$MACOS_CERTIFICATE" | base64 --decode > "$work/certificate.p12"
  security create-keychain -p "$password" "$keychain"
  security set-keychain-settings -lut 21600 "$keychain"
  security unlock-keychain -p "$password" "$keychain"
  security import "$work/certificate.p12" -k "$keychain" -P "$MACOS_CERTIFICATE_PASSWORD" -T /usr/bin/codesign
  security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain" > /dev/null
  rm -f -- "$work/certificate.p12"
  # codesign finds identities on the search list only.
  # shellcheck disable=SC2046 # one keychain per word, and their paths have no spaces on a runner
  security list-keychains -d user -s "$keychain" $(security list-keychains -d user | tr -d '"')
}

# sign_macos_libraries <work dir> <file>...: the libraries inside the bundle, before the bundle itself.
sign_macos_libraries() {
  local work="$1"
  shift
  import_macos_certificate "$work"
  codesign --force --timestamp --options runtime --sign "$MACOS_SIGN_IDENTITY" "$@"
}

# sign_macos_bundle <work dir> <Pulsar.app>: sign, notarise and staple. Nothing in the bundle may
# change after this.
sign_macos_bundle() {
  local work="$1" app="$2" result
  # The editor loads the libraries a project's own plugins and game code build, which carry no
  # Developer ID, and hot reload patches code in memory. The hardened runtime forbids both unless asked.
  cat > "$work/entitlements.plist" << 'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>com.apple.security.cs.disable-library-validation</key><true/>
  <key>com.apple.security.cs.allow-unsigned-executable-memory</key><true/>
</dict>
</plist>
PLIST
  codesign --force --timestamp --options runtime --entitlements "$work/entitlements.plist" \
    --sign "$MACOS_SIGN_IDENTITY" "$app"
  codesign --verify --deep --strict "$app"
  ditto -c -k --keepParent "$app" "$work/notarise.zip"
  result=$(xcrun notarytool submit "$work/notarise.zip" --wait \
    --apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" --password "$APPLE_APP_PASSWORD" 2>&1)
  echo "$result"
  grep -q "status: Accepted" <<< "$result" || { echo "Apple did not accept the app" >&2; exit 1; }
  xcrun stapler staple "$app"
}
