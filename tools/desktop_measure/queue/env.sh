# env.sh: the build shape every session on this PC shares (the desktop: Ryzen 9950X3D, 64 GB, RTX 4090). Sourced by the queue scripts.
# The owner's own cargo folders and target directories are not touched; only the installed Rust toolchains are used.
# slots/<n> -> target-<n>. The fixed path is what lets compiled crates be reused.
export CARGO_HOME='D:\pulsar-builds\cargo-home' QUEUE_BUILDS_FOLDER='D:\pulsar-builds' GIT_TERMINAL_PROMPT=0 WGPU_VALIDATION_INDIRECT_CALL=0
case "$(pwd -P)/" in
  /d/pulsar-builds/slots/[0-9]*/*) export PULSAR_SLOT=$(pwd -P | cut -d/ -f5); export CARGO_TARGET_DIR="D:\\pulsar-builds\\target-$PULSAR_SLOT" ;;
  *) [ -n "$PULSAR_SLOT" ] && [ -n "$CARGO_TARGET_DIR" ] || { echo "run this from inside a checkout under D:/pulsar-builds/slots" >&2; exit 64; } ;;
esac
. "$(dirname "${BASH_SOURCE[0]}")/settings.sh"
