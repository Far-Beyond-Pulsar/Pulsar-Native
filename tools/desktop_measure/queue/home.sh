# home.sh: sourced by gpu.sh. Every program started there gets its own per-user folders, D:\pulsar-builds\home-<slot>\AppData, because the
# editor deletes all but the newest 30 log folders at each start and saves its settings. The owner's stay as they are. No logins are copied.
export OWN_USER_HOME="${OWN_USER_HOME:-$(cygpath "$USERPROFILE")}" # before USERPROFILE changes
own_home="/d/pulsar-builds/home-$PULSAR_SLOT"; own_from="$OWN_USER_HOME/AppData/Roaming"; own_data=Pulsar/Pulsar_Engine/data; own_set=PulsarEngine/editor
export RUSTUP_HOME="${RUSTUP_HOME:-$(cygpath -w "$OWN_USER_HOME")\\.rustup}"
if [ ! -f "$own_home/ready" ]; then
  own_to="$own_home/AppData/Roaming"; mkdir -p "$own_to/$own_data/logs" "$own_to/$own_data/configs" "$own_to/$own_set" "$own_home/AppData/Local/Temp" "$own_home/Documents" \
    && ( cd "$own_from/$own_data" && cp -r cloud_intro_seen oobe_complete registries themes tools state.json "$own_to/$own_data/" && cp configs/engine.toml "$own_to/$own_data/configs/" ) \
    && ( cd "$own_from/$own_set" && cp appearance.toml ui.toml viewport.toml compatibility.toml advanced.toml navigation.toml "$own_to/$own_set/" ) \
    && touch "$own_home/ready" || { echo "could not make $own_home: not started" >&2; exit 1; }
fi
# the renderer settings, only when the home has none, so a job that chose others keeps them (delete the file afterwards)
own_r="$own_home/AppData/Roaming/$own_set/renderer.toml"; [ -e "$own_r" ] || cp /d/pulsar-builds/tools/editor-settings/renderer.toml "$own_r" || exit 1
export USERPROFILE="$(cygpath -w "$own_home")"; export APPDATA="$USERPROFILE\\AppData\\Roaming" LOCALAPPDATA="$USERPROFILE\\AppData\\Local"
own_seen=$(/d/pulsar-builds/tools/knownfolder/knownfolder.exe 2>/dev/null | tr -d '\r')
[ "$own_seen" = "$APPDATA|$LOCALAPPDATA" ] || { echo "the per-user folders are not private ($own_seen): not started" >&2; exit 1; }
# the installed Python by its folder, never the WindowsApps stand-ins, which would install one into the new home; PowerShell 7 by its own folder,
# because it is only on PATH through WindowsApps here (its version changes with updates, so it is asked)
own_pwsh=$(cygpath "$(pwsh -NoProfile -c 'Split-Path (Get-Process -Id $PID).Path' | tr -d '\r')")
export PATH="$OWN_USER_HOME/AppData/Local/Programs/Python/Python312:$(printf %s "$PATH" | tr : '\n' | grep -v WindowsApps | paste -sd:):$own_pwsh" PYTHON_MANAGER_AUTOMATIC_INSTALL=false PIP_REQUIRE_VIRTUALENV=1; hash -r
