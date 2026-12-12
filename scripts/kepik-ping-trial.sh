#!/usr/bin/env bash
# Operator launcher for the human-gated ping.txt trial.
set +x
set -u
umask 077

die() {
    printf 'Kepik ping trial: %s\n' "$1" >&2
    exit 1
}

usage() {
    printf '%s\n' \
        'Usage: env KEPIK_BASE_URL=http://127.0.0.1:12345 KEPIK_MODEL=provider/exact-model-id bash scripts/kepik-ping-trial.sh /absolute/path/to/verified-bin-dir [--launch]' \
        'Replace the example origin and model with your own compatible loopback IPv4 origin and exact model ID. Default: dry-run; --launch is for the human operator only.'
}

validate_provider() {
    local LC_ALL=C
    local origin_pattern='^https?://127\.0\.0\.1:0*([1-9][0-9]{0,4})$'
    local model_pattern='^[!-~]([ -~]*[!-~])?$'
    # Capture at most five significant digits, so the base-10 check cannot overflow.
    if ! [[ ${KEPIK_BASE_URL-} =~ $origin_pattern ]] ||
        (( 10#${BASH_REMATCH[1]} > 65535 )); then
        die 'Set KEPIK_BASE_URL to a bare HTTP(S) origin at 127.0.0.1 with an explicit port from 1 to 65535.'
    fi
    if ! [[ ${KEPIK_MODEL-} =~ $model_pattern ]] || [[ $KEPIK_MODEL == default ]]; then
        die 'Set KEPIK_MODEL to the exact model ID (printable ASCII, no leading or trailing spaces, not "default").'
    fi
}

if [[ $# == 1 && $1 == --help ]]; then
    usage
    exit 0
fi
if [[ $# -lt 1 || $# -gt 2 || $1 != /* || ( $# == 2 && $2 != --launch ) ]]; then
    usage >&2
    die 'Supply an absolute directory of verified binaries; only --launch is accepted as a second argument.'
fi

validate_provider
if [[ $# == 1 ]]; then
    unset KEPIK_API_KEY
fi

bin_dir=${1%/}
for binary in kepik-cli kepik-daemon kepik-tui; do
    [[ -f "$bin_dir/$binary" && -x "$bin_dir/$binary" ]] ||
        die "The verified binary directory must contain an executable $binary."
done

workspace=$(mktemp -d /var/tmp/kepik-ping-work.XXXXXXXX) ||
    die 'Could not allocate a fresh workspace under /var/tmp.'
printf 'Workspace: %s\n' "$workspace"
state=$(mktemp -d /var/tmp/kepik-ping-state.XXXXXXXX) ||
    die 'Could not allocate fresh trial state under /var/tmp; the workspace was preserved.'
printf 'KEPIK_HOME: %s\n' "$state"

export KEPIK_RUNTIME=rust KEPIK_HOME="$state"
export KEPIK_BASE_URL KEPIK_MODEL KEPIK_PROTOCOL=openai
export KEPIK_DEEPTHINK=0 KEPIK_DEEPTHINK_EFFORT=D0
export KEPIK_EXEC_NET=isolated KEPIK_APPROVAL_TIMEOUT_S=300
export NO_PROXY=127.0.0.1 no_proxy=127.0.0.1
export KEPIK_TUI_PREFS="$state/tui.json"
export XDG_CONFIG_HOME="$state/config" XDG_CACHE_HOME="$state/cache"
unset KEPIK_DEEPTHINK_CONTROLLER KEPIK_DEEPTHINK_EVIDENCE_FILES \
    KEPIK_DEEPTHINK_EVIDENCE_WORKSPACE KEPIK_DEEPTHINK_SCRATCH_ROOT MATUGEN_COLORS_PATH

args=(launch --staged "$workspace" --daemon-bin "$bin_dir/kepik-daemon"
      --tui-bin "$bin_dir/kepik-tui" --bind 127.0.0.1:18791)
if [[ $# == 1 ]]; then
    mode='Dry-run'
    args+=(--dry-run)
    printf 'Dry-run only. To start a new trial with fresh paths, explicitly pass --launch.\n'
else
    mode='Launch'
    printf 'Human-gated trial: verify the fresh session before prompting and inspect each write/edit before approving it separately.\n'
fi

"$bin_dir/kepik-cli" "${args[@]}" ||
    die "$mode failed (launcher exit $?). Both trial paths were preserved."
