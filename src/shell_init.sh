_colorcode_run() {
    local cmd="$1"
    shift
    local repo
    if ! repo="$(git rev-parse --show-toplevel 2>/dev/null)"; then
        command "$cmd" "$@"
        return
    fi
    local lib_name
    case "$(uname -s)" in
        Darwin) lib_name=libcolorcode.dylib ;;
        *) lib_name=libcolorcode.so ;;
    esac
    if [ ! -f "$repo/.colorcode/$lib_name" ]; then
        (cd "$repo" && command colorcode init >/dev/null 2>&1) || {
            command "$cmd" "$@"
            return
        }
    fi
    local suffix="${COLORCODE_NAME:-$$-$(date +%s)}"
    command colorcode wrap "$cmd-$suffix" -- "$cmd" "$@"
}

claude() { _colorcode_run claude "$@"; }
codex()  { _colorcode_run codex "$@"; }
